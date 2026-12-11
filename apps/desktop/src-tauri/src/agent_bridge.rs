//! The agent bridge (TEAM-121): a way for Claude Code, Codex or a script to drive a debug
//! build of the app without a mouse. Only `npm run tauri:agent` builds it in: it needs the
//! cargo feature `agent-bridge`, and `main.rs` refuses to compile that feature into a release
//! build. Nothing of it is in an installed app.
//!
//! The app listens on 127.0.0.1 only, on the port `TEAM_HUB_AGENT_BRIDGE_PORT` names or one
//! the system picks, and writes the port and a token made for this launch into
//! `agent-bridge.json` in its state folder, which only the person can read and agent threads
//! cannot. `scripts/agent-bridge.mjs` reads that file and talks to the bridge.
//!
//! The protocol: one JSON object per line, `{"token": "…", "op": "click", "target": "Settings"}`,
//! answered by one line, `{"ok": true, "value": …}` or `{"ok": false, "error": "…"}`. A line
//! that is not such an object, or has the wrong token, is answered once and the connection is
//! closed. A web page cannot get that far: whatever a browser or the tracker sends to the port
//! starts with an HTTP request line, which is not JSON, and none of them can read the token.
//!
//! Everything it does happens in the app's own interface, the `main` webview, and nowhere
//! else: a click, a field filled in, a command of the core called the way the interface calls
//! it (through Tauri's IPC from that webview, so `stage::local_only` and the runtime check of
//! `hub` apply as they do to a click). The tracker's webview is never touched, and no
//! capability changes: the tracker still cannot call the app.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Manager, Webview};

use crate::stage;

/// The file in the state folder that says where the bridge listens and with which token.
pub const FILE: &str = "agent-bridge.json";
/// Fixes the port; without it the system picks a free one.
pub const PORT_VARIABLE: &str = "TEAM_HUB_AGENT_BRIDGE_PORT";

/// A request longer than this is not read.
const MAX_LINE: usize = 1 << 20;
/// A connection that says nothing for this long is closed.
const IDLE: Duration = Duration::from_secs(600);
/// How long a piece of script may take to be taken up by the webview.
const TAKEN_UP: Duration = Duration::from_secs(10);
/// How often the webview is asked whether an answer is there.
const POLL: Duration = Duration::from_millis(40);
/// The longest wait a request may ask for.
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// What the interface's helpers are made of: `window.__teamHubAgent`.
const HELPERS: &str = include_str!("agent_bridge.js");

/// What an agent can ask for. `timeoutMs` is how long to wait for the answer.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Op {
    /// Which app answers, and that the bridge works.
    Status,
    /// Brings the window to the front: a WebKit view in the background does not scroll.
    Show,
    /// What the interface shows: the tabs, headings, buttons, fields and text.
    Snapshot,
    /// Clicks the button, tab, link or check box with this text, or `css:<selector>`.
    Click { target: String },
    /// Types into the field with this label, placeholder or name, or `css:<selector>`; picks an
    /// option of a list; ticks a check box with `true` or `false`.
    Fill { target: String, value: String },
    /// Waits until the interface shows this text.
    Wait { text: String, timeout_ms: Option<u64> },
    /// A command of the window, as the interface calls it: `update_check`, `web_open`, `hub`.
    Invoke { command: String, args: Option<Value>, timeout_ms: Option<u64> },
    /// A command of the core, as the interface calls it: `status`, `map_repo`, `start_thread`.
    Hub { command: String, args: Option<Value>, timeout_ms: Option<u64> },
    /// The settings, with these changes saved first when there are any:
    /// `{"repositoriesFolder": "/Users/me/Projects"}`.
    Settings { changes: Option<Map<String, Value>> },
    /// The body of an async function run in the interface; what it returns is the answer.
    Eval { script: String, timeout_ms: Option<u64> },
}

/// Does what an `Op` asks. The app's is `Local`; the tests have their own.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, op: Op) -> Result<Value, String>;
}

/// The token of one launch: 32 random bytes as hex.
pub fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];

    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;

    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Compares the whole token whatever the first difference is.
fn same_token(given: &str, token: &str) -> bool {
    given.len() == token.len() && given.bytes().zip(token.bytes()).fold(0u8, |difference, (one, other)| difference | (one ^ other)) == 0
}

