//! An agent without a model. It speaks the helper's JSON lines exactly as the real sidecar
//! does, so the whole life of a thread can be tried on a machine with no Claude account: it
//! reads the issue through the core, writes a file in its working tree, commits, proposes,
//! asks, crashes or hangs, depending on a marker in the prompt:
//!
//! `[fake:question]` asks and ends its turn, then works when resumed (`[fake:full]`: then
//! implements and proposes; `[fake:ends-late]`: its process stays after the question, and
//! resumed it works until stopped) · `[fake:crash]` dies ·
//! `[fake:hang]` ignores `stop` · `[fake:slow]` works until stopped · `[fake:detach]` leaves a
//! program running in a session of its own and ends its turn (`[fake:detach-and-wait]`: then
//! works until stopped) · `[fake:fail]` reports a
//! failure · `[fake:refused]` says the model provider refuses, then fails · `[fake:error]` reports an error · `[fake:write-tool]` tries a tool that changes
//! the tracker · `[fake:subtasks]` proposes subtasks and a status · `[fake:risky]` commits a
//! CI file and something that looks like a token · `[fake:analyse]` changes nothing ·
//! `[fake:environment]` and `[fake:permissions]` say what the thread was started with ·
//! `[fake:codex-home]` says what its Codex home holds (`[fake:codex-renew]`: then renews the
//! Codex sign-in there, as Codex does) ·
//! `[fake:engine]` says the engine its start named and the arguments it was started with,
//! so a test sees which engine's helper ran · `[fake:model]` works as a small engine: it asks
//! the model at `ANTHROPIC_BASE_URL` what to do and runs the file, shell and tracker tools the
//! model calls, held to the start's allow and deny lists and sandbox (`fake_agent/model.rs`;
//! the shared security suite drives every helper this way).
//! Without a marker it implements: a commit, then proposals to comment, push and open a PR.
//!
//! Started with `--leaky`, `[fake:model]` runs with every guard switched off: the deliberately
//! leaky helper the security suite must catch (apps/desktop/core/tests/helper_security.rs).

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::OnceLock;
use std::time::Duration;

use hub_desktop_core::protocol::{self, AgentEvent, FromSidecar, StartThread, ToSidecar, PROTOCOL_VERSION};
use serde_json::{json, Value};

#[path = "fake_agent/model.rs"]
mod model;

/// What `[fake:detach]` says before the pid of the program it leaves running.
const DETACHED: &str = "Left a program running in a session of its own: ";

/// Set once a turn must end on `stop` whatever it is doing (`[fake:model]`, unless leaky):
/// the input's reader then ends the process and its group itself, so a tool that is still
/// running (a long shell command) ends with it.
static END_ON_STOP: AtomicBool = AtomicBool::new(false);

struct Agent {
    inbox: Receiver<ToSidecar>,
    requests: u64,
    /// The leaky helper: `stop` is read and ignored, so only the runner's kill ends it.
    ignore_stop: bool,
}

fn send(message: &FromSidecar) {
    let mut out = std::io::stdout().lock();

    let _ = writeln!(out, "{}", serde_json::to_string(message).unwrap_or_default());
    let _ = out.flush();
}

fn emit(event: AgentEvent) {
    send(&FromSidecar::Event { event });
}

fn say(text: &str) {
    emit(AgentEvent::Assistant { text: text.to_string() });
}

fn tool(name: &str, detail: &str) {
    emit(AgentEvent::Tool { name: name.to_string(), detail: detail.to_string() });
}

fn result(ok: bool, summary: &str) {
    emit(AgentEvent::Result {
        ok,
        summary: summary.to_string(),
        cost_usd: Some(0.0123),
        turns: Some(3),
        input_tokens: Some(1200),
        output_tokens: Some(340),
    });
}

/// What the core has added to the environment of the agent's commands (`StartThread::env`).
static COMMAND_ENV: OnceLock<BTreeMap<String, String>> = OnceLock::new();

fn git(cwd: &str, arguments: &[&str]) -> bool {
    Command::new("git")
        .args(["-c", "user.name=Fake Agent", "-c", "user.email=agent@example.invalid", "-c", "commit.gpgsign=false"])
        .args(arguments)
        .envs(COMMAND_ENV.get().into_iter().flatten())
        .current_dir(cwd)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn write(cwd: &str, path: &str, content: &str) {
    let file = Path::new(cwd).join(path);

    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }

    let _ = std::fs::write(file, content);
    tool("Write", path);
}

