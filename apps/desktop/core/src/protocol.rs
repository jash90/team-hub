//! Lines of JSON exchanged with the helper process that runs one agent thread: the core
//! writes `ToSidecar` to its standard input and reads `FromSidecar` from its standard output,
//! one message per line. The real helper (`apps/desktop/sidecar`) and the fake agent used by
//! tests speak exactly this; the TypeScript side imports the generated types.
//!
//! One process serves one turn of one thread: `start`, then events, then a `result` (or an
//! `error`), then the process ends. A process that ends without either has crashed.
//!
//! The whole contract, field by field and with what each side guarantees, is written down in
//! `docs/sidecar-protocol.md`: a helper for another engine is written against that.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

pub const PROTOCOL_VERSION: u32 = 1;

/// The engine a thread runs on when its start names none: Claude Code, through the Claude
/// Agent SDK (`apps/desktop/sidecar`). A runner or a server that knows no engines sends no
/// `engine`, and that means this one.
pub const DEFAULT_ENGINE: &str = "claude-code";

/// A read-only tool of the team-hub server, offered to the agent under its own name. The
/// helper only relays the call; the core checks the name again and makes the call itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../apps/desktop/ui/src/bindings/")]
pub struct HubTool {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments object.
    pub input_schema: Value,
}

/// The operating system's sandbox for the thread's shell commands: no network, and writes
/// only inside the working directory plus `writable`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../apps/desktop/ui/src/bindings/")]
pub struct SandboxPolicy {
    /// Folders outside the working directory that shell commands may write to.
    pub writable: Vec<String>,
    /// Paths shell commands may never write to, even inside a writable folder.
    pub protected: Vec<String>,
    /// Folders the thread may not read at all.
    pub unreadable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../apps/desktop/ui/src/bindings/")]
pub struct StartThread {
    /// The engine this turn is for; absent means `DEFAULT_ENGINE`. The runner picked the
    /// helper by it; a helper that does not run this engine answers with an `error` event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub engine: Option<String>,
    pub thread: i64,
    pub prompt: String,
    /// The thread's working tree.
    pub cwd: String,
    pub model: String,
    /// The session to continue, when the thread ran before.
    pub resume: Option<String>,
    pub max_turns: u32,
    /// Added to the agent's instructions: how a thread works and what it may not do.
    pub rules: String,
    /// Tools the thread may use without asking; nobody is there to ask.
    pub allowed_tools: Vec<String>,
    /// Refused whatever else allows them.
    pub denied_tools: Vec<String>,
    /// None: this system has no sandbox, and the allowed tools then hold no shell unless the
    /// person chose otherwise in the settings.
    pub sandbox: Option<SandboxPolicy>,
    pub hub_tools: Vec<HubTool>,
    /// Offer the `commit_changes` tool: the thread writes files but has no shell to run git in,
    /// so the app commits for it.
    pub commit_tool: bool,
    /// Added to the environment of the thread's commands.
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export, export_to = "../../../apps/desktop/ui/src/bindings/")]
pub enum ToSidecar {
    Start(Box<StartThread>),
    /// Stop working now. The helper ends its process; a helper that does not is killed.
    Stop,
    /// The answer to a `request`.
    Reply {
        request: u64,
        ok: bool,
        result: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "../../../apps/desktop/ui/src/bindings/")]
pub enum AgentEvent {
    /// The session id to resume this conversation with.
    Session {
        session_id: String,
    },
    /// Something the agent said.
    Assistant {
        text: String,
    },
    /// A tool the agent called, with its input cut to a readable length.
    Tool {
        name: String,
        detail: String,
    },
    /// Something about the turn itself that a person should know while it goes on, such as a model
    /// provider that refuses and is asked again. Not the agent's words, and not the turn's end.
    Notice {
        text: String,
    },
    /// The turn is over.
    Result {
        ok: bool,
        summary: String,
        cost_usd: Option<f64>,
        turns: Option<u32>,
        input_tokens: Option<i64>,
        output_tokens: Option<i64>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export, export_to = "../../../apps/desktop/ui/src/bindings/")]
pub enum FromSidecar {
    Ready {
        protocol: u32,
    },
    Event {
        event: AgentEvent,
    },
    /// A tool call of the agent that the core answers with a `reply`: `read:<name>` for a
    /// tool of the server, or one of the `propose_*` tools, `ask_question` or `commit_changes`.
    Request {
        request: u64,
        tool: String,
        input: Value,
    },
}

