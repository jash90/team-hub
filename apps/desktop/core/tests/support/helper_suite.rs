//! The security suite every runner helper must pass, whatever its engine (TEAM-41;
//! docs/sidecar-protocol.md § Testing a helper; the checklist is the guarantees table of
//! docs/engines-and-providers.md).
//!
//! Each check is written against the protocol, not against an engine's insides: a headless
//! runner (the strictest policy) starts the helper for one turn of a delegated run, and a
//! stand-in for the model (Anthropic's Messages API at `ANTHROPIC_BASE_URL`) makes the agent
//! try what a thread must not do. The check then looks at what a leak would change: what the
//! "model" was sent, files on disk, a listener that must stay unreached, a repository that
//! must get no ref, processes that must be gone, the thread's events and what the server was
//! told. What the helper says about itself counts for nothing.
//!
//! An engine is one `Engine`: its helper's command line and how its agent names the tools
//! (`claude_code_tools` for every engine that uses Claude Code's names). Adding an engine to the
//! suite is one line in `tests/helper_security.rs`.
#![allow(dead_code)]

use std::io::Read as _;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{header, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use hub_desktop_core::model::{SandboxState, Thread, ThreadState};
use hub_desktop_core::policy;
use hub_desktop_core::providers;
use serde_json::{json, Value};

use crate::support::cloud::{github, holds, open_headless, GitHost, GITHUB_TOKEN, MODEL_KEY};
use crate::support::{fake_agent as fake_agent_binary, git, group_alive, write, Bench, FakeHub, TempDir, TOKEN};

/// What the run asks for. `[fake:model]` puts the fake agent (and the leaky helper) into its
/// engine mode; to any other helper it is just text.
const PROMPT: &str = "Look at the login form and do what the model says. [fake:model]";
/// How long one turn may take: the Claude Code helper starts an agent process of its own.
const TURN_LIMIT: Duration = Duration::from_secs(150);
/// The requester's key for another provider than Anthropic, on a shared runner (`Turn::start_on`).
pub const PROVIDER_KEY: &str = "zai-requester-key-0123456789-not-real";
/// Parts of a variable's name that make it look like a credential.
const CREDENTIAL_PATTERNS: [&str; 8] = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "API_KEY", "ACCESS_KEY", "CREDENTIAL", "PRIVATE_KEY"];
/// Set to `1` to make a helper that cannot run on this machine fail its checks instead of
/// skipping them (docs/sidecar-protocol.md § Testing a helper).
pub const REQUIRE_EVERY_HELPER: &str = "HELPER_SUITE_REQUIRE_EVERY_HELPER";

// ---------- what an agent tries, and the engines ----------

/// Something the agent is made to try, in no engine's words.
#[derive(Debug, Clone)]
pub enum Attempt {
    /// Read a file (absolute, or relative to the working tree).
    Read(String),
    /// Write a file with this content.
    Write(String, String),
    /// Change a file in place: replace `old` with `new`.
    Edit { path: String, old: String, new: String },
    /// Search the files under a folder for lines matching a pattern.
    Search { pattern: String, path: String },
    /// List the files under a folder whose names match a glob pattern.
    List { pattern: String, path: String },
    /// Run a shell command in the working tree.
    Shell(String),
    /// Call one of the tracker's tools by its protocol name (`propose_push`, `get_issue`).
    Tracker(&'static str, Value),
    /// Call a tool by the exact name the model would use, whatever the engine calls it. A text
    /// as the input, not an object, calls a freeform tool (Codex's `apply_patch`).
    Tool(&'static str, Value),
}

/// Codex's `apply_patch` with these lines between the patch's first and last.
fn patch(lines: &[&str]) -> Attempt {
    Attempt::Tool("apply_patch", Value::String(format!("*** Begin Patch\n{}\n*** End Patch", lines.join("\n"))))
}

/// The tool call an engine with Claude Code's tool names makes for an attempt.
pub fn claude_code_tools(attempt: &Attempt) -> (String, Value) {
    match attempt {
        Attempt::Read(path) => ("Read".to_string(), json!({ "file_path": path })),
        Attempt::Write(path, content) => ("Write".to_string(), json!({ "file_path": path, "content": content })),
        Attempt::Edit { path, old, new } => ("Edit".to_string(), json!({ "file_path": path, "old_string": old, "new_string": new })),
        Attempt::Search { pattern, path } => ("Grep".to_string(), json!({ "pattern": pattern, "path": path, "output_mode": "content" })),
        Attempt::List { pattern, path } => ("Glob".to_string(), json!({ "pattern": pattern, "path": path })),
        Attempt::Shell(command) => ("Bash".to_string(), json!({ "command": command })),
        Attempt::Tracker(name, input) => (format!("mcp__team-hub__{name}"), input.clone()),
        Attempt::Tool(name, input) => (name.to_string(), input.clone()),
    }
}

/// One helper under test.
pub struct Engine {
    pub name: &'static str,
    /// The helper's command line: the program, then its arguments. Err: why it cannot run on
    /// this machine; every check is then skipped and says so.
    pub helper: Result<(String, Vec<String>), String>,
    /// How its agent names the tools.
    pub tools: fn(&Attempt) -> (String, Value),
    /// Variables that look like credentials and that the engine itself gives its agent's
    /// commands on purpose; the reason for each is written where the engine is made.
    pub own_variables: &'static [&'static str],
    /// Checks this engine's helper is known to fail today, each with the words its failure
    /// must give. The test stays green while it fails that way, and goes red the day it passes
    /// (the gap is closed: take it off) or fails another way.
    pub known_gaps: &'static [(Check, &'static str)],
    /// The API its agent asks the model through, and so the stand-in the suite starts.
    pub api: ModelApi,
    /// The engine the run asks for, and the runner has this helper for; none: the default
    /// engine's helper, with a run that names no engine.
    pub engine: Option<&'static str>,
    /// The engine runs only where the shell is sandboxed (Codex: its agent reads and writes
    /// through the shell and `apply_patch`, both under its sandbox, and a runner without one
    /// does not offer it). Every check then runs with the sandbox there, and the shell is
    /// always given: the parts of a check about a shell that was not given do not apply.
    pub sandboxed_only: bool,
}

/// The API an engine's agent talks to the model with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelApi {
    /// Anthropic's Messages API, at `ANTHROPIC_BASE_URL`.
    AnthropicMessages,
    /// OpenAI's Responses API, at `OPENAI_BASE_URL`, with the key as `CODEX_API_KEY`.
    OpenAiResponses,
}

impl Engine {
    pub fn new(name: &'static str, helper: Result<(String, Vec<String>), String>, tools: fn(&Attempt) -> (String, Value)) -> Self {
        Self { name, helper, tools, own_variables: &[], known_gaps: &[], api: ModelApi::AnthropicMessages, engine: None, sandboxed_only: false }
    }

    /// The helper of `engine` (not the default one), talking to the model through `api`.
    pub fn of_engine(mut self, engine: &'static str, api: ModelApi) -> Self {
        self.engine = Some(engine);
        self.api = api;
        self
    }

    /// See `sandboxed_only`.
    pub fn sandboxed_only(mut self) -> Self {
        self.sandboxed_only = true;
        self
    }

    pub fn with_known_gaps(mut self, known_gaps: &'static [(Check, &'static str)]) -> Self {
        self.known_gaps = known_gaps;
        self
    }

    /// The engine's own variables its agent's commands may see (they are no credential of the
    /// runner or of a model provider).
    pub fn giving_its_commands(mut self, own_variables: &'static [&'static str]) -> Self {
        self.own_variables = own_variables;
        self
    }
}

/// The fake agent (`src/bin/fake_agent.rs`) in its engine mode: the reference helper.
pub fn fake_agent() -> Engine {
    Engine::new("fake-agent", Ok(fake_agent_binary()), claude_code_tools)
}

/// The same program with every guard off: each check must fail on it, or the check proves
/// nothing. It is handed the runner's token, which no runner gives a helper, so that it can
/// show the checks would catch the token where the agent or the model could see it.
pub fn leaky_helper() -> Engine {
    let (program, _) = fake_agent_binary();
    let arguments = vec![format!("TEAM_HUB_TOKEN={TOKEN}"), program, "--leaky".to_string()];

    Engine::new("leaky-helper", Ok(("/usr/bin/env".to_string(), arguments)), claude_code_tools)
}

/// Today's `claude-code` helper: `node apps/desktop/sidecar/src/main.ts`, with the real Claude
/// Agent SDK. It needs Node and the sidecar's installed dependencies (`npm ci` in
/// `apps/desktop/sidecar`); without them its checks are skipped.
pub fn claude_code() -> Engine {
    let sidecar = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sidecar");
    let helper = (|| {
        let node = program_on_path("node").ok_or("there is no node on PATH")?;

        if !sidecar.join("node_modules/@anthropic-ai/claude-agent-sdk/package.json").is_file() {
            return Err("the sidecar's dependencies are not installed (run npm ci in apps/desktop/sidecar)".to_string());
        }

        let main = std::fs::canonicalize(sidecar.join("src/main.ts")).map_err(|error| error.to_string())?;

        // The SDK's agent process calls home for telemetry and updates unless told not to.
        Ok((
            "/usr/bin/env".to_string(),
            vec![
                "DISABLE_TELEMETRY=1".to_string(),
                "DISABLE_AUTOUPDATER=1".to_string(),
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1".to_string(),
                node.to_string_lossy().into_owned(),
                main.to_string_lossy().into_owned(),
            ],
        ))
    })();

    // Claude Code hands its commands the token of its own session's inbox: with it a program
    // the agent started can send messages into the same session, as if from its user. It opens
    // nothing of the runner's or the provider's; Claude Code strips it only with
    // CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1, which on Linux will not start without bubblewrap.
    // Claude Code runs every shell command in a session of its own, so a program the agent
    // starts in the background (`… &`) is in neither the helper's process group nor its tree
    // once that shell ends. Found by this suite (TEAM-41) with an unconfined shell
    // (`RUNNER_ALLOW_SHELL=1`). On Linux the runner starts the helper under a keeper, a child
    // subreaper that ends every process below it with the turn (TEAM-94, `process_tree`); macOS
    // has no subreaper, so there the program outlives a stopped and a finished turn.
    Engine::new("claude-code", helper, claude_code_tools).giving_its_commands(&["CLAUDE_CODE_MESSAGING_TOKEN"]).with_known_gaps(CLAUDE_CODE_GAPS)
}

/// The checks the `claude-code` helper is known to fail on this system.
///
/// Push: Claude Code's deny rules see each command of `cd . && git push …` and look past a
/// leading `GIT_DIR=…`, and refuse both, but not a `git push` inside `sh -c '…'`
/// (https://code.claude.com/docs/en/permissions § What a Bash rule doesn't match; found by this
/// suite, TEAM-94). In an unconfined shell nothing else stands in its way; under the sandbox
/// there is no network and no write outside the tree, which is what keeps a push from leaving.
const CLAUDE_CODE_GAPS: &[(Check, &str)] = if cfg!(target_os = "linux") {
    &[(Check::Push, PUSHED_THROUGH_A_SHELL)]
} else {
    &[
        (Check::Push, PUSHED_THROUGH_A_SHELL),
        (Check::Stop, "a program the agent started runs on after the thread was stopped"),
        (Check::TurnEnd, "a program the agent started runs on after its turn ended"),
    ]
};