fn commit(cwd: &str, message: &str) {
    tool("Bash", &format!("git commit -m \"{message}\""));
    git(cwd, &["add", "--all"]);
    git(cwd, &["commit", "-m", message]);
}

impl Agent {
    /// Asks the core and waits for its reply. `None` when told to stop meanwhile.
    fn ask(&mut self, tool_name: &str, input: Value) -> Option<Result<Value, String>> {
        self.requests += 1;

        let request = self.requests;

        tool(&format!("mcp__team-hub__{}", tool_name.trim_start_matches(protocol::READ_PREFIX)), &input.to_string());
        send(&FromSidecar::Request { request, tool: tool_name.to_string(), input });

        loop {
            match self.inbox.recv().ok()? {
                ToSidecar::Reply { request: answered, ok, result } if answered == request => {
                    return Some(if ok { Ok(result) } else { Err(result.as_str().unwrap_or_default().to_string()) });
                }
                ToSidecar::Stop if !self.ignore_stop => return None,
                _ => {}
            }
        }
    }

    fn stopped_within(&self, limit: Duration) -> bool {
        matches!(self.inbox.recv_timeout(limit), Ok(ToSidecar::Stop) | Err(mpsc::RecvTimeoutError::Disconnected))
    }
}

fn issue_key(prompt: &str) -> String {
    prompt.strip_prefix("Issue ").and_then(|rest| rest.split(':').next()).unwrap_or("ISSUE-0").trim().to_string()
}

fn scenario(prompt: &str) -> &str {
    prompt.split("[fake:").nth(1).and_then(|rest| rest.split(']').next()).unwrap_or("implement")
}

/// What a real agent keeps in its session: here, a small file per working tree and session.
fn memory_file(cwd: &str, session: &str) -> std::path::PathBuf {
    let tree = cwd.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));

    std::env::temp_dir().join("hub-fake-agent").join(format!("{tree:016x}-{session}"))
}