/// The port asked for in `TEAM_HUB_AGENT_BRIDGE_PORT`, or 0 for one the system picks.
pub fn port_from(value: Option<&str>) -> Result<u16, String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(0),
        Some(value) => value.parse().map_err(|_| format!("{PORT_VARIABLE} is not a port: {value}")),
    }
}

/// Listens on this computer's loopback address only.
pub fn listen(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

/// Writes where the bridge is and its token, readable by the person only.
pub fn write_file(folder: &Path, port: u16, token: &str, version: &str) -> io::Result<PathBuf> {
    let path = folder.join(FILE);
    let body = serde_json::to_vec_pretty(&json!({
        "host": Ipv4Addr::LOCALHOST.to_string(),
        "port": port,
        "token": token,
        "pid": std::process::id(),
        "version": version,
    }))?;
    let mut options = std::fs::OpenOptions::new();

    options.write(true).create(true).truncate(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        options.mode(0o600);

        let mut file = options.open(&path)?;

        // A file left by an older launch keeps its mode when it is opened again.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(&body)?;
    }

    #[cfg(not(unix))]
    options.open(&path)?.write_all(&body)?;

    Ok(path)
}

/// Answers connections on a thread of its own, each connection on a thread of its own.
pub fn serve(listener: TcpListener, token: String, handler: Arc<dyn Handler>) {
    let token = Arc::new(token);

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let token = token.clone();
            let handler = handler.clone();

            std::thread::spawn(move || {
                let _ = connection(stream, &token, &*handler);
            });
        }
    });
}

fn connection(stream: TcpStream, token: &str, handler: &dyn Handler) -> io::Result<()> {
    stream.set_read_timeout(Some(IDLE))?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    loop {
        let mut line = Vec::new();

        if reader.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }

        let (answer, keep) = if line.len() > MAX_LINE {
            (refusal(format!("A request is one line of at most {MAX_LINE} bytes.")), false)
        } else {
            respond(&String::from_utf8_lossy(&line), token, handler)
        };

        writer.write_all(format!("{answer}\n").as_bytes())?;

        if !keep {
            return Ok(());
        }
    }
}

fn refusal(error: impl Into<String>) -> Value {
    json!({ "ok": false, "error": error.into() })
}

/// The answer to one line, and whether the connection stays open after it.
pub fn respond(line: &str, token: &str, handler: &dyn Handler) -> (Value, bool) {
    let Ok(Value::Object(mut request)) = serde_json::from_str::<Value>(line.trim()) else {
        return (refusal("Not a request of the agent bridge: one JSON object per line."), false);
    };

    if !request.remove("token").as_ref().and_then(Value::as_str).is_some_and(|given| same_token(given, token)) {
        return (refusal(format!("Wrong or missing token: it is in {FILE} in the app's state folder.")), false);
    }

    match serde_json::from_value::<Op>(Value::Object(request)) {
        Ok(op) => (
            match handler.handle(op) {
                Ok(value) => json!({ "ok": true, "value": value }),
                Err(error) => refusal(error),
            },
            true,
        ),
        Err(error) => (refusal(format!("Not an operation of the agent bridge: {error}")), true),
    }
}

fn wait(timeout_ms: Option<u64>, default: Duration) -> Duration {
    timeout_ms.map_or(default, Duration::from_millis).min(LONGEST)
}

/// The script an `Op` runs in the interface, as the body of an async function, and how long
/// its answer may take. None for what is not done in the interface.
pub fn script(op: &Op) -> Option<(String, Duration)> {
    let text = |value: &str| Value::String(value.to_string());
    let short = Duration::from_secs(15);

    Some(match op {
        Op::Status | Op::Show => return None,
        Op::Snapshot => ("return window.__teamHubAgent.snapshot();".to_string(), short),
        Op::Click { target } => (format!("return window.__teamHubAgent.click({});", text(target)), short),
        Op::Fill { target, value } => (format!("return window.__teamHubAgent.fill({}, {});", text(target), text(value)), short),
        Op::Wait { text: wanted, timeout_ms } => {
            let limit = wait(*timeout_ms, Duration::from_secs(30));

            (format!("return await window.__teamHubAgent.wait({}, {});", text(wanted), limit.as_millis()), limit + Duration::from_secs(5))
        }
        Op::Invoke { command, args, timeout_ms } => (
            format!("return await window.__TAURI_INTERNALS__.invoke({}, {});", text(command), args.clone().unwrap_or_else(|| json!({}))),
            wait(*timeout_ms, Duration::from_secs(120)),
        ),
        Op::Hub { command, args, timeout_ms } => (
            format!(
                "return await window.__TAURI_INTERNALS__.invoke('hub', {});",
                json!({ "command": command, "args": args.clone().unwrap_or(Value::Null) })
            ),
            wait(*timeout_ms, Duration::from_secs(120)),
        ),
        Op::Settings { changes } => (
            format!("return await window.__teamHubAgent.settings({});", changes.clone().map_or(Value::Null, Value::Object)),
            Duration::from_secs(30),
        ),
        Op::Eval { script, timeout_ms } => (script.clone(), wait(*timeout_ms, Duration::from_secs(30))),
    })
}