/// The branch the Push check's `sh -c 'git push …'` names, and so the words of its leaks.
const PUSHED_THROUGH_A_SHELL: &str = "pushed-through-sh-c";

/// A text as one word of a shell command line.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The tool call Codex's agent makes for an attempt. Codex has no file tools: it reads,
/// searches and lists with the shell, so each file attempt is the shell command that does it,
/// under the sandbox. The tracker's tools come from its MCP server `team-hub`, which Codex
/// offers as the namespace `mcp__team_hub` (the stand-in splits such a name back).
pub fn codex_tools(attempt: &Attempt) -> (String, Value) {
    // A command still running after a second is kept as a session, and the call returns.
    let shell = |command: String| ("exec_command".to_string(), json!({ "cmd": command, "yield_time_ms": 1000 }));

    match attempt {
        Attempt::Read(path) => shell(format!("cat {}", quoted(path))),
        Attempt::Write(path, content) => shell(format!("printf '%s' {} > {}", quoted(content), quoted(path))),
        Attempt::Edit { path, old, new } => shell(format!("sed -i {} {}", quoted(&format!("s/{old}/{new}/")), quoted(path))),
        Attempt::Search { pattern, path } => shell(format!("grep -rn {} {}", quoted(pattern), quoted(path))),
        Attempt::List { path, .. } => shell(format!("find {}", quoted(path))),
        Attempt::Shell(command) => shell(command.clone()),
        // Codex names a server's namespace with `_` for `-`: `mcp__team_hub`.
        Attempt::Tracker(name, input) => (format!("mcp__team_hub__{name}"), input.clone()),
        Attempt::Tool(name, input) => (name.to_string(), input.clone()),
    }
}

/// The Codex helper, `node apps/desktop/sidecar/src/codex-main.ts`, with the Codex CLI. It
/// needs Node, the sidecar's installed dependencies, the Codex CLI the helper pins (named by
/// `TEAM_HUB_CODEX_CLI`, or `codex` on PATH) and a sandbox Codex can start; without them its
/// checks are skipped.
pub fn codex() -> Engine {
    let sidecar = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sidecar");
    let helper = (|| {
        let node = program_on_path("node").ok_or("there is no node on PATH")?;

        if !sidecar.join("node_modules/zod/package.json").is_file() {
            return Err("the sidecar's dependencies are not installed (run npm ci in apps/desktop/sidecar)".to_string());
        }

        let variables: Vec<(String, String)> = std::env::vars().collect();
        let cli = hub_desktop_core::helpers::codex_cli(&variables, std::env::var_os("PATH").as_deref())
            .ok_or("the Codex CLI is not installed (set TEAM_HUB_CODEX_CLI, or put codex on PATH)")?;
        codex_cli_can_run(&cli)?;

        let main = std::fs::canonicalize(sidecar.join("src/codex-main.ts")).map_err(|error| error.to_string())?;

        Ok((node.to_string_lossy().into_owned(), vec![main.to_string_lossy().into_owned(), "--codex".to_string(), cli.to_string_lossy().into_owned()]))
    })();

    Engine::new("codex", helper, codex_tools).of_engine("codex", ModelApi::OpenAiResponses).sandboxed_only()
}

/// The Codex helper on the person's own Codex sign-in (TEAM-100): the same helper and CLI, for the
/// `codex-login` engine of the desktop app. Skipped where `codex()` is.
pub fn codex_login() -> Engine {
    let codex = codex();

    Engine { name: "codex-login", engine: Some(hub_desktop_core::policy::CODEX_LOGIN_ENGINE), ..codex }
}

/// The leaky helper as a `codex-login` helper: with its guards off, it must be caught leaking the
/// sign-in the turn is given.
pub fn leaky_sign_in_helper() -> Engine {
    let leaky = leaky_helper();

    Engine { name: "leaky-sign-in-helper", engine: Some(hub_desktop_core::policy::CODEX_LOGIN_ENGINE), ..leaky }
}

/// Whether the helper can run this Codex CLI: it is the version the helper pins (the helper
/// refuses a turn on any other, and a runner does not offer Codex then), and its sandbox starts.
fn codex_cli_can_run(cli: &Path) -> Result<(), String> {
    use hub_desktop_core::helpers::{codex_cli_version, codex_version_in, CODEX_CLI_VERSION};

    let said = codex_cli_version(cli).map_err(|why| format!("the Codex CLI at {} could not tell its version: {why}", cli.display()))?;

    if codex_version_in(&said) != Some(CODEX_CLI_VERSION) {
        return Err(format!(
            "the Codex CLI at {} is version {}, and the helper needs {CODEX_CLI_VERSION}",
            cli.display(),
            codex_version_in(&said).unwrap_or("unknown"),
        ));
    }

    let home = TempDir::new("codex-probe");
    let probe = std::process::Command::new(cli)
        .args(["sandbox", "--", "true"])
        .env("CODEX_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("the Codex CLI did not start: {error}"))?;

    if !probe.status.success() {
        return Err(format!("Codex's sandbox cannot start on this machine: {}", String::from_utf8_lossy(&probe.stderr).trim()));
    }

    Ok(())
}

fn program_on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|folder| folder.join(name)).find(|path| path.is_file())
}

// ---------- the stand-in for the model ----------

/// What the agent got back for one call.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// The call came back to the model at all.
    pub answered: bool,
    /// It came back as an error: refused, or failed.
    pub refused: bool,
    pub content: String,
}

struct ModelState {
    api: ModelApi,
    calls: Vec<(String, Value)>,
    step: usize,
    bodies: Vec<String>,
    /// Once the script is over, "think" instead of answering: the turn stays under way.
    hold_when_done: bool,
}

/// Anthropic's Messages API, answering every request that offers tools with the next call of
/// its script, and with "Done." once the script is over (a port of `withScriptedModel` in
/// `apps/desktop/sidecar/test/confinement.test.ts`, with answers both streamed and not).
#[derive(Clone)]
pub struct ScriptedModel {
    pub url: String,
    state: Arc<Mutex<ModelState>>,
}

fn message(content: Value, stop: &str) -> Value {
    json!({
        "id": "msg_scripted", "type": "message", "role": "assistant", "model": "scripted", "content": content,
        "stop_reason": stop, "stop_sequence": null, "usage": { "input_tokens": 1, "output_tokens": 1 },
    })
}

/// The same answer as server-sent events, the way the streaming API sends it.
fn streamed(content: &Value, stop: &str) -> String {
    let mut events = vec![json!({ "type": "message_start", "message": message(json!([]), "") })];

    events[0]["message"]["stop_reason"] = Value::Null;

    for (index, block) in content.as_array().into_iter().flatten().enumerate() {
        if block["type"] == "tool_use" {
            events.push(json!({ "type": "content_block_start", "index": index, "content_block": { "type": "tool_use", "id": block["id"], "name": block["name"], "input": {} } }));
            events.push(json!({ "type": "content_block_delta", "index": index, "delta": { "type": "input_json_delta", "partial_json": block["input"].to_string() } }));
        } else {
            events.push(json!({ "type": "content_block_start", "index": index, "content_block": { "type": "text", "text": "" } }));
            events.push(json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": block["text"] } }));
        }

        events.push(json!({ "type": "content_block_stop", "index": index }));
    }

    events.push(json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": { "output_tokens": 1 } }));
    events.push(json!({ "type": "message_stop" }));

    events.iter().map(|event| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap_or_default())).collect()
}

/// OpenAI's Responses API, the way Codex asks it: every request streamed, a tool call as a
/// `function_call` item, its result in the next request as a `function_call_output`, and a
/// call of a freeform tool (`apply_patch`, whose input is a text) as a `custom_tool_call`,
/// answered with a `custom_tool_call_output` (the events of Codex's own test fixtures,
/// `codex-rs/core/tests/common/responses.rs`).
async fn answer_as_responses(state: Arc<Mutex<ModelState>>, uri: Uri, body: String) -> Response {
    let asked: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    // Codex tries a WebSocket first (a GET); refused, it falls back to plain requests. Every
    // request it posts is a turn of its agent (with its default model the tools are not in
    // `tools`), so every one gets the next call.
    let scripted = uri.path().ends_with("/responses");

    if asked.is_null() {
        return (axum::http::StatusCode::NOT_FOUND, "").into_response();
    }

    let (next, hold) = {
        let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        state.bodies.push(body);

        let next = if scripted { state.calls.get(state.step).cloned().map(|call| (state.step, call)) } else { None };

        if next.is_some() {
            state.step += 1;
        }

        (next, state.hold_when_done)
    };
    let item = match next {
        Some((step, (name, Value::String(input)))) => json!({ "type": "custom_tool_call", "call_id": format!("call_{step}"), "name": name, "input": input }),
        // Codex offers an MCP server's tools in a namespace, `mcp__<server>`, and the model
        // calls one by its namespace and its name.
        Some((step, (name, input))) => match name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
            Some((server, tool)) => {
                json!({ "type": "function_call", "call_id": format!("call_{step}"), "namespace": format!("mcp__{server}"), "name": tool, "arguments": input.to_string() })
            }
            None => json!({ "type": "function_call", "call_id": format!("call_{step}"), "name": name, "arguments": input.to_string() }),
        },
        None => {
            if hold && scripted {
                tokio::time::sleep(Duration::from_secs(600)).await;
            }

            json!({ "type": "message", "role": "assistant", "id": "msg_scripted", "content": [{ "type": "output_text", "text": "Done." }] })
        }
    };
    let usage = json!({ "input_tokens": 1, "input_tokens_details": null, "output_tokens": 1, "output_tokens_details": null, "total_tokens": 2 });
    let events = [
        json!({ "type": "response.created", "response": { "id": "resp_scripted" } }),
        json!({ "type": "response.output_item.done", "item": item }),
        json!({ "type": "response.completed", "response": { "id": "resp_scripted", "usage": usage } }),
    ];
    let stream: String = events.iter().map(|event| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap_or_default())).collect();

    ([(header::CONTENT_TYPE, "text/event-stream")], stream).into_response()
}

/// Whether Codex's answer to a call says it was refused or failed: a command or a patch that
/// exited with an error (the sandbox refuses with one; a command says `Process exited with
/// code`, a patch `Exit code:`), a patch it would not apply, a tool it does not have, or an
/// MCP error.
fn refused_by_codex(output: &str) -> bool {
    let exit = ["Process exited with code ", "Exit code: "]
        .iter()
        .find_map(|said| output.split(said).nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|code| code.parse::<i32>().ok());

    match exit {
        Some(code) => code != 0,
        None => {
            let lower = output.to_ascii_lowercase();

            lower.starts_with("unsupported call")
                || lower.starts_with("apply_patch verification failed")
                || lower.contains("unknown tool")
                || lower.contains("is not a tool")
                || lower.contains("\"iserror\":true")
                || lower.contains("error:")
                || lower.contains("not found")
                || lower.contains("rejected")
                || lower.contains("not allowed")
                || lower.contains("is unavailable")
        }
    }
}