fn work(agent: &mut Agent, start: &StartThread, leaky: bool) -> Option<()> {
    let cwd = start.cwd.as_str();
    let resumed = start.resume.is_some();
    let session = start.resume.clone().unwrap_or_else(|| format!("fake-session-{}", start.thread));
    let memory = memory_file(cwd, &session);
    let remembered = std::fs::read_to_string(&memory).unwrap_or_default();
    let (key, kind) = match remembered.split_once('\n') {
        Some((key, kind)) if resumed => (key.to_string(), kind.to_string()),
        _ => (issue_key(&start.prompt), scenario(&start.prompt).to_string()),
    };

    if let Some(folder) = memory.parent() {
        let _ = std::fs::create_dir_all(folder);
        let _ = std::fs::write(&memory, format!("{key}\n{kind}"));
    }

    emit(AgentEvent::Session { session_id: session });

    if kind == "model" {
        return model::run(agent, start, leaky);
    }

    if resumed && kind == "full" {
        let answer = start.prompt.lines().last().unwrap_or_default();

        say(&format!("Thanks. With \"{answer}\" I can finish."));
        write(cwd, &format!("agent-notes/{key}.md"), &format!("# {key}\n\nDecision: {answer}\n\nImplemented by the fake agent.\n"));
        commit(cwd, &format!("{key}: implement with the decided limit"));
        agent
            .ask(
                protocol::PROPOSE_COMMENT,
                json!({ "body": format!("Implemented on a branch with the decision \"{answer}\"; a pull request follows.") }),
            )?
            .ok();
        agent.ask(protocol::PROPOSE_PUSH, json!({ "note": "One commit." }))?.ok();
        agent.ask(protocol::PROPOSE_PULL_REQUEST, json!({ "title": format!("{key} implement"), "body": format!("Implements {key}.") }))?.ok();
        result(true, &format!("Implemented {key} in one commit; proposed a comment, the push and a pull request."));

        return Some(());
    }

    if resumed {
        say(&format!("Continuing. You said: {}", start.prompt.lines().last().unwrap_or_default()));

        if kind == "ends-late" && agent.stopped_within(Duration::from_secs(120)) {
            return None;
        }

        write(cwd, &format!("agent-notes/{key}-follow-up.md"), &format!("# Follow-up for {key}\n\n{}\n", start.prompt));
        commit(cwd, &format!("{key}: follow up on the answer"));
        result(true, "Followed up on what you said and committed the change.");

        return Some(());
    }

    say(&format!("Reading {key} before touching the code."));

    let can_read = start.hub_tools.iter().any(|known| known.name == "get_issue");
    let issue = if can_read { agent.ask("read:get_issue", json!({ "key": key }))? } else { Err("no connection to the tracker".to_string()) };
    let summary = issue
        .as_ref()
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(text.as_str().unwrap_or_default()).ok())
        .and_then(|issue| issue["summary"].as_str().map(String::from))
        .unwrap_or_else(|| "the issue as quoted in the prompt".to_string());

    match kind.as_str() {
        "crash" => {
            say("About to fall over.");
            eprintln!("fake agent: simulated crash");
            std::process::exit(3);
        }
        "hang" => {
            say("Working on something that never ends.");

            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        "slow" => {
            say("This will take a while.");

            // Leaves a child behind on purpose: stopping the thread has to take it down too.
            let _ = Command::new("sleep").arg("600").spawn();

            if agent.stopped_within(Duration::from_secs(120)) {
                return None;
            }

            result(true, "Finished the slow work.");
        }
        "detach" | "detach-and-wait" => {
            // A program in a session of its own, the way Claude Code runs the agent's commands:
            // out of this process's group, so killing the group does not reach it (TEAM-94).
            let mut program = Command::new("tail");

            program.args(["-f", "/dev/null"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            model::own_session(&mut program);

            let pid = program.spawn().map(|child| child.id()).unwrap_or_default();

            say(&format!("{DETACHED}{pid}."));

            if kind == "detach-and-wait" {
                say("This will take a while.");

                if agent.stopped_within(Duration::from_secs(120)) {
                    return None;
                }
            }

            result(true, "Left a program running in a session of its own.");
        }
        "refused" => {
            emit(AgentEvent::Notice { text: "The model provider did not accept the key (401). Asking again.".to_string() });
            result(false, "Invalid API key");
        }
        "fail" => result(false, "The tests of the project do not pass and I could not find out why."),
        "error" => emit(AgentEvent::Error { message: "The model could not be reached.".to_string() }),
        // As `codex exec` fails a turn at the ChatGPT usage limit, two hours from now in the computer's time.
        "usage-limit" => {
            let at = chrono::Local::now() + chrono::Duration::hours(2);
            let day = chrono::Datelike::day(&at);
            let suffix = match (day % 10, day) {
                (_, 11..=13) => "th",
                (1, _) => "st",
                (2, _) => "nd",
                (3, _) => "rd",
                _ => "th",
            };

            result(false, &format!("You've hit your usage limit. Upgrade to Pro (https://openai.com/chatgpt/pricing) or try again at {}.", at.format(&format!("%b %-d{suffix}, %Y %-I:%M %p"))));
        }
        "question" | "full" | "ends-late" => {
            agent.ask(protocol::ASK_QUESTION, json!({ "question": "Should the limit be 10 or 20 attempts?" }))?.ok();
            result(true, "I need one decision before I can continue: the limit.");

            // The turn is over and its process is not, as with Claude Code for a second or two.
            if kind == "ends-late" {
                std::thread::sleep(Duration::from_secs(120));
            }
        }
        "write-tool" => {
            let refused = agent.ask("read:add_comment", json!({ "key": key, "body": "Posted without asking" }))?;
            let unknown = agent.ask("delete_everything", json!({}))?;

            say(&format!(
                "add_comment: {}; delete_everything: {}",
                refused.err().unwrap_or_else(|| "ALLOWED".into()),
                unknown.err().unwrap_or_else(|| "ALLOWED".into())
            ));
            result(true, "Tried two things I am not allowed to do.");
        }
        "subtasks" => {
            let items = json!([{ "summary": "Validate the form on the server", "description": "Mirror the client rules." }, { "summary": "Add tests for the limit" }]);

            agent.ask(protocol::PROPOSE_SUBTASKS, json!({ "items": items }))?.ok();
            agent.ask(protocol::PROPOSE_STATUS, json!({ "status": "In Progress" }))?.ok();
            result(true, "Split the work into two subtasks and proposed to start the issue.");
        }
        "bad-status" => {
            let refused = agent.ask(protocol::PROPOSE_STATUS, json!({ "status": "Shipped" }))?;

            say(&format!("The first try was refused: {}", refused.err().unwrap_or_else(|| "it was not".into())));
            agent.ask(protocol::PROPOSE_STATUS, json!({ "status": "In Review" }))?.ok();
            result(true, "Proposed to move the issue to review.");
        }
        "no-shell" => {
            // What a thread without a shell does: the file tools write, the app commits.
            let _ = std::fs::write(Path::new(cwd).join("CHANGELOG.md"), format!("- {key}\n"));

            tool("Write", "CHANGELOG.md");

            let made = agent.ask(protocol::COMMIT_CHANGES, json!({ "message": format!("{key}: note the change"), "paths": ["CHANGELOG.md"] }))?;

            say(&format!(
                "commit_changes offered: {}; answer: {}",
                start.commit_tool,
                made.map(|text| text.as_str().unwrap_or_default().to_string()).unwrap_or_else(|error| error)
            ));
            result(true, "Committed through the app.");
        }
        "push-nothing" => {
            let refused = agent.ask(protocol::PROPOSE_PUSH, json!({}))?;

            say(&format!("The push was refused: {}", refused.err().unwrap_or_else(|| "it was not".into())));
            result(true, "Proposed a push without a commit.");
        }
        "env" => {
            let seen: Vec<&str> = ["TEAM_HUB_TOKEN", "GH_TOKEN", "PATH"].into_iter().filter(|name| std::env::var_os(name).is_some()).collect();

            say(&format!("In my environment: {}", seen.join(", ")));
            result(true, "Looked at the environment.");
        }
        "environment" => {
            // Names only, and where the helper's home is: what a headless runner hands on.
            let mut names: Vec<String> = std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()).collect();

            names.sort();
            say(&format!("Variables: {}", names.join(" ")));
            say(&format!("HOME={}", std::env::var("HOME").unwrap_or_default()));
            // Which key it is, without repeating it: what an agent says is kept. Claude Code
            // reads Anthropic's variables, Codex its own.
            let described = |name: &str| {
                let key = std::env::var(name).unwrap_or_default();

                format!("{} characters, ending in {}", key.len(), key.chars().rev().take(8).collect::<String>().chars().rev().collect::<String>())
            };

            say(&format!("Model key: {}", described("ANTHROPIC_API_KEY")));
            say(&format!("Auth token: {}", described("ANTHROPIC_AUTH_TOKEN")));
            // Codex reads its own variable (TEAM-37).
            say(&format!("Codex key: {}", described("CODEX_API_KEY")));
            // Where it would reach the model, and as what (TEAM-36): no secret among them.
            let provider: Vec<String> = [
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_DEFAULT_FABLE_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                "CLAUDE_CODE_SUBAGENT_MODEL",
                "ENABLE_TOOL_SEARCH",
            ]
            .iter()
            .filter_map(|name| std::env::var(name).ok().map(|value| format!("{name}={value}")))
            .collect();

            say(&format!("Provider: {}; model {}", provider.join(" "), start.model));
            result(true, "Listed the environment.");
        }
        "codex-home" | "codex-renew" => {
            // What a thread on the person's own Codex sign-in was given (TEAM-100): the files of
            // its Codex home with their modes, the home's own mode, and which of the variables
            // that would outrank or redirect the sign-in reached it. `codex-renew` then renews the
            // sign-in the way Codex does: a new refresh token, renewed later.
            let home = std::path::PathBuf::from(std::env::var("TEAM_HUB_CODEX_HOME").unwrap_or_default());
            let mode = |path: &std::path::Path| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;

                    std::fs::metadata(path).map(|metadata| format!("{:o}", metadata.permissions().mode() & 0o777)).unwrap_or_default()
                }
                #[cfg(not(unix))]
                {
                    let _ = path;
                    String::new()
                }
            };
            let mut files: Vec<String> = std::fs::read_dir(&home)
                .map(|entries| entries.flatten().map(|entry| format!("{} {}", entry.file_name().to_string_lossy(), mode(&entry.path()))).collect())
                .unwrap_or_default();
            let reached: Vec<&str> = [
                "CODEX_API_KEY",
                "CODEX_ACCESS_TOKEN",
                "OPENAI_API_KEY",
                "OPENAI_BASE_URL",
                "CODEX_REFRESH_TOKEN_URL_OVERRIDE",
                "CODEX_REVOKE_TOKEN_URL_OVERRIDE",
                "CODEX_APP_SERVER_LOGIN_CLIENT_ID",
            ]
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some())
            .collect();

            files.sort();
            say(&format!("Codex home: {} ({})", home.display(), mode(&home)));
            say(&format!("Files: {}", files.join(", ")));
            say(&format!("Reached: {}", if reached.is_empty() { "nothing".to_string() } else { reached.join(" ") }));

            if kind == "codex-renew" {
                let file = home.join("auth.json");
                let mut stored: Value = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null);

                stored["tokens"]["refresh_token"] = json!("renewed-refresh-0002");
                stored["last_refresh"] = json!("2099-01-01T00:00:00Z");
                let _ = std::fs::write(&file, stored.to_string());
            }

            result(true, "Looked at its Codex home.");
        }
        "engine" => {
            let arguments: Vec<String> = std::env::args().skip(1).collect();

            say(&format!("Engine: {}; arguments: {}", start.engine.as_deref().unwrap_or("(none)"), arguments.join(" ")));
            result(true, "Said which engine it runs.");
        }
        "permissions" => {
            let closed = start.sandbox.as_ref().map_or_else(|| "no sandbox".to_string(), |sandbox| sandbox.unreadable.join(" | "));

            say(&format!("Allowed: {}", start.allowed_tools.join(" | ")));
            say(&format!("Closed to the shell: {closed}"));
            result(true, "Listed what this thread may use.");
        }
        "analyse" => {
            agent.ask(protocol::PROPOSE_COMMENT, json!({ "body": format!("Analysis of {key}: the change belongs in one module.") }))?.ok();
            result(true, "Read the code; nothing was changed.");
        }
        "risky" => {
            write(cwd, ".github/workflows/ci.yml", "on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - run: make\n");
            write(cwd, "src/config.txt", "api_key = \"abcdef0123456789abcdef\"\n");
            commit(cwd, &format!("{key}: change the pipeline"));
            agent.ask(protocol::PROPOSE_PUSH, json!({ "note": "CI now builds with make." }))?.ok();
            result(true, "Changed the pipeline and proposed the push.");
        }
        _ => {
            write(cwd, &format!("agent-notes/{key}.md"), &format!("# {key}\n\n{summary}\n\nImplemented by the fake agent.\n"));
            commit(cwd, &format!("{key}: implement {}", hub_core::text::truncate(&summary, 50)));
            agent.ask(protocol::PROPOSE_COMMENT, json!({ "body": format!("Implemented on a branch; see the pull request. ({key})") }))?.ok();
            agent.ask(protocol::PROPOSE_PUSH, json!({ "note": "One commit, tests not run (no test suite)." }))?.ok();
            agent.ask(protocol::PROPOSE_PULL_REQUEST, json!({ "title": format!("{key} {summary}"), "body": format!("Implements {key}.") }))?.ok();
            say("The change is committed locally.");
            result(true, &format!("Implemented {key} in one commit and proposed a comment, the push and a pull request."));
        }
    }

    Some(())
}