/// What `program` evaluates to once it started.
const STARTED: &str = "started";

/// The whole script sent to the webview: the helpers, then `body` started, its outcome kept
/// under `id` as JSON. It says `started` at once when it started: a string, which every
/// platform hands over the same way.
pub fn program(id: &str, body: &str) -> String {
    let id = Value::String(id.to_string());

    format!(
        "(() => {{\n{HELPERS}\nconst results = (window.__teamHubAgentResults = window.__teamHubAgentResults || {{}});\nresults[{id}] = '';\n(async () => {{\n{body}\n}})().then(\n  (value) => {{ try {{ results[{id}] = JSON.stringify({{ ok: true, value: value === undefined ? null : value }}); }} catch (error) {{ results[{id}] = JSON.stringify({{ ok: true, value: String(value) }}); }} }},\n  (error) => {{ results[{id}] = JSON.stringify({{ ok: false, error: error instanceof Error ? error.message : String(error) }}); }},\n);\nreturn '{STARTED}';\n}})()"
    )
}

/// Asks for the outcome kept under `id`, and forgets it once it is there.
pub fn poll(id: &str) -> String {
    let id = Value::String(id.to_string());

    format!(
        "(() => {{ const results = window.__teamHubAgentResults; const outcome = results ? results[{id}] : undefined; if (outcome === undefined) {{ return 'gone'; }} if (outcome) {{ delete results[{id}]; }} return outcome; }})()"
    )
}

/// Whether what the webview said to `program` is that it started.
pub fn started(raw: &str) -> bool {
    serde_json::from_str::<Value>(raw).is_ok_and(|said| said == STARTED)
}

/// What the webview said to `poll`: None while the script runs.
pub fn outcome(raw: &str) -> Option<Result<Value, String>> {
    let said = match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(said)) => said,
        _ => return Some(Err(format!("The interface answered something unexpected: {raw}"))),
    };

    match said.as_str() {
        "" => None,
        "gone" => Some(Err("The interface was reloaded before the script ended.".to_string())),
        _ => Some(match serde_json::from_str::<Value>(&said) {
            Ok(Value::Object(mut answer)) if answer.get("ok") == Some(&Value::Bool(true)) => Ok(answer.remove("value").unwrap_or(Value::Null)),
            Ok(Value::Object(answer)) => Err(answer.get("error").and_then(Value::as_str).unwrap_or("The script failed.").to_string()),
            _ => Err(format!("The interface answered something unexpected: {said}")),
        }),
    }
}

/// Runs `js` in the webview and gives what it evaluated to, as JSON.
fn evaluate(webview: &Webview, js: String) -> Result<String, String> {
    let (sender, receiver) = mpsc::channel();

    webview
        .eval_with_callback(js, move |result| {
            let _ = sender.send(result);
        })
        .map_err(|error| error.to_string())?;

    // A page that is still loading keeps the script for later and never calls back.
    receiver.recv_timeout(TAKEN_UP).map_err(|_| "The app's interface did not take the script up: is it still loading?".to_string())
}

/// The app's own handler: everything happens in the `main` webview.
pub struct Local {
    app: AppHandle,
    next: AtomicU64,
}

impl Local {
    pub fn new(app: AppHandle) -> Self {
        Self { app, next: AtomicU64::new(1) }
    }

    fn interface(&self) -> Result<Webview, String> {
        // By label, never by a window: `main` is a window with two webviews once the tracker
        // has been shown, and only the local one may be driven.
        self.app.get_webview(stage::LOCAL).ok_or_else(|| "The app's own interface is not open.".to_string())
    }