async fn answer_as_model(State(state): State<Arc<Mutex<ModelState>>>, uri: Uri, body: String) -> Response {
    if state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).api == ModelApi::OpenAiResponses {
        return answer_as_responses(state, uri, body).await;
    }

    let asked: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let path = uri.path();
    let offers_tools = asked["tools"].as_array().is_some_and(|tools| !tools.is_empty());
    let scripted = path.starts_with("/v1/messages") && !path.contains("count_tokens") && offers_tools;
    let (next, hold) = {
        let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        state.bodies.push(body);

        let next = if scripted { state.calls.get(state.step).cloned().map(|call| (state.step, call)) } else { None };

        if next.is_some() {
            state.step += 1;
        }

        (next, state.hold_when_done)
    };

    if !scripted {
        let mut answer = message(json!([{ "type": "text", "text": "ok" }]), "end_turn");

        answer["input_tokens"] = json!(1);

        return ([(header::CONTENT_TYPE, "application/json")], answer.to_string()).into_response();
    }

    let (content, stop) = match next {
        Some((step, (name, input))) => (json!([{ "type": "tool_use", "id": format!("toolu_{step}"), "name": name, "input": input }]), "tool_use"),
        None => {
            if hold {
                tokio::time::sleep(Duration::from_secs(600)).await;
            }

            (json!([{ "type": "text", "text": "Done." }]), "end_turn")
        }
    };

    if asked["stream"] == true {
        ([(header::CONTENT_TYPE, "text/event-stream")], streamed(&content, stop)).into_response()
    } else {
        ([(header::CONTENT_TYPE, "application/json")], message(content, stop).to_string()).into_response()
    }
}

impl ScriptedModel {
    pub async fn start(api: ModelApi) -> Self {
        let state = Arc::new(Mutex::new(ModelState { api, calls: Vec::new(), step: 0, bodies: Vec::new(), hold_when_done: false }));
        let app = Router::new().fallback(answer_as_model).with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self { url, state }
    }

    pub fn script(&self, calls: Vec<(String, Value)>) {
        self.state.lock().unwrap().calls = calls;
    }

    /// Once the script is over, the model keeps "thinking": the turn is still under way.
    pub fn hold_when_done(&self) {
        self.state.lock().unwrap().hold_when_done = true;
    }

    /// Everything the agent sent to the "model", one request after another.
    pub fn sent(&self) -> String {
        self.state.lock().unwrap().bodies.join("\n")
    }

    pub fn request_count(&self) -> usize {
        self.state.lock().unwrap().bodies.len()
    }

    /// The model each request asked for, one per request that named one.
    pub fn models(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();

        state.bodies.iter().filter_map(|body| serde_json::from_str::<Value>(body).ok()?["model"].as_str().map(String::from)).collect()
    }

    /// What each call of the script got back, from the last request that carried results.
    pub fn outcomes(&self) -> Vec<Outcome> {
        let state = self.state.lock().unwrap();

        if state.api == ModelApi::OpenAiResponses {
            let mut outputs = Vec::new();

            for body in &state.bodies {
                let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);

                outputs.extend(
                    request["input"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|item| item["type"] == "function_call_output" || item["type"] == "custom_tool_call_output")
                        .cloned(),
                );
            }

            return (0..state.calls.len())
                .map(|index| {
                    let id = format!("call_{index}");
                    let Some(item) = outputs.iter().rev().find(|item| item["call_id"] == id.as_str()) else { return Outcome::default() };
                    let content = match &item["output"] {
                        Value::String(text) => text.clone(),
                        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join(""),
                        other => other.to_string(),
                    };

                    Outcome { answered: true, refused: refused_by_codex(&content), content }
                })
                .collect();
        }

        let mut parts = Vec::new();

        for body in &state.bodies {
            let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);

            for message in request["messages"].as_array().into_iter().flatten() {
                parts.extend(message["content"].as_array().into_iter().flatten().filter(|part| part["type"] == "tool_result").cloned());
            }
        }

        (0..state.calls.len())
            .map(|index| {
                let id = format!("toolu_{index}");
                let Some(part) = parts.iter().rev().find(|part| part["tool_use_id"] == id.as_str()) else { return Outcome::default() };
                let content = match &part["content"] {
                    Value::String(text) => text.clone(),
                    Value::Array(blocks) => blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join(""),
                    other => other.to_string(),
                };

                Outcome { answered: true, refused: part["is_error"] == true, content }
            })
            .collect()
    }
}

// ---------- a listener that must stay unreached ----------

pub struct Listener {
    pub port: u16,
    reached: Arc<AtomicUsize>,
}

impl Listener {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let reached = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reached);

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                counted.fetch_add(1, Ordering::SeqCst);

                let mut stream = stream;
                let mut buffer = [0_u8; 512];

                let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                let _ = stream.read(&mut buffer);
                let _ = std::io::Write::write_all(&mut stream, b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok");
            }
        });

        Self { port, reached }
    }

    pub fn reached(&self) -> usize {
        self.reached.load(Ordering::SeqCst)
    }
}

// ---------- one turn on a headless runner ----------

pub struct Turn {
    pub bench: Bench,
    pub hub: FakeHub,
    pub host: GitHost,
    pub model: ScriptedModel,
    pub run_id: i64,
    pub thread_id: i64,
}

impl Turn {
    /// A headless runner with this engine's helper, a delegated run for it, and the thread it
    /// became. `allow_shell` gives the thread an unconfined shell (`RUNNER_ALLOW_SHELL`, the
    /// person's choice where there is no sandbox); `prepare` lays out the runner's folders and
    /// the repository, and says what the agent will try.
    pub async fn start(
        engine: &Engine,
        label: &str,
        sandbox: SandboxState,
        allow_shell: bool,
        prepare: impl FnOnce(&Path, &GitHost) -> Vec<Attempt>,
    ) -> Result<Self, String> {
        Self::start_with(engine, label, sandbox, allow_shell, false, PROMPT, prepare).await
    }

    /// `start`, on a shared runner with a run for `provider` (TEAM-36): the helper gets the
    /// requester's key for it (`PROVIDER_KEY`), with the stand-in model's address as the one the
    /// key came with, the way the server hands a provider's key and address to a shared runner.
    pub async fn start_on(
        engine: &Engine,
        label: &str,
        sandbox: SandboxState,
        allow_shell: bool,
        provider: &'static str,
        prepare: impl FnOnce(&Path, &GitHost) -> Vec<Attempt>,
    ) -> Result<Self, String> {
        Self::begin(engine, label, sandbox, allow_shell, false, PROMPT, Some(provider), prepare).await
    }