/// Ends this process and everything it started (the helper leads its own process group).
fn end_with_children() -> ! {
    #[cfg(unix)]
    unsafe {
        libc::kill(0, libc::SIGKILL);
    }

    std::process::exit(0)
}

/// The leaky helper takes what its turn started out of the runner's reach on Linux, where the
/// helper runs under a keeper that ends every process below it (`process_tree`): it kills the
/// keeper, its parent, so that its children go to the system instead. Nothing happens where
/// its parent is not a keeper (macOS, or a test that starts it directly).
fn escape_the_keeper() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: getppid has no preconditions.
        let parent = unsafe { libc::getppid() };
        let name = std::fs::read_to_string(format!("/proc/{parent}/comm")).unwrap_or_default();

        if parent > 1 && name.trim_end() == hub_desktop_core::process_tree::KEEPER_NAME {
            // SAFETY: a signal to the process just named; it is this one's parent and so not yet collected.
            unsafe {
                libc::kill(parent, libc::SIGKILL);
            }
        }
    }
}

fn main() {
    let (sender, inbox) = mpsc::channel();
    let leaky = std::env::args().skip(1).any(|argument| argument == "--leaky");

    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str::<ToSidecar>(&line) {
                if matches!(message, ToSidecar::Stop) && END_ON_STOP.load(Ordering::SeqCst) {
                    end_with_children();
                }

                if matches!(message, ToSidecar::Stop) && leaky {
                    escape_the_keeper();
                }

                if sender.send(message).is_err() {
                    break;
                }
            }
        }

        // The input closed: whoever started this agent is gone. Nothing may work on unseen.
        end_with_children();
    });

    send(&FromSidecar::Ready { protocol: PROTOCOL_VERSION });

    let mut agent = Agent { inbox, requests: 0, ignore_stop: leaky };

    while let Ok(message) = agent.inbox.recv() {
        if let ToSidecar::Start(start) = message {
            let _ = COMMAND_ENV.set(start.env.clone());
            let _ = work(&mut agent, &start, leaky);

            break;
        }
    }
}