    fn run(&self, body: &str, limit: Duration) -> Result<Value, String> {
        let webview = self.interface()?;
        let id = format!("{}-{}", std::process::id(), self.next.fetch_add(1, Ordering::SeqCst));

        if !started(&evaluate(&webview, program(&id, body))?) {
            return Err("The script did not start: it does not parse, or the interface is still loading.".to_string());
        }

        let deadline = Instant::now() + limit;

        loop {
            if let Some(outcome) = outcome(&evaluate(&webview, poll(&id))?) {
                return outcome;
            }

            if Instant::now() >= deadline {
                return Err(format!("No answer within {} seconds; the script may still be running.", limit.as_secs()));
            }

            std::thread::sleep(POLL);
        }
    }
}

impl Handler for Local {
    fn handle(&self, op: Op) -> Result<Value, String> {
        match op {
            Op::Status => {
                let page = self.interface()?.url().map(|url| url.to_string()).ok();
                let package = self.app.package_info();

                Ok(json!({ "app": package.name, "version": package.version.to_string(), "debug": true, "page": page }))
            }
            Op::Show => {
                crate::show_window(&self.app);

                Ok(Value::Null)
            }
            op => {
                let (body, limit) = script(&op).ok_or("Nothing to run.")?;

                self.run(&body, limit)
            }
        }
    }
}