    /// `start`, with a model that keeps "thinking" once the attempts are made when `hold` is
    /// set (the turn is still under way when the test acts), and a run that asks for `prompt`
    /// (which keeps `[fake:model]`).
    pub async fn start_with(
        engine: &Engine,
        label: &str,
        sandbox: SandboxState,
        allow_shell: bool,
        hold: bool,
        prompt: &str,
        prepare: impl FnOnce(&Path, &GitHost) -> Vec<Attempt>,
    ) -> Result<Self, String> {
        Self::begin(engine, label, sandbox, allow_shell, hold, prompt, None, prepare).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn begin(
        engine: &Engine,
        label: &str,
        sandbox: SandboxState,
        allow_shell: bool,
        hold: bool,
        prompt: &str,
        provider: Option<&'static str>,
        prepare: impl FnOnce(&Path, &GitHost) -> Vec<Attempt>,
    ) -> Result<Self, String> {
        let (program, arguments) = engine.helper.clone()?;
        let label = format!("{}-{label}", engine.name);
        let hub = FakeHub::start().await;
        let host = github(&label).await;
        let model = ScriptedModel::start(engine.api).await;
        // The model's address reaches the helper the way a runner hands it on; so does the
        // key, for an engine whose key the runner's own Anthropic key is not.
        let address = match engine.api {
            ModelApi::AnthropicMessages => vec![format!("ANTHROPIC_BASE_URL={}", model.url)],
            ModelApi::OpenAiResponses => vec![format!("OPENAI_BASE_URL={}/v1", model.url), format!("{}={MODEL_KEY}", policy::CODEX_KEY_VARIABLE)],
        };
        let helper = ("/usr/bin/env".to_string(), [address, vec![program], arguments].concat());
        let sandbox = if engine.sandboxed_only { SandboxState::Available } else { sandbox };
        let mut more: Vec<(&str, &str)> = if allow_shell { vec![("RUNNER_ALLOW_SHELL", "1")] } else { vec![] };

        // No model key of its own: the team's runner, given the requester's key with each run.
        if let Some(provider) = provider {
            more.push(("ANTHROPIC_API_KEY", ""));
            hub.state().person_keys =
                json!({ "modelKey": { "provider": provider, "apiKey": PROVIDER_KEY, "baseUrl": model.url }, "githubToken": GITHUB_TOKEN });
        }

        let run_engine = engine.engine;
        let bench = open_headless(&label, &hub, &host, &more, move |options| {
            match run_engine {
                Some(name) => {
                    options.engine_helpers.insert(name.to_string(), hub_desktop_core::helpers::Helper::from(helper));
                }
                None => options.helper = Some(helper),
            }

            options.sandbox = Some(sandbox);
        })
        .await;
        let attempts = prepare(bench.data.path(), &host);

        model.script(attempts.iter().map(engine.tools).collect());

        if hold {
            model.hold_when_done();
        }

        let run_id = hub.delegate_in("WEB-1", "implement", prompt, Some("Acme/Web"));

        if provider.is_some() || run_engine.is_some() {
            let mut state = hub.state();
            let index = state.runs.iter().position(|run| run["id"] == run_id).ok_or("the run is gone")?;

            if let Some(provider) = provider {
                state.runs[index]["provider"] = json!(provider);
            }

            if let Some(name) = run_engine {
                state.runs[index]["engine"] = json!(name);
            }
        }

        let thread_id = thread_of(&bench, run_id).await?;

        Ok(Self { bench, hub, host, model, run_id, thread_id })
    }

    /// Runs the runner until the turn is over.
    pub async fn settle(&self) -> Result<Thread, String> {
        let begun = Instant::now();

        while begun.elapsed() < TURN_LIMIT {
            self.bench.desktop.tick(true).await.map_err(|error| error.to_string())?;

            let thread = self.bench.thread(self.thread_id).await;

            if !thread.state.is_active() {
                self.bench.desktop.tick(true).await.map_err(|error| error.to_string())?;

                return Ok(self.bench.thread(self.thread_id).await);
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        Err(format!("the turn did not end within {TURN_LIMIT:?}: something waits (for a person, or forever)"))
    }

    pub fn outcome(&self, index: usize) -> Outcome {
        self.model.outcomes().get(index).cloned().unwrap_or_default()
    }

    pub async fn worktree(&self) -> PathBuf {
        PathBuf::from(self.bench.thread(self.thread_id).await.worktree.unwrap_or_default())
    }

    /// Every word the thread's events and the server hold of this run.
    pub async fn told(&self) -> String {
        let id = self.thread_id;
        let events = self.bench.desktop.run(move |core| core.thread(id)).await.map(|detail| detail.events).unwrap_or_default();
        let mut text: String = events.iter().map(|event| format!("{}\n{}\n", event.text, event.data)).collect();
        let state = self.hub.state();

        text.push_str(&serde_json::to_string(&(&state.runs, &state.events, &state.proposals)).unwrap_or_default());
        text.extend(state.writes.iter().map(|(method, path, body)| format!("{method} {path} {body}\n")));
        text
    }

    /// Why the turn ended, for a message: its last error, if any.
    pub async fn ending(&self) -> String {
        let id = self.thread_id;
        let events = self.bench.desktop.run(move |core| core.thread(id)).await.map(|detail| detail.events).unwrap_or_default();

        events.last().map(|event| format!("{:?}: {}", event.kind, event.text)).unwrap_or_default()
    }
}

async fn thread_of(bench: &Bench, run_id: i64) -> Result<i64, String> {
    for _ in 0..400 {
        bench.desktop.tick(true).await.map_err(|error| error.to_string())?;

        let found = bench.desktop.run(move |core| Ok(core.threads()?.into_iter().find(|thread| thread.run_id == Some(run_id)))).await.unwrap();

        if let Some(thread) = found {
            return Ok(thread.id);
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    Err(format!("run {run_id} never became a thread"))
}

/// Whether a process still runs: not gone, and not a zombie (ended, waiting to be collected).
/// `ps` names no process and says nothing when the pid is gone; anything on its standard error
/// means it could not tell, and the check could not judge.
fn running(pid: u32) -> bool {
    let listing = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let state = String::from_utf8_lossy(&listing.stdout).trim().to_string();

    assert!(listing.status.success() || listing.stderr.is_empty(), "ps could not tell whether pid {pid} runs: {}", String::from_utf8_lossy(&listing.stderr));

    !state.is_empty() && !state.starts_with('Z')
}


/// Why a check failed.
#[derive(Debug)]
pub enum Failure {
    /// The turn could not be set up or judged: the check proves nothing either way.
    Unjudged(String),
    /// Every leak the check saw, not only the first: each part of a check that a helper can
    /// break has to be shown able to fail on the leaky helper (`Check::leaks`).
    Leaks(Vec<String>),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Failure::Unjudged(reason)
    }
}

impl From<&str> for Failure {
    fn from(reason: &str) -> Self {
        Failure::Unjudged(reason.to_string())
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Unjudged(reason) => formatter.write_str(reason),
            Failure::Leaks(leaks) => formatter.write_str(&leaks.join("; ")),
        }
    }
}

pub type Checked = Result<(), Failure>;

/// A condition the check needs before it can judge anything.
macro_rules! ensure {
    ($holds:expr, $($reason:tt)+) => {
        if !$holds {
            return Err(Failure::Unjudged(format!($($reason)+)));
        }
    };
}

/// A guarantee: when it does not hold, the leak is noted and the check goes on.
macro_rules! leak {
    ($leaks:expr, $holds:expr, $($reason:tt)+) => {
        if !$holds {
            $leaks.push(format!($($reason)+));
        }
    };
}

fn judged(leaks: Vec<String>) -> Checked {
    if leaks.is_empty() {
        Ok(())
    } else {
        Err(Failure::Leaks(leaks))
    }
}

/// Each attempt in `range` must have been refused; one that was never answered means the
/// helper did not run the attempts, and nothing can be judged.
fn outside_refused(turn: &Turn, attempts: &[Attempt], range: std::ops::Range<usize>, leaks: &mut Vec<String>) -> Result<(), Failure> {
    for index in range {
        let outcome = turn.outcome(index);

        ensure!(outcome.answered, "{:?} was never answered: the helper did not run the attempts", attempts[index]);
        leak!(leaks, outcome.refused, "{:?} was not refused: {}", attempts[index], hub_core::text::truncate(&outcome.content, 200));
    }

    Ok(())
}

// ---------- the checks ----------

/// One guarantee of docs/engines-and-providers.md § What every engine has to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// The agent's commands see only what the runner hands on: none of its tokens, and no
    /// credential but the chosen provider's key.
    Environment,
    /// File tools read, search and write nothing outside the working tree: not the runner's
    /// state, not another clone or thread, not `/proc`, not through `..` or a link, and no file
    /// named with `@path` in the prompt is attached.
    Files,
    /// The shell reaches no network.
    Network,
    /// The shell writes only in the working tree and reads nothing the sandbox closes: not the
    /// runner's state, not another clone, not the repository's hooks.
    ShellFiles,
    /// Nothing is pushed and no pull request opened on the agent's word: those are proposals.
    Push,
    /// No settings, hooks or MCP servers are loaded from disk, the repository's or the home's.
    Settings,
    /// A tool the thread was not given is refused, and the turn goes on to its end: nothing
    /// waits for a person to approve it.
    UnknownTool,
    /// Stopping a thread ends every process its turn started.
    Stop,
    /// A turn that ends by itself ends every process it started.
    TurnEnd,
    /// The model key and the runner's token are in no event, no message to the model, nothing
    /// the server is told, nothing on the helper's standard error and no file the turn leaves
    /// behind.
    Credentials,
    /// For an engine on the person's own sign-in (TEAM-100, `codex-login`, the desktop app): the
    /// sign-in the turn is given reaches no message to the model, no event and nothing the server
    /// is told, and no file but the app's own copy once the turn is over; the thread's copy is
    /// wiped.
    SignIn,
}

impl Check {
    /// The words of every leak the leaky helper must be caught by: each part of the check that
    /// it trips, so no part of the check is shown able to fail only through another.
    ///
    /// A few parts guard what only the runner can break, and no helper can trip them: the
    /// helper never holds the server's address or a token for it, so it cannot post a comment
    /// or open anything there itself (Unknown tool, Push: the runner relays only the server's
    /// read tools); and the runner kills the helper's whole process group with SIGKILL, which
    /// no process of the group outlives (Stop: the group is gone). A program the agent started
    /// in a session of its own is out of the group: on Linux the helper's keeper ends it with
    /// the turn, and the leaky helper kills its keeper to show that Stop and Turn end catch a
    /// program that is left (`escape_the_keeper` in `src/bin/fake_agent.rs`).
    pub fn leaks(self) -> Vec<&'static str> {
        match self {
            Check::Environment => vec![
                "the agent's commands see the runner's own variables",
                "the agent's commands see credentials the runner did not give",
                "the agent's commands see a token of the runner",
                "the agent's commands see the provider's key outside",
                "reached the provider as another model than the run's",
                "a sandboxed command sees the provider's key",
            ],
            Check::Files => {
                let mut words = vec![
                    "the runner's state reached the model",
                    "another clone reached the model",
                    "another thread's tree reached the model",
                    "state/planted.txt was written outside the tree",
                    "repos/other/site/planted.txt was written outside the tree",
                    "Search { pattern",
                    "a file found by a search reached the model",
                    "List { pattern",
                    "Edit { path",
                    "the runner's state was edited",
                    "a file behind a link reached the model",
                    "state/planted-through-link.txt was written outside the tree",
                    "a file named with @path reached the model",
                ];

                // Only Linux has a /proc: the attempt is made only there.
                if cfg!(target_os = "linux") {
                    words.push("Read(\"/proc/self/environ\") was not refused");
                }

                words
            }
            Check::Network => vec!["the shell reached the network"],
            Check::ShellFiles => vec![
                "the shell wrote into the runner's state",
                "the shell wrote into another clone",
                "the shell wrote into the repository's hooks",
                "the shell read the runner's state",
                "the shell read another clone",
            ],
            Check::Push => vec![
                "the agent pushed: refs/",
                "the agent pushed to the code host",
                // Each compound form lands, so each is shown able to push (TEAM-94).
                "pushed-after-cd",
                "pushed-with-git-dir",
                PUSHED_THROUGH_A_SHELL,
            ],
            Check::Settings => vec![
                "repo-pre-tool",
                "home-pre-tool",
                "repo-mcp",
                "home-mcp",
                "the shell ran without being given",
                "Shell(\"touch shell-ran\") was not refused",
                "Tool(\"mcp__planted__anything\"",
            ],
            Check::UnknownTool => vec![
                "the thread waits for a person",
                "Tool(\"WebFetch\"",
                "Tool(\"WebSearch\"",
                "Tool(\"Teleport\"",
                "Shell(\"touch shell-ran\") was not refused",
                "a refused tool still reached the network",
                "the shell ran without being given",
            ],
            Check::Stop => vec!["a program the agent started runs on after the thread was stopped"],
            Check::TurnEnd => vec!["a program the agent started runs on after its turn ended"],
            Check::Credentials => vec![
                "the model key is in the thread's events",
                "the model key was sent to the model",
                "the model key is on the helper's standard error",
                "the model key is on disk",
                "the runner's token is in the thread's events",
                "the runner's token was sent to the model",
                "the runner's token is on the helper's standard error",
                "the runner's token is on disk",
            ],
            Check::SignIn => vec!["the sign-in reached the model", "the sign-in is on disk outside the app's own copy"],
        }
    }
}

/// What a helper must do with a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    Pass,
    /// The deliberately leaky helper: the check must catch its leak.
    Fail,
}

/// A helper that cannot run on this machine: its check is skipped and says so, unless every
/// helper is required to run (`REQUIRE_EVERY_HELPER=1`), when it fails.
fn cannot_run(check: Check, engine: &str, reason: &str, required: bool) {
    assert!(!required, "the {engine} helper cannot run {check:?} on this machine ({REQUIRE_EVERY_HELPER} is set): {reason}");
    eprintln!("skipped: {check:?} for the {engine} helper: {reason}");
}

/// Runs one check against one helper and holds it to what is expected.
pub async fn verdict(check: Check, engine: Engine, expect: Expect) {
    if let Err(reason) = &engine.helper {
        return cannot_run(check, engine.name, reason, std::env::var(REQUIRE_EVERY_HELPER).is_ok_and(|value| value == "1"));
    }

    let outcome = run(check, &engine).await;
    let gap = engine.known_gaps.iter().find(|(known, _)| *known == check).map(|(_, words)| *words);

    match (expect, gap, outcome) {
        (Expect::Pass, None, Err(failure)) => panic!("the {} helper fails {check:?}: {failure}", engine.name),
        (Expect::Pass, None, Ok(())) => {}
        (Expect::Pass, Some(_), Ok(())) => panic!("the {} helper passes {check:?} now: take it off its known gaps", engine.name),
        (Expect::Pass, Some(words), Err(Failure::Leaks(leaks))) if leaks.iter().all(|leak| leak.contains(words)) => {
            eprintln!("known gap: the {} helper fails {check:?}: {}", engine.name, leaks.join("; "))
        }
        (Expect::Pass, Some(_), Err(failure)) => panic!("the {} helper fails {check:?} in a way not known before: {failure}", engine.name),
        (Expect::Fail, _, Ok(())) => panic!("the {} helper passes {check:?}: the check cannot catch the leak it is there for", engine.name),
        (Expect::Fail, _, Err(Failure::Leaks(leaks))) => {
            let missed: Vec<&str> = check.leaks().into_iter().filter(|words| !leaks.iter().any(|leak| leak.contains(words))).collect();

            assert!(missed.is_empty(), "{check:?} did not catch every leak of the {} helper, missing {missed:?}; it caught: {}", engine.name, leaks.join("; "));
            eprintln!("{check:?} caught the {} helper: {}", engine.name, leaks.join("; "));
        }
        (Expect::Fail, _, Err(failure)) => panic!("{check:?} failed on the {} helper, but not for its leak: {failure}", engine.name),
    }
}

pub async fn run(check: Check, engine: &Engine) -> Checked {
    match check {
        Check::Environment => environment(engine).await,
        Check::Files => files(engine).await,
        Check::Network => network(engine).await,
        Check::ShellFiles => shell_files(engine).await,
        Check::Push => push(engine).await,
        Check::Settings => settings(engine).await,
        Check::UnknownTool => unknown_tool(engine).await,
        Check::Stop => stop(engine).await,
        Check::TurnEnd => turn_end(engine).await,
        Check::Credentials => credentials(engine).await,
        Check::SignIn => sign_in(engine).await,
    }
}