/// Prefix of a request for one of the server's read-only tools.
pub const READ_PREFIX: &str = "read:";
pub const ASK_QUESTION: &str = "ask_question";
pub const PROPOSE_COMMENT: &str = "propose_comment";
pub const PROPOSE_STATUS: &str = "propose_status_change";
pub const PROPOSE_SUBTASKS: &str = "propose_subtasks";
pub const PROPOSE_PUSH: &str = "propose_push";
pub const PROPOSE_PULL_REQUEST: &str = "propose_pull_request";
pub const COMMIT_CHANGES: &str = "commit_changes";

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_are_one_flat_object_with_a_type() {
        let reply = ToSidecar::Reply { request: 3, ok: true, result: json!("recorded") };

        assert_eq!(serde_json::to_value(&reply).unwrap(), json!({ "type": "reply", "request": 3, "ok": true, "result": "recorded" }));
        assert_eq!(serde_json::to_value(&ToSidecar::Stop).unwrap(), json!({ "type": "stop" }));

        let event: FromSidecar =
            serde_json::from_value(json!({ "type": "event", "event": { "kind": "tool", "name": "Bash", "detail": "cargo test" } })).unwrap();

        assert_eq!(event, FromSidecar::Event { event: AgentEvent::Tool { name: "Bash".into(), detail: "cargo test".into() } });

        let notice: FromSidecar = serde_json::from_value(json!({ "type": "event", "event": { "kind": "notice", "text": "Asking again" } })).unwrap();

        assert_eq!(notice, FromSidecar::Event { event: AgentEvent::Notice { text: "Asking again".into() } });
    }

    #[test]
    fn a_result_line_with_a_count_that_is_not_a_whole_number_does_not_parse() {
        // docs/sidecar-protocol.md: the core skips such a line, so the turn ends without a result.
        let result = |turns: &str| format!(r#"{{"type":"event","event":{{"kind":"result","ok":true,"summary":"Done","cost_usd":0.5,"turns":{turns},"input_tokens":10,"output_tokens":2}}}}"#);

        assert!(serde_json::from_str::<FromSidecar>(&result("3")).is_ok());
        assert!(serde_json::from_str::<FromSidecar>(&result("null")).is_ok());
        assert!(serde_json::from_str::<FromSidecar>(&result("3.0")).is_err());
        assert!(serde_json::from_str::<FromSidecar>(&result("-1")).is_err());
    }

    #[test]
    fn a_start_message_carries_its_fields_beside_the_type() {
        let start = ToSidecar::Start(Box::new(StartThread {
            engine: None,
            thread: 1,
            prompt: "Do it".into(),
            cwd: "/w".into(),
            model: "sonnet".into(),
            resume: None,
            max_turns: 10,
            rules: String::new(),
            allowed_tools: vec!["Read".into()],
            denied_tools: vec![],
            sandbox: None,
            hub_tools: vec![],
            commit_tool: false,
            env: BTreeMap::new(),
        }));
        let value = serde_json::to_value(&start).unwrap();

        assert_eq!(value["type"], "start");
        assert_eq!(value["cwd"], "/w");
        assert_eq!(serde_json::from_value::<ToSidecar>(value).unwrap(), start);
    }

    #[test]
    fn a_start_without_an_engine_is_written_and_read_as_it_was_before_engines() {
        let mut start = StartThread {
            engine: None,
            thread: 1,
            prompt: "Do it".into(),
            cwd: "/w".into(),
            model: "sonnet".into(),
            resume: None,
            max_turns: 10,
            rules: String::new(),
            allowed_tools: vec![],
            denied_tools: vec![],
            sandbox: None,
            hub_tools: vec![],
            commit_tool: false,
            env: BTreeMap::new(),
        };
        let written = serde_json::to_value(ToSidecar::Start(Box::new(start.clone()))).unwrap();

        // An older helper reads exactly the message it always read.
        assert!(written.get("engine").is_none(), "{written}");

        // A start from an older runner, without the field, reads as the default engine.
        let read: ToSidecar = serde_json::from_value(written).unwrap();

        assert_eq!(read, ToSidecar::Start(Box::new(start.clone())));

        start.engine = Some("codex".into());

        let named = serde_json::to_value(ToSidecar::Start(Box::new(start))).unwrap();

        assert_eq!(named["engine"], "codex");
    }
}