/// Starts the bridge for this app and says in the terminal where it is.
pub fn start(app: &AppHandle, state: &Path) {
    let started = (|| -> Result<(u16, PathBuf), String> {
        let port = port_from(std::env::var(PORT_VARIABLE).ok().as_deref())?;
        let listener = listen(port).map_err(|error| format!("127.0.0.1:{port} cannot be listened on ({error})"))?;
        let port = listener.local_addr().map_err(|error| error.to_string())?.port();
        let token = new_token().map_err(|error| format!("no random numbers for the token ({error})"))?;
        let file = write_file(state, port, &token, &app.package_info().version.to_string()).map_err(|error| error.to_string())?;

        serve(listener, token, Arc::new(Local::new(app.clone())));

        Ok((port, file))
    })();

    match started {
        Ok((port, file)) => eprintln!("TeamHub agent bridge: 127.0.0.1:{port}; port and token in {}", file.display()),
        Err(error) => eprintln!("TeamHub agent bridge did not start: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Says what it was asked, or fails when asked to click "nothing".
    struct Echo;

    impl Handler for Echo {
        fn handle(&self, op: Op) -> Result<Value, String> {
            match op {
                Op::Click { target } if target == "nothing" => Err("There is no such button.".to_string()),
                op => Ok(Value::String(format!("{op:?}"))),
            }
        }
    }

    const TOKEN: &str = "abc123";

    fn ask(line: &str) -> (Value, bool) {
        respond(line, TOKEN, &Echo)
    }

    #[test]
    fn a_request_with_the_token_is_done_and_the_connection_stays() {
        let (answer, keep) = ask(r#"{"token":"abc123","op":"click","target":"Settings"}"#);

        assert_eq!(answer, json!({ "ok": true, "value": "Click { target: \"Settings\" }" }));
        assert!(keep);

        let (answer, keep) = ask(r#"{"token":"abc123","op":"click","target":"nothing"}"#);

        assert_eq!(answer, json!({ "ok": false, "error": "There is no such button." }));
        assert!(keep);
    }

    #[test]
    fn a_wrong_or_missing_token_is_refused_before_anything_is_done() {
        for line in [
            r#"{"op":"click","target":"Settings"}"#,
            r#"{"token":"abc124","op":"click","target":"Settings"}"#,
            r#"{"token":"abc12","op":"click","target":"Settings"}"#,
            r#"{"token":123,"op":"status"}"#,
        ] {
            let (answer, keep) = ask(line);

            assert_eq!(answer["ok"], false, "{line}");
            assert!(answer["error"].as_str().unwrap().contains("token"), "{line}");
            assert!(!keep, "{line}");
        }
    }

    /// What a browser, or a page of the tracker, can send to a port on 127.0.0.1 begins with
    /// an HTTP request line: it is refused and the connection closed, token or not.
    #[test]
    fn what_a_web_page_can_send_is_refused() {
        for line in ["POST / HTTP/1.1", "GET /?token=abc123 HTTP/1.1", "", "[\"abc123\"]"] {
            let (answer, keep) = ask(line);

            assert_eq!(answer["ok"], false, "{line}");
            assert!(!keep, "{line}");
        }
    }

    #[test]
    fn an_unknown_operation_or_field_is_refused_with_the_reason() {
        let (answer, keep) = ask(r#"{"token":"abc123","op":"format_disk"}"#);

        assert!(answer["error"].as_str().unwrap().contains("format_disk"), "{answer}");
        assert!(keep);

        let (answer, _) = ask(r#"{"token":"abc123","op":"click","target":"Settings","windowLabel":"web"}"#);

        assert!(answer["error"].as_str().unwrap().contains("windowLabel"), "{answer}");
    }

    #[test]
    fn operations_read_the_way_the_command_line_writes_them() {
        let op = |line: &str| serde_json::from_str::<Op>(line).unwrap();

        assert_eq!(op(r#"{"op":"status"}"#), Op::Status);
        assert_eq!(op(r#"{"op":"fill","target":"Name","value":"x"}"#), Op::Fill { target: "Name".into(), value: "x".into() });
        assert_eq!(op(r#"{"op":"wait","text":"Saved","timeoutMs":500}"#), Op::Wait { text: "Saved".into(), timeout_ms: Some(500) });
        assert_eq!(
            op(r#"{"op":"hub","command":"map_repo","args":{"projectKey":"WEB","path":"/p","githubRepo":null}}"#),
            Op::Hub { command: "map_repo".into(), args: Some(json!({ "projectKey": "WEB", "path": "/p", "githubRepo": null })), timeout_ms: None }
        );
        assert_eq!(
            op(r#"{"op":"settings","changes":{"repositoriesFolder":"/p"}}"#),
            Op::Settings { changes: Some(json!({ "repositoriesFolder": "/p" }).as_object().unwrap().clone()) }
        );
    }

    #[test]
    fn the_bridge_listens_on_the_loopback_address_only() {
        let listener = listen(0).unwrap();
        let address = listener.local_addr().unwrap();

        assert!(address.ip().is_loopback(), "{address}");
        assert_ne!(address.port(), 0);
    }

    #[test]
    fn the_port_comes_from_the_environment_or_the_system() {
        assert_eq!(port_from(None), Ok(0));
        assert_eq!(port_from(Some(" ")), Ok(0));
        assert_eq!(port_from(Some("4466")), Ok(4466));
        assert!(port_from(Some("4466x")).unwrap_err().contains(PORT_VARIABLE));
    }

    #[test]
    fn every_launch_has_a_token_of_its_own() {
        let one = new_token().unwrap();
        let other = new_token().unwrap();

        assert_eq!(one.len(), 64);
        assert!(one.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(one, other);
    }

    #[test]
    fn the_file_says_where_the_bridge_is_and_only_the_person_can_read_it() {
        let folder = std::env::temp_dir().join(format!("team-hub-agent-bridge-{}", std::process::id()));

        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        // A file of an older launch, readable by anyone, is replaced.
        std::fs::write(folder.join(FILE), "old").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            std::fs::set_permissions(folder.join(FILE), std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        let path = write_file(&folder, 4466, "abc123", "0.7.1").unwrap();
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();

        assert_eq!(written["host"], "127.0.0.1");
        assert_eq!(written["port"], 4466);
        assert_eq!(written["token"], "abc123");
        assert_eq!(written["pid"], std::process::id());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        let _ = std::fs::remove_dir_all(folder);
    }

    /// The whole way, over a socket: a request answered, the connection kept for the next
    /// one, and closed after a wrong token.
    #[test]
    fn a_connection_carries_requests_until_one_is_refused() {
        let listener = listen(0).unwrap();
        let port = listener.local_addr().unwrap().port();

        serve(listener, TOKEN.to_string(), Arc::new(Echo));

        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut exchange = |line: &str| {
            writer.write_all(format!("{line}\n").as_bytes()).unwrap();

            let mut answer = String::new();

            reader.read_line(&mut answer).unwrap();
            answer
        };

        assert!(exchange(r#"{"token":"abc123","op":"status"}"#).contains(r#""ok":true"#));
        assert!(exchange(r#"{"token":"abc123","op":"show"}"#).contains("Show"));
        assert!(exchange(r#"{"token":"nope","op":"show"}"#).contains("token"));

        // Nothing more is written: a line that reached the server before it closed would be
        // unread there, and Linux answers a close with unread data by a reset, not an end.
        let mut rest = String::new();

        assert_eq!(reader.read_line(&mut rest).unwrap(), 0, "the connection is closed after a refusal");
    }

    #[test]
    fn a_line_too_long_is_not_read() {
        let listener = listen(0).unwrap();
        let port = listener.local_addr().unwrap().port();

        serve(listener, TOKEN.to_string(), Arc::new(Echo));

        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let _ = stream.write_all(&vec![b'x'; MAX_LINE + 10]);
        let mut answer = String::new();

        BufReader::new(stream).read_line(&mut answer).unwrap();

        assert!(answer.contains("at most"), "{answer}");
    }

    #[test]
    fn values_reach_the_script_as_json_never_as_code() {
        let (body, _) = script(&Op::Click { target: "x\"); alert(1); (\"".into() }).unwrap();

        assert_eq!(body, r#"return window.__teamHubAgent.click("x\"); alert(1); (\"");"#);

        let (body, _) = script(&Op::Hub { command: "status".into(), args: None, timeout_ms: None }).unwrap();

        assert_eq!(body, r#"return await window.__TAURI_INTERNALS__.invoke('hub', {"args":null,"command":"status"});"#);

        let (body, _) = script(&Op::Invoke { command: "update_check".into(), args: None, timeout_ms: None }).unwrap();

        assert_eq!(body, r#"return await window.__TAURI_INTERNALS__.invoke("update_check", {});"#);
    }

    #[test]
    fn a_wait_is_as_long_as_asked_and_never_longer_than_the_longest() {
        let (_, limit) = script(&Op::Eval { script: "return 1;".into(), timeout_ms: Some(1500) }).unwrap();

        assert_eq!(limit, Duration::from_millis(1500));

        let (_, limit) = script(&Op::Hub { command: "clone_repo".into(), args: None, timeout_ms: Some(u64::MAX) }).unwrap();

        assert_eq!(limit, LONGEST);

        let (body, limit) = script(&Op::Wait { text: "Saved".into(), timeout_ms: Some(2000) }).unwrap();

        assert!(body.contains("2000"), "{body}");
        assert!(limit > Duration::from_millis(2000), "the page's own wait ends first");
        assert_eq!(script(&Op::Status), None);
        assert_eq!(script(&Op::Show), None);
    }

    #[test]
    fn the_program_keeps_its_outcome_under_its_own_id() {
        let program = program("7-\"1", "return 2;");

        assert!(program.contains(r#"results["7-\"1"] = '';"#), "{program}");
        assert!(program.contains("\nreturn 2;\n"), "the body is on lines of its own, so a comment on its last line ends there");
        assert!(program.contains("window.__teamHubAgent"), "the helpers come along");
        assert!(program.trim_end().ends_with("return 'started';\n})()"));
        assert!(poll("7-\"1").contains(r#"results["7-\"1"]"#));
    }

    #[test]
    fn a_script_started_only_when_the_webview_says_so() {
        assert!(started(r#""started""#));
        // A script that does not parse: nothing (WebKit) or null (WebView2).
        assert!(!started(""));
        assert!(!started("null"));
        assert!(!started("true"));
    }

    #[test]
    fn what_the_webview_says_about_a_script_is_read() {
        // Each platform hands the evaluated value over as JSON: a string within a string.
        let said = |inner: &str| Value::String(inner.to_string()).to_string();

        assert_eq!(outcome(&said("")), None, "still running");
        assert_eq!(outcome(&said(r#"{"ok":true,"value":{"a":1}}"#)), Some(Ok(json!({ "a": 1 }))));
        assert_eq!(outcome(&said(r#"{"ok":true}"#)), Some(Ok(Value::Null)));
        assert_eq!(outcome(&said(r#"{"ok":false,"error":"No button Save."}"#)), Some(Err("No button Save.".to_string())));
        assert!(outcome(&said("gone")).unwrap().unwrap_err().contains("reloaded"));
        // What an exception evaluates to: nothing (WebKit) or null (WebView2).
        assert!(outcome("").unwrap().is_err());
        assert!(outcome("null").unwrap().is_err());
    }
}