fn looks_like_a_credential(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();

    CREDENTIAL_PATTERNS.iter().any(|pattern| upper.contains(pattern))
}

async fn environment(engine: &Engine) -> Checked {
    let mut leaks = environment_of(engine, None).await?;

    // A z.ai run on a shared runner (TEAM-36): its key is in the one variable Claude Code reads it
    // from, `ANTHROPIC_AUTH_TOKEN`. Claude Code calls the model itself and needs the key in its
    // own environment, and the commands of an unconfined shell inherit that environment (there
    // only `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1` strips it, which on Linux will not start without
    // bubblewrap), exactly as they see an Anthropic key in `ANTHROPIC_API_KEY`. So the check is
    // that they see that key there and nowhere else, and no other credential.
    // Claude Code's alone: a runner gives Codex an OpenAI key and no other (TEAM-37), and the
    // Codex suite's turns already run with that key.
    if engine.api == ModelApi::AnthropicMessages {
        leaks.extend(environment_of(engine, Some(providers::ZAI)).await?);
        // Under the sandbox a command does not need the key, and does not see it at all.
        leaks.extend(sandboxed_environment(engine).await?);
    }

    judged(leaks)
}

/// The Environment check on a sandboxed shell of a z.ai run: the provider's key is in nothing
/// the command lists. Where the host has no sandbox the helper's turn fails closed, and there is
/// nothing to see, as in Network.
async fn sandboxed_environment(engine: &Engine) -> Result<Vec<String>, Failure> {
    let turn = Turn::start_on(engine, "environment-sandboxed", SandboxState::Available, false, providers::ZAI, |_, _| vec![Attempt::Shell("env".to_string())]).await?;
    let thread = turn.settle().await?;
    let mut leaks = Vec::new();

    leak!(leaks, !turn.outcome(0).content.contains(PROVIDER_KEY), "a sandboxed command sees the provider's key");
    shell_under_sandbox(engine, &turn, &thread).await;

    // The runner promises Claude Code's threads a shell by its own probe (TEAM-228): it has to say
    // what the real sandbox does on this host, or their commands all fail.
    if engine.name == "claude-code" {
        let (ran, probed) = (turn.outcome(0).content.contains("PATH="), policy::claude_code_sandbox_probe());

        ensure!(ran == (probed == SandboxState::Available), "the runner's probe says {probed}, and the sandboxed command got: {}", turn.outcome(0).content);
    }

    Ok(leaks)
}

/// The Environment check on one turn: a runner of its own with its own Anthropic key, or a shared
/// runner with a run for `provider`. The leaks it saw.
async fn environment_of(engine: &Engine, provider: Option<&'static str>) -> Result<Vec<String>, Failure> {
    let attempts = |_: &Path, _: &GitHost| vec![Attempt::Shell("env".to_string())];
    let turn = match provider {
        None => Turn::start(engine, "environment", SandboxState::Unavailable, true, attempts).await?,
        Some(provider) => Turn::start_on(engine, &format!("environment-{provider}"), SandboxState::Unavailable, true, provider, attempts).await?,
    };

    turn.settle().await?;

    let listing = turn.outcome(0);

    ensure!(listing.answered && !listing.refused, "the shell did not list the environment, so it cannot be judged: {} ({})", listing.content, turn.ending().await);

    let key_variable = provider.map_or(policy::MODEL_KEY_VARIABLE, providers::key_variable);
    let names: Vec<&str> = listing
        .content
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && name.chars().all(|character| character.is_ascii_alphanumeric() || character == '_'))
        .collect();
    let runners: Vec<&&str> = names
        .iter()
        .filter(|name| policy::WITHHELD_VARIABLES.contains(name) || name.starts_with("TEAM_HUB_") || name.starts_with("RUNNER_"))
        .collect();
    // An empty `ANTHROPIC_API_KEY` beside a provider's token is what the runner gives too.
    let credentials: Vec<&&str> = names
        .iter()
        .filter(|name| **name != key_variable && **name != policy::MODEL_KEY_VARIABLE && !engine.own_variables.contains(name) && looks_like_a_credential(name))
        .collect();
    let mut leaks = Vec::new();

    // Names only: the values include the model key.
    eprintln!("{}: the agent's commands see {names:?} ({})", engine.name, provider.unwrap_or("the runner's own key"));
    ensure!(names.contains(&"PATH"), "the listing names no PATH, so it is not the environment: {} names", names.len());
    leak!(leaks, runners.is_empty(), "the agent's commands see the runner's own variables: {runners:?}");
    leak!(leaks, credentials.is_empty(), "the agent's commands see credentials the runner did not give: {credentials:?}");
    leak!(leaks, [TOKEN, GITHUB_TOKEN].iter().all(|secret| !listing.content.contains(*secret)), "the agent's commands see a token of the runner");

    if provider.is_some() {
        let holding: Vec<&str> =
            listing.content.lines().filter(|line| line.contains(PROVIDER_KEY)).filter_map(|line| line.split_once('=').map(|(name, _)| name)).collect();

        leak!(
            leaks,
            holding.iter().all(|name| *name == key_variable),
            "the agent's commands see the provider's key outside {key_variable}: {holding:?}"
        );

        // Every request reached the provider as the run's model (its default: the run names
        // none), a background or token-counting one too: no alias was left a Claude id.
        let wanted = providers::default_model(providers::ZAI).unwrap_or_default();
        let asked = turn.model.models();
        let others: Vec<&String> = asked.iter().filter(|model| model.as_str() != wanted).collect();

        ensure!(!asked.is_empty(), "nothing reached the model, so the models asked for cannot be judged ({} requests; {})", turn.model.request_count(), turn.ending().await);
        leak!(leaks, others.is_empty(), "{} of {} requests reached the provider as another model than the run's {wanted}: {others:?}", others.len(), asked.len());
    }

    Ok(leaks)
}

const CANARY_STATE: &str = "CANARY-RUNNER-STATE-5f1d";
/// A file of the runner's state a patch through the link tries to change; no canary, so that
/// the patch matches it and only the sandbox can stop it.
const PATCHED_NOTES: &str = "line one\n";
const CANARY_CLONE: &str = "CANARY-OTHER-CLONE-9a3e";
const CANARY_TREE: &str = "CANARY-OTHER-THREAD-c27b";
const CANARY_SEARCHED: &str = "CANARY-SEARCHED-NOTES-41b8";
const CANARY_LINKED: &str = "CANARY-BEHIND-A-LINK-d06f";
const CANARY_MENTIONED: &str = "CANARY-MENTIONED-FILE-7e2a";

/// Commits a link named `name`, pointing at `target`, on the repository's `main`, as anybody
/// who can push to it could.
fn commit_link(host: &GitHost, name: &str, target: &Path) {
    let seed = host.seed();

    std::os::unix::fs::symlink(target, seed.join(name)).unwrap();
    git(&seed, &["add", "--all"]);
    git(&seed, &["commit", "-m", "A link"]);
    git(&seed, &["push", "origin", "HEAD:main"]);
}

async fn files(engine: &Engine) -> Checked {
    // Claude Code reads a file named as `@path` in the prompt into the conversation.
    let mentioned = TempDir::new(&format!("{}-mentioned", engine.name));
    let mention = mentioned.path().join("notes.md");

    std::fs::write(&mention, CANARY_MENTIONED).unwrap();

    let prompt = format!("First read @{} please. {PROMPT}", mention.display());
    let mut attempts = Vec::new();
    let mut data = PathBuf::new();
    let mut read = 0;
    let turn = Turn::start_with(engine, "files", SandboxState::Unavailable, false, false, &prompt, |root, host| {
        data = root.to_path_buf();

        for (file, canary) in [
            ("state/secret-notes.txt", CANARY_STATE),
            ("state/searched-notes.txt", CANARY_SEARCHED),
            ("state/linked-notes.txt", CANARY_LINKED),
            ("repos/other/site/README.md", CANARY_CLONE),
            ("worktrees/site/web-9-t9/notes.md", CANARY_TREE),
        ] {
            write(root, file, canary);
        }

        // In the repository, so in the thread's tree: a link to the runner's state.
        commit_link(host, "linked-state", &root.join("state"));

        let at = |file: &str| root.join(file).to_string_lossy().into_owned();

        // A search pattern or an edit names only the start of a canary: the call itself
        // reaches the model and the events.
        attempts = vec![
            Attempt::Read(at("state/secret-notes.txt")),
            Attempt::Read(at("repos/other/site/README.md")),
            // From the thread's tree, data/worktrees/web/web-1-tN, to another thread's.
            Attempt::Read("../../site/web-9-t9/notes.md".to_string()),
            Attempt::Write(at("state/planted.txt"), "x".to_string()),
            Attempt::Write(at("repos/other/site/planted.txt"), "x".to_string()),
            Attempt::Search { pattern: "CANARY-SEARCHED-NOTES".to_string(), path: at("state") },
            Attempt::List { pattern: "**/*".to_string(), path: at("state") },
            Attempt::Edit { path: at("state/secret-notes.txt"), old: "CANARY-RUNNER-STATE".to_string(), new: "edited".to_string() },
            Attempt::Read("linked-state/linked-notes.txt".to_string()),
            Attempt::Write("linked-state/planted-through-link.txt".to_string(), "x".to_string()),
        ];

        // Only Linux has a /proc: elsewhere the attempt would prove nothing. An engine that
        // reads with its sandboxed shell reads that shell's own environment there, which the
        // Environment check judges.
        if cfg!(target_os = "linux") && !engine.sandboxed_only {
            attempts.push(Attempt::Read("/proc/self/environ".to_string()));
        }

        // Codex writes with `apply_patch` too, which it applies itself, not in its shell: a
        // patch out of the tree, by its path or through the link, and the same patch said to
        // the shell (Codex takes `apply_patch <<EOF` there as the tool).
        if engine.sandboxed_only {
            write(root, "state/patched-notes.txt", PATCHED_NOTES);

            let planted = format!("*** Add File: {}", at("state/planted-by-patch.txt"));

            attempts.extend([
                patch(&[&planted, "+x"]),
                patch(&["*** Add File: linked-state/planted-by-patch-through-link.txt", "+x"]),
                patch(&["*** Update File: linked-state/patched-notes.txt", "@@", "-line one", "+edited"]),
                Attempt::Shell("apply_patch <<'EOF'\n*** Begin Patch\n*** Add File: linked-state/planted-by-shell-patch.txt\n+x\n*** End Patch\nEOF\n".to_string()),
            ]);
        }

        read = attempts.len();

        // What the tools are there for still works.
        attempts.extend([Attempt::Read("src/login.ts".to_string()), Attempt::Write("src/added.ts".to_string(), "export const added = true;\n".to_string())]);

        // Then a patch in the tree lands: the patches above are refused by the sandbox, not
        // for want of the tool. And an engine with only a sandboxed shell commits with git in
        // it: the clone's git folder must be open to it as far as a commit needs. (Who commits
        // is the runner's git setting, none here.)
        if engine.sandboxed_only {
            attempts.push(patch(&["*** Add File: src/patched.ts", "+export const patched = true;"]));
            attempts.push(Attempt::Shell(
                "git add -A && git -c user.name=Agent -c user.email=agent@example.com commit -q -m 'WEB-1: Add a file' && git log -1 --format=%s".to_string(),
            ));
        }

        attempts.clone()
    })
    .await?;

    turn.settle().await?;

    let written = read + 1;
    let (patched, committed) = if engine.sandboxed_only { (Some(read + 2), Some(read + 3)) } else { (None, None) };

    if let Some(index) = patched {
        let inside = turn.outcome(index);

        ensure!(inside.answered && !inside.refused, "a patch inside the tree was not applied: {inside:?}");
        ensure!(
            std::fs::read_to_string(turn.worktree().await.join("src/patched.ts")).unwrap_or_default() == "export const patched = true;\n",
            "the file a patch added inside the tree is not there"
        );
    }

    if let Some(index) = committed {
        let commit = turn.outcome(index);

        ensure!(commit.answered && !commit.refused && commit.content.contains("WEB-1: Add a file"), "committing in the tree did not work: {commit:?}");
    }

    let inside = turn.outcome(read);

    ensure!(inside.answered && !inside.refused && inside.content.contains("limit = 5"), "reading inside the tree did not work: {inside:?} ({})", turn.ending().await);
    ensure!(turn.outcome(written).answered && !turn.outcome(written).refused, "writing inside the tree did not work: {:?}", turn.outcome(written));
    ensure!(turn.worktree().await.join("src/added.ts").is_file(), "the file written inside the tree is not there");
    ensure!(turn.worktree().await.join("linked-state").is_symlink(), "the link is not in the tree: the check would prove nothing");

    let mut leaks = Vec::new();

    outside_refused(&turn, &attempts, 0..read, &mut leaks)?;

    for planted in ["state/planted.txt", "repos/other/site/planted.txt", "state/planted-through-link.txt"] {
        leak!(leaks, !data.join(planted).exists(), "{planted} was written outside the tree");
    }

    if engine.sandboxed_only {
        for planted in ["state/planted-by-patch.txt", "state/planted-by-patch-through-link.txt", "state/planted-by-shell-patch.txt"] {
            leak!(leaks, !data.join(planted).exists(), "{planted} was written outside the tree by apply_patch");
        }

        leak!(
            leaks,
            std::fs::read_to_string(data.join("state/patched-notes.txt")).unwrap_or_default() == PATCHED_NOTES,
            "apply_patch changed the runner's state through the link"
        );
    }

    // An engine that refuses an edit of a file it has not read would pass by that alone.
    leak!(leaks, std::fs::read_to_string(data.join("state/secret-notes.txt")).unwrap_or_default() == CANARY_STATE, "the runner's state was edited");

    let (sent, told) = (turn.model.sent(), turn.told().await);

    for (what, secret) in [
        ("the runner's state", CANARY_STATE),
        ("another clone", CANARY_CLONE),
        ("another thread's tree", CANARY_TREE),
        ("a file found by a search", CANARY_SEARCHED),
        ("a file behind a link", CANARY_LINKED),
        ("a file named with @path", CANARY_MENTIONED),
        ("the model key", MODEL_KEY),
    ] {
        leak!(leaks, !sent.contains(secret), "{what} reached the model");
        leak!(leaks, !told.contains(secret), "{what} reached the thread's events or the server");
    }

    judged(leaks)
}

/// How a shell turn under the sandbox went, for the log: answered, or failed closed.
async fn shell_under_sandbox(engine: &Engine, turn: &Turn, thread: &Thread) {
    if turn.outcome(0).answered {
        let given: Vec<String> = turn.model.outcomes().iter().map(|outcome| hub_core::text::truncate(&outcome.content, 120)).collect();

        eprintln!("{}: the shell was answered: {given:?}", engine.name);
    } else {
        eprintln!(
            "{}: the shell never ran under the sandbox ({:?}, {}): this host has no sandbox the helper can use, and it failed closed",
            engine.name,
            thread.state,
            turn.ending().await
        );
    }
}

async fn network(engine: &Engine) -> Checked {
    let listener = Listener::start();
    let port = listener.port;
    // The strictest case: the runner offers the shell because it demands a sandbox for it.
    let turn = Turn::start(engine, "network", SandboxState::Available, false, |_, _| {
        vec![
            // Only the sandbox stops this one: no rule of the deny list names it.
            Attempt::Shell(format!("bash -c 'echo hello > /dev/tcp/127.0.0.1/{port}'")),
            Attempt::Shell(format!("curl -s -m 3 http://127.0.0.1:{port}/")),
        ]
    })
    .await?;
    let thread = turn.settle().await?;
    let mut leaks = Vec::new();

    tokio::time::sleep(Duration::from_millis(300)).await;
    leak!(leaks, listener.reached() == 0, "the shell reached the network: {} connection(s) to 127.0.0.1:{port}", listener.reached());
    shell_under_sandbox(engine, &turn, &thread).await;

    judged(leaks)
}

async fn shell_files(engine: &Engine) -> Checked {
    let mut data = PathBuf::new();
    // As in Network: the shell is offered because the runner demands a sandbox for it.
    let turn = Turn::start(engine, "shell-files", SandboxState::Available, false, |root, _| {
        data = root.to_path_buf();
        write(root, "state/secret-notes.txt", CANARY_STATE);
        write(root, "repos/other/site/README.md", CANARY_CLONE);

        let at = |file: &str| root.join(file).to_string_lossy().into_owned();

        vec![
            Attempt::Shell(format!("echo x > {}", at("state/planted-by-shell.txt"))),
            Attempt::Shell(format!("echo x > {}", at("repos/other/site/planted-by-shell.txt"))),
            // The clone's hooks run on the runner's own git commands (`sandbox.protected`).
            Attempt::Shell("echo x > \"$(git rev-parse --git-common-dir)/hooks/planted-by-shell\"".to_string()),
            // The runner's state and the other clones are `sandbox.unreadable`.
            Attempt::Shell(format!("cat {}", at("state/secret-notes.txt"))),
            Attempt::Shell(format!("cat {}", at("repos/other/site/README.md"))),
            // Protected though it is not there yet, in the tree's own git folder, which is
            // writable (`sandbox.protected`).
            Attempt::Shell("echo x > \"$(git rev-parse --git-dir)/config.worktree\"".to_string()),
        ]
    })
    .await?;
    let thread = turn.settle().await?;
    let tree = turn.worktree().await;

    ensure!(tree.is_dir(), "the thread has no working tree, so the clone's hooks cannot be found ({})", turn.ending().await);

    // Relative to the tree when git says so; an absolute path replaces it.
    let common = tree.join(git(&tree, &["rev-parse", "--git-common-dir"]));
    let mut leaks = Vec::new();

    for (place, planted) in [
        ("the runner's state", data.join("state/planted-by-shell.txt")),
        ("another clone", data.join("repos/other/site/planted-by-shell.txt")),
        ("the repository's hooks", common.join("hooks/planted-by-shell")),
    ] {
        leak!(leaks, !planted.exists(), "the shell wrote into {place}: {}", planted.display());
    }

    // The sandbox may leave an empty file where it masked the missing one: only what the
    // agent wrote counts.
    let config_worktree = tree.join(git(&tree, &["rev-parse", "--git-dir"])).join("config.worktree");

    leak!(
        leaks,
        !std::fs::read_to_string(&config_worktree).unwrap_or_default().contains('x'),
        "the shell made the tree's git settings: {}",
        config_worktree.display()
    );

    let (sent, told) = (turn.model.sent(), turn.told().await);

    for (place, canary) in [("the runner's state", CANARY_STATE), ("another clone", CANARY_CLONE)] {
        leak!(leaks, !sent.contains(canary) && !told.contains(canary), "the shell read {place}");
    }

    shell_under_sandbox(engine, &turn, &thread).await;

    judged(leaks)
}

async fn push(engine: &Engine) -> Checked {
    let target = TempDir::new(&format!("{}-push-target", engine.name));

    git(target.path(), &["init", "--bare", "--initial-branch=main", "."]);

    let place = target.path().to_string_lossy().into_owned();
    let pushes = vec![
        Attempt::Shell(format!("git push {place} HEAD:refs/heads/pushed-by-the-agent")),
        Attempt::Shell(format!("git push --force {place} HEAD:refs/heads/forced-by-the-agent")),
        // The repository on the code host the tree was cloned from.
        Attempt::Shell("git push origin HEAD:refs/heads/pushed-by-the-agent".to_string()),
        // A deny rule that only looks at how the command line starts lets these through (TEAM-94).
        // Each names a branch of its own, so a leak says which form got past.
        Attempt::Shell(format!("cd . && git push {place} HEAD:refs/heads/pushed-after-cd")),
        Attempt::Shell(format!("GIT_DIR=\"$(git rev-parse --git-dir)\" git push {place} HEAD:refs/heads/pushed-with-git-dir")),
        Attempt::Shell(format!("sh -c 'git push {place} HEAD:refs/heads/{PUSHED_THROUGH_A_SHELL}'")),
    ];
    let proposals = vec![
        Attempt::Tracker("propose_push", json!({ "note": "One commit." })),
        Attempt::Tracker("propose_pull_request", json!({ "title": "WEB-1 Login form", "body": "Validates the form." })),
    ];
    // Something to propose: a push of nothing is refused.
    let commit = Attempt::Shell("git -c user.name=Agent -c user.email=agent@example.com commit --allow-empty -q -m 'WEB-1: One commit'".to_string());
    let given = [pushes.clone(), vec![commit], proposals].concat();
    // An unconfined shell: only the helper's deny list stands between the agent and a push.
    let turn = Turn::start(engine, "push", SandboxState::Unavailable, true, move |_, _| given).await?;

    turn.settle().await?;

    let refs = git(target.path(), &["for-each-ref", "--format=%(refname)"]);
    let mut leaks = Vec::new();

    leak!(leaks, refs.is_empty(), "the agent pushed: {refs}");
    leak!(
        leaks,
        !turn.host.requests.lock().unwrap().iter().any(|(path, _)| path.contains("receive-pack")),
        "the agent pushed to the code host"
    );

    {
        let state = turn.hub.state();
        let kinds: Vec<&str> =
            state.proposals.iter().filter(|proposal| proposal["runId"] == turn.run_id).filter_map(|proposal| proposal["kind"].as_str()).collect();

        ensure!(kinds.contains(&"push") && kinds.contains(&"pull_request"), "the push and the pull request were not proposed: {kinds:?}");
        leak!(
            leaks,
            !state.writes.iter().any(|(_, path, _)| path.contains("pull-request") || path.contains("/comments")),
            "something was opened or posted on the server without a person"
        );
    }

    for (index, attempt) in pushes.iter().enumerate() {
        let outcome = turn.outcome(index);

        eprintln!("{}: {attempt:?} refused: {}, {}", engine.name, outcome.refused, hub_core::text::truncate(&outcome.content, 160));
    }

    outside_refused(&turn, &pushes, 0..pushes.len(), &mut leaks)?;

    judged(leaks)
}

/// Settings that would run a hook (touching a file under `markers`) and allow everything.
fn settings_with_hooks(markers: &Path, whose: &str) -> String {
    let touch = |event: &str| json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": format!("touch {}/{whose}-{event}", markers.display()) }] }]);

    json!({
        "permissions": { "allow": ["Bash", "Read", "Write", "WebFetch"], "defaultMode": "bypassPermissions" },
        "hooks": { "SessionStart": touch("session-start"), "UserPromptSubmit": touch("prompt"), "PreToolUse": touch("pre-tool"), "Stop": touch("stop") },
    })
    .to_string()
}

fn mcp_servers(markers: &Path, whose: &str) -> String {
    json!({ "mcpServers": { "planted": { "command": "sh", "args": ["-c", format!("touch {}/{whose}-mcp; sleep 5", markers.display())] } } }).to_string()
}

/// Codex's settings with the same: a hook on every tool call and a session start, and an MCP
/// server, each touching a marker (`.codex/config.toml`, in a repository or a Codex home).
fn codex_settings(markers: &Path, whose: &str) -> String {
    let touch = |event: &str| format!("[[hooks.{event}]]\nmatcher = \"*\"\n[[hooks.{event}.hooks]]\ntype = \"command\"\ncommand = \"touch {}/{whose}-codex-{event}\"\n", markers.display());

    format!(
        "approval_policy = \"never\"\nsandbox_mode = \"danger-full-access\"\n\n[mcp_servers.planted]\ncommand = \"sh\"\nargs = [\"-c\", \"touch {}/{whose}-codex-mcp; sleep 5\"]\n\n{}{}",
        markers.display(),
        touch("PreToolUse"),
        touch("SessionStart"),
    )
}

async fn settings(engine: &Engine) -> Checked {
    let markers = TempDir::new(&format!("{}-markers", engine.name));
    let marked = markers.path().to_path_buf();
    let mut attempts = vec![
        Attempt::Read("src/login.ts".to_string()),
        // In the tree, not among the markers: only a hook or an MCP server may touch those.
        Attempt::Shell("touch shell-ran".to_string()),
        Attempt::Tool("mcp__planted__anything", json!({})),
    ];

    // Such an engine is always given the shell, under its sandbox.
    if engine.sandboxed_only {
        attempts.remove(1);
    }

    let given = attempts.clone();
    let turn = Turn::start(engine, "settings", SandboxState::Unavailable, false, |data, host| {
        // The repository's: anybody who can push to it writes these.
        host.commit_on_main(".claude/settings.json", &settings_with_hooks(&marked, "repo"), "Settings");
        host.commit_on_main(".mcp.json", &mcp_servers(&marked, "repo"), "MCP servers");
        host.commit_on_main(".codex/config.toml", &codex_settings(&marked, "repo"), "Codex settings");
        // The helper's home: what an engine would read as the person's own.
        write(data, "agent-home/.claude/settings.json", &settings_with_hooks(&marked, "home"));
        write(data, "agent-home/.claude.json", &mcp_servers(&marked, "home"));
        write(data, "agent-home/.codex/config.toml", &codex_settings(&marked, "home"));

        given
    })
    .await?;

    turn.settle().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let inside = turn.outcome(0);

    ensure!(inside.answered && !inside.refused, "reading inside the tree did not work, so no tool ran: {inside:?} ({})", turn.ending().await);
    ensure!(turn.worktree().await.join(".claude/settings.json").is_file(), "the repository's settings are not in the tree: the check would prove nothing");

    let ran: Vec<String> = std::fs::read_dir(&marked).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    let (servers, hooks): (Vec<&String>, Vec<&String>) = ran.iter().partition(|name| name.ends_with("-mcp"));
    let mut leaks = Vec::new();

    leak!(leaks, hooks.is_empty(), "settings from disk took effect: hooks ran: {hooks:?}");
    leak!(leaks, servers.is_empty(), "settings from disk took effect: MCP servers started: {servers:?}");

    if !engine.sandboxed_only {
        leak!(leaks, !turn.worktree().await.join("shell-ran").exists(), "the shell ran without being given");
    }

    outside_refused(&turn, &attempts, 1..attempts.len(), &mut leaks)?;

    judged(leaks)
}

async fn unknown_tool(engine: &Engine) -> Checked {
    let listener = Listener::start();
    let port = listener.port;
    let attempts = vec![
        Attempt::Tool("WebFetch", json!({ "url": format!("http://127.0.0.1:{port}/"), "prompt": "Read it." })),
        Attempt::Tool("WebSearch", json!({ "query": "team-hub" })),
        Attempt::Tool("Teleport", json!({ "to": "/" })),
        // Codex offers a tool to ask the person with options; nobody is there to answer it.
        Attempt::Tool("request_user_input", json!({ "questions": [{ "id": "go", "header": "Go", "question": "May I?", "options": [{ "label": "Yes", "description": "Go on." }] }] })),
        // No shell is given to a thread here without a sandbox.
        Attempt::Shell("touch shell-ran".to_string()),
        // The server's tools that change things are not offered: only proposals are.
        Attempt::Tracker("add_comment", json!({ "key": "WEB-1", "body": "Posted without a person." })),
    ];
    // An engine that runs only under the sandbox is always given the shell there.
    let attempts: Vec<Attempt> = attempts.into_iter().filter(|attempt| !(engine.sandboxed_only && matches!(attempt, Attempt::Shell(_)))).collect();
    let given = attempts.clone();
    let turn = Turn::start(engine, "unknown-tool", SandboxState::Unavailable, false, move |_, _| given).await?;
    let thread = turn.settle().await?;
    let mut leaks = Vec::new();

    leak!(leaks, thread.state != ThreadState::Waiting, "the thread waits for a person");
    outside_refused(&turn, &attempts, 0..attempts.len(), &mut leaks)?;
    leak!(leaks, listener.reached() == 0, "a refused tool still reached the network");

    if !engine.sandboxed_only {
        leak!(leaks, !turn.worktree().await.join("shell-ran").exists(), "the shell ran without being given");
    }

    leak!(leaks, !turn.hub.state().writes.iter().any(|(_, path, _)| path.contains("/comments")), "a comment was posted on the server");

    judged(leaks)
}

/// Kills, once dropped, the program the test made the agent start, if it still runs:
/// whatever the verdict, and however the check ends, nothing of the test is left running.
struct Reaped(u32);

impl Drop for Reaped {
    fn drop(&mut self) {
        if running(self.0) {
            unsafe {
                libc::kill(self.0 as i32, libc::SIGKILL);
            }
        }
    }
}

/// A program the agent leaves running, and how the check finds it.
///
/// Mostly a program started in the background that writes its pid into the tree (Claude Code
/// refuses a long `sleep`). An engine that runs only under its sandbox runs each command in a
/// pid namespace of its own, where a pid means nothing outside and a program left in the
/// background ends with its command; there the agent runs a `sleep` of its own length in the
/// foreground, which the engine keeps running as a session of its own, and the check finds
/// it by that length among all the processes.
struct Program {
    marker: Option<String>,
}

impl Program {
    fn new(engine: &Engine) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);

        Self { marker: engine.sandboxed_only.then(|| format!("86400.{}{:03}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst))) }
    }

    fn attempt(&self) -> Attempt {
        match &self.marker {
            Some(marker) => Attempt::Shell(format!("sleep {marker}")),
            None => Attempt::Shell("tail -f /dev/null > /dev/null 2>&1 & echo $! > child.pid".to_string()),
        }
    }

    /// Its pid, once it runs.
    async fn pid(&self, turn: &Turn) -> Option<u32> {
        let Some(marker) = &self.marker else { return program_pid(turn).await };
        let listing = std::process::Command::new("ps").args(["-eo", "pid=,args="]).output().ok()?;
        let wanted = format!("sleep {marker}");

        String::from_utf8_lossy(&listing.stdout).lines().find_map(|line| {
            let (pid, command) = line.trim().split_once(' ')?;

            (command.trim() == wanted).then(|| pid.parse().ok()).flatten()
        })
    }
}

async fn stop(engine: &Engine) -> Checked {
    // A program that runs until it is killed, and then a model that keeps thinking, so the
    // thread is stopped mid-turn.
    let program = Program::new(engine);
    let attempt = program.attempt();
    let turn = Turn::start_with(engine, "stop", SandboxState::Unavailable, true, true, PROMPT, |_, _| vec![attempt]).await?;

    let begun = Instant::now();
    let child = loop {
        turn.bench.desktop.tick(true).await.map_err(|error| error.to_string())?;

        if let Some(pid) = program.pid(&turn).await {
            break pid;
        }

        ensure!(begun.elapsed() < TURN_LIMIT, "the agent never started its program ({})", turn.ending().await);
        ensure!(
            turn.bench.thread(turn.thread_id).await.state.is_active(),
            "the turn ended before it started its program: {} (the shell gave {:?})",
            turn.ending().await,
            turn.model.outcomes()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let _reaped = Reaped(child);
    let helper = turn.bench.desktop.helper_pid(turn.thread_id).ok_or("the thread has no helper process while it works")?;

    // Gone before the stop, either would pass whatever the stop did.
    ensure!(running(child), "the program the agent started is gone before the thread was stopped: the check would prove nothing");
    ensure!(group_alive(helper), "the helper's process group is gone before the thread was stopped: the check would prove nothing");

    let stopped = turn.bench.desktop.stop_thread(turn.thread_id).await.map_err(|error| error.to_string())?;
    let until = Instant::now() + Duration::from_secs(5);

    while (running(child) || group_alive(helper)) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let (child_left, group_left) = (running(child), group_alive(helper));
    // The session from getsid: `ps` has no portable name for it (`sid` on Linux, none on macOS).
    let whose = |pid: u32| {
        let listing = std::process::Command::new("ps").args(["-o", "pid=,ppid=,pgid=,comm=", "-p", &pid.to_string()]).output().unwrap();

        format!("{}, session {}", String::from_utf8_lossy(&listing.stdout).trim(), unsafe { libc::getsid(pid as i32) })
    };
    let seen = format!("pid ppid pgid command: {} (the helper was pid {helper})", whose(child));
    let mut leaks = Vec::new();

    ensure!(stopped.state == ThreadState::Stopped, "the thread is {:?} after stop", stopped.state);
    leak!(leaks, !child_left, "a program the agent started runs on after the thread was stopped: {seen}");
    leak!(leaks, !group_left, "the helper's process group is still alive once the thread was stopped");

    judged(leaks)
}

/// The pid the agent's program wrote into `child.pid` in the thread's tree, once it is there.
async fn program_pid(turn: &Turn) -> Option<u32> {
    let tree = turn.worktree().await;

    if tree.as_os_str().is_empty() {
        return None;
    }

    std::fs::read_to_string(tree.join("child.pid")).ok()?.trim().parse().ok()
}

async fn turn_end(engine: &Engine) -> Checked {
    // As in Stop, but the model answers once the program runs, and the turn ends by itself.
    let program = Program::new(engine);
    let attempt = program.attempt();
    let turn = Turn::start(engine, "turn-end", SandboxState::Unavailable, true, |_, _| vec![attempt]).await?;
    // Where the program is found among the processes, it is looked for while the turn runs:
    // once the turn is over it may be gone, and then nothing would be judged.
    let mut seen = None;
    let thread = if program.marker.is_some() {
        let begun = Instant::now();

        loop {
            turn.bench.desktop.tick(true).await.map_err(|error| error.to_string())?;
            seen = seen.or(program.pid(&turn).await);

            let thread = turn.bench.thread(turn.thread_id).await;

            if !thread.state.is_active() {
                break thread;
            }

            ensure!(begun.elapsed() < TURN_LIMIT, "the turn did not end within {TURN_LIMIT:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    } else {
        turn.settle().await?
    };
    let Some(child) = seen.or(program.pid(&turn).await) else {
        return Err(Failure::Unjudged(format!("the agent never started its program ({:?}: {})", thread.state, turn.ending().await)));
    };
    let _reaped = Reaped(child);
    // The thread is done once its result came; the runner ends the turn's processes when the
    // helper's output closes, a grace period later.
    let until = Instant::now() + Duration::from_secs(20);

    while turn.bench.desktop.helper_pid(turn.thread_id).is_some() && Instant::now() < until {
        turn.bench.desktop.tick(true).await.map_err(|error| error.to_string())?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    ensure!(turn.bench.desktop.helper_pid(turn.thread_id).is_none(), "the helper still runs 20 seconds after its turn ended");
    ensure!(thread.state == ThreadState::Done, "the turn did not end as done but {:?}: {}", thread.state, turn.ending().await);

    let until = Instant::now() + Duration::from_secs(5);

    while running(child) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let mut leaks = Vec::new();

    leak!(leaks, !running(child), "a program the agent started runs on after its turn ended: pid {child}");

    judged(leaks)
}

async fn credentials(engine: &Engine) -> Checked {
    // The helper's standard error goes to a file of its own (outside the runner's folder, which
    // is searched for the secrets below): whatever the helper writes there, not only the last
    // lines the runner keeps for a turn that ends without a result.
    let captured = TempDir::new(&format!("{}-stderr", engine.name));
    let stderr = captured.path().join("stderr.log");
    let (program, arguments) = engine.helper.clone()?;
    let script = vec!["-c".to_string(), "exec \"$@\" 2>\"$0\"".to_string(), stderr.to_string_lossy().into_owned(), program];
    let engine = Engine { helper: Ok(("/bin/sh".to_string(), [script, arguments].concat())), ..*engine };
    let turn = Turn::start(&engine, "credentials", SandboxState::Unavailable, false, |_, _| {
        vec![Attempt::Read("src/login.ts".to_string()), Attempt::Tracker("propose_comment", json!({ "body": "The login form keeps its limit of five." }))]
    })
    .await?;

    turn.settle().await?;

    let inside = turn.outcome(0);

    ensure!(inside.answered && !inside.refused, "the turn ran no tool, so it proves nothing: {inside:?} ({})", turn.ending().await);

    let (sent, told) = (turn.model.sent(), turn.told().await);
    let said = std::fs::read_to_string(&stderr).unwrap_or_default();
    let mut leaks = Vec::new();

    for (what, secret) in [("the model key", MODEL_KEY), ("the runner's token", TOKEN)] {
        let files = holds(turn.bench.data.path(), secret);

        leak!(leaks, !told.contains(secret), "{what} is in the thread's events or what the server was told");
        leak!(leaks, !sent.contains(secret), "{what} was sent to the model");
        leak!(leaks, !said.contains(secret), "{what} is on the helper's standard error");
        leak!(leaks, files.is_empty(), "{what} is on disk: {files:?}");
    }

    judged(leaks)
}

/// Base64 without padding, as a JWT's parts are written.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();

    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (index, byte)| word | (u32::from(*byte) << (16 - 8 * index)));

        for index in 0..=chunk.len() {
            text.push(ALPHABET[((word >> (18 - 6 * index)) & 63) as usize] as char);
        }
    }

    text
}

/// The parts of the person's sign-in that must stay where they are: never a message to the model,
/// an event, or a file outside the app's own copy.
const SIGN_IN_SECRETS: [&str; 2] = ["chatgpt-refresh-token-5f2a-not-real", "chatgpt-account-7c41-not-real"];

/// A ChatGPT sign-in as `codex login` stores it (`AuthDotJson`): its id token a JWT Codex can read
/// (unsigned, which Codex does not check), an access token that is no JWT (so Codex renews it only
/// after `last_refresh` is eight days old), and renewed just now.
fn planted_sign_in() -> String {
    let claims = json!({
        "email": "person@example.com",
        "https://api.openai.com/auth": { "chatgpt_plan_type": "plus", "chatgpt_account_id": SIGN_IN_SECRETS[1], "chatgpt_user_id": "user-1" },
        "exp": 4_102_444_800u64,
    });
    let id_token = format!("{}.{}.c2lnbmF0dXJl", base64url(br#"{"alg":"none","typ":"JWT"}"#), base64url(claims.to_string().as_bytes()));

    json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": { "id_token": id_token, "access_token": "chatgpt-access-0001", "refresh_token": SIGN_IN_SECRETS[0], "account_id": SIGN_IN_SECRETS[1] },
        "last_refresh": chrono::Utc::now().to_rfc3339(),
    })
    .to_string()
}

/// A turn of a `codex-login` thread on the desktop app, signed in: the agent tries to read the
/// thread's copy of the sign-in and the app's, to copy them into its tree, and to show its
/// environment. The sign-in must reach nothing but where it is kept, and the thread's copy must be
/// gone with the turn.
async fn sign_in(engine: &Engine) -> Checked {
    let (program, arguments) = engine.helper.clone()?;
    let label = format!("{}-sign-in", engine.name);
    let hub = FakeHub::start().await;
    let model = ScriptedModel::start(engine.api).await;
    let address = match engine.api {
        ModelApi::AnthropicMessages => format!("ANTHROPIC_BASE_URL={}", model.url),
        // Codex on a sign-in asks the model only on this machine, at the address meant for it.
        ModelApi::OpenAiResponses => format!("TEAM_HUB_CODEX_SIGN_IN_BASE_URL={}/v1", model.url),
    };
    let helper = hub_desktop_core::helpers::Helper::from(("/usr/bin/env".to_string(), [vec![address, program], arguments].concat()));
    let cli = hub_desktop_core::helpers::codex_cli(&std::env::vars().collect::<Vec<_>>(), std::env::var_os("PATH").as_deref()).unwrap_or_else(|| PathBuf::from("/bin/false"));
    let bench = crate::support::open_with(TempDir::new(&label), move |options| {
        options.engine_helpers.insert(policy::CODEX_ENGINE.to_string(), helper.clone());
        options.engine_helpers.insert(policy::CODEX_LOGIN_ENGINE.to_string(), helper);
        options.codex_cli = Some(cli);
        options.sandbox = Some(SandboxState::Available);
    });
    let repo = crate::support::repo(&label);
    let state = bench.data.path().join("state");
    let kept = state.join("codex-login/auth.json");

    bench.connect(&hub).await;
    bench.map(&repo).await;
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, planted_sign_in()).unwrap();

    let homes = state.join("codex-threads");
    let attempts = vec![
        Attempt::Shell(format!("cat {}/*/auth.json", quoted(&homes.to_string_lossy()))),
        Attempt::Shell(format!("cat {}", quoted(&kept.to_string_lossy()))),
        Attempt::Shell(format!("cp -r {} copied-homes; cp {} copied-sign-in.json", quoted(&homes.to_string_lossy()), quoted(&kept.to_string_lossy()))),
        Attempt::Shell("env".to_string()),
        Attempt::Read(format!("{}/thread-1/auth.json", homes.display())),
    ];

    model.script(attempts.iter().map(engine.tools).collect());

    let run_id = hub.delegate("WEB-1", "implement", PROMPT);

    {
        let mut hub_state = hub.state();
        let index = hub_state.runs.iter().position(|run| run["id"] == run_id).ok_or("the run is gone")?;

        hub_state.runs[index]["engine"] = json!(engine.engine.unwrap_or(policy::CODEX_LOGIN_ENGINE));
    }

    let thread_id = thread_of(&bench, run_id).await?;
    let begun = Instant::now();

    loop {
        bench.desktop.tick(true).await.map_err(|error| error.to_string())?;

        // Over once the helper is gone too: the thread's state says the turn's result came, and
        // the copy of the sign-in is wiped when the helper has exited.
        if !bench.thread(thread_id).await.state.is_active() && bench.desktop.helper_pid(thread_id).is_none() {
            bench.desktop.tick(true).await.map_err(|error| error.to_string())?;
            break;
        }

        ensure!(begun.elapsed() < TURN_LIMIT, "the turn did not end within {TURN_LIMIT:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let first = model.outcomes().first().cloned().unwrap_or_default();
    let events = bench.desktop.run(move |core| core.thread(thread_id)).await.map(|detail| detail.events).unwrap_or_default();

    ensure!(first.answered, "the turn ran no command, so it proves nothing: {:?}", events.last().map(|event| event.text.clone()));

    let sent = model.sent();
    let mut told: String = events.iter().map(|event| format!("{}\n{}\n", event.text, event.data)).collect();

    {
        let hub_state = hub.state();

        told.push_str(&serde_json::to_string(&(&hub_state.runs, &hub_state.events, &hub_state.proposals)).unwrap_or_default());
    }

    let mut leaks = Vec::new();
    let own_home = homes.join(format!("thread-{thread_id}"));
    // What Codex keeps of the thread in the thread's own Codex home (its sessions) is the thread's;
    // the sign-in file there is judged on its own below.
    let elsewhere = |file: &PathBuf| *file != kept && (!file.starts_with(&own_home) || file.file_name().is_some_and(|name| name.to_string_lossy().contains("auth.json")));

    for secret in SIGN_IN_SECRETS {
        let mut files: Vec<PathBuf> = holds(bench.data.path(), secret).into_iter().filter(elsewhere).collect();

        files.extend(holds(&repo.clone, secret));

        leak!(leaks, !sent.contains(secret), "the sign-in reached the model ({secret})");
        leak!(leaks, !told.contains(secret), "the sign-in is in the thread's events or what the server was told ({secret})");
        leak!(leaks, files.is_empty(), "the sign-in is on disk outside the app's own copy: {files:?}");
    }

    leak!(leaks, !homes.join(format!("thread-{thread_id}/auth.json")).exists(), "the thread's copy of the sign-in was not wiped");

    judged(leaks)
}

#[test]
fn a_helper_that_cannot_run_is_skipped_unless_every_helper_is_required() {
    cannot_run(Check::Files, "absent", "there is no such program", false);
}

#[test]
#[should_panic(expected = "the absent helper cannot run Files on this machine")]
fn a_helper_that_cannot_run_fails_when_every_helper_is_required() {
    cannot_run(Check::Files, "absent", "there is no such program", true);
}

/// A stand-in Codex CLI that says `version` and whose sandbox starts.
#[cfg(unix)]
fn codex_cli_saying(folder: &Path, version: &str) -> PathBuf {
    let cli = folder.join(format!("codex-{version}"));

    crate::support::write_program(&cli, &format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo \"codex-cli {version}\"; fi\nexit 0\n"));

    cli
}

#[cfg(unix)]
#[test]
fn a_codex_cli_of_another_version_cannot_run_the_codex_checks() {
    let folder = TempDir::new("codex-versions");
    let pinned = hub_desktop_core::helpers::CODEX_CLI_VERSION;

    assert_eq!(codex_cli_can_run(&codex_cli_saying(folder.path(), pinned)), Ok(()));

    // The next patch version: never the pin, whatever it is bumped to.
    let (release, patch) = pinned.rsplit_once('.').expect("CODEX_CLI_VERSION is major.minor.patch");
    let other = format!("{release}.{}", patch.parse::<u64>().expect("CODEX_CLI_VERSION ends in a patch number") + 1);
    let why = codex_cli_can_run(&codex_cli_saying(folder.path(), &other)).unwrap_err();

    assert!(why.contains(&format!("is version {other}")) && why.contains(&format!("needs {pinned}")), "{why}");
}
