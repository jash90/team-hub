//! An MCP (Model Context Protocol) server, so coding agents can read and change issues from
//! inside a repository. It speaks the Streamable HTTP transport in its stateless form: every
//! POST carries one JSON-RPC message and is answered with one JSON body. No sessions, no
//! streams. The caller is whoever the API token belongs to, or the person who connected the app
//! calling through OAuth (TEAM-83, `docs/oauth.md`), and every tool acts as them.
//!
//! On top of that: agent runs (`docs/agent-runs.md`). People hand work on an issue to an
//! agent, runners carry it out (the server itself for work that needs no repository), and
//! whatever the agent wants to change comes back as proposals for a person to decide.

mod builtin;
pub mod catalog;
pub mod model;
mod names;
pub mod proposals;
pub mod providers;
mod routes;
pub mod rpc;
mod runner_tools;
pub mod run_defaults;
pub mod runs;
mod scheduled;
mod schema;
pub mod settings;
pub mod types;
pub mod worker;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::access::{not_archived, visible_projects};
use hub_app::db::{placeholders, query_all};
use hub_app::services::org_deletion;
use hub_app::services::retention::{self, Removed};
use hub_app::auth::OAuthOrMember;
use hub_app::{AfterDeletion, ApiResult, App, AuthUser, Module, ModuleMeta, RunRequester, Tx};
use hub_app::services::exports::{OrgTable, ORG_PROJECTS};
use hub_core::schedule::{ScheduledTask, TaskKind, TaskStarted};
use hub_core::{DemoLanguage, Id, IssueRow, User};
use rusqlite::types::Value as SqlValue;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;
use types::AgentProvider;

use crate::catalog::AgentToolInfo;
use crate::rpc::{Incoming, RpcError};

/// The revisions of the protocol this server speaks, newest first.
pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const SERVER_NAME: &str = "team-hub";
const INSTRUCTIONS: &str = "team-hub is this team's issue tracker. Issues have keys such as WEB-12; when work relates to an issue, read it with \
     get_issue first. Tools take names, not ids: call get_project to learn a project's statuses, issue types, sprints and people before creating \
     or changing issues. search_issues takes the TQL query language, e.g. `project = WEB AND assignee = currentUser() AND category != done`. \
     Everything you do is recorded under the name of the person whose token you carry.";

pub struct AgentsModule;

impl Module for AgentsModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: catalog::OWN_MODULE,
            name: "AI agents (MCP)",
            description: "Lets coding agents such as Claude Code read and update issues through the Model Context Protocol.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        schema::MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        let runs = format!("SELECT id FROM agent_run WHERE project_id IN ({ORG_PROJECTS})");

        vec![
            OrgTable::of_projects("agent_run"),
            OrgTable::rows("agent_run_event", format!("SELECT * FROM agent_run_event WHERE run_id IN ({runs})")),
            OrgTable::rows("agent_proposal", format!("SELECT * FROM agent_proposal WHERE run_id IN ({runs})")),
            OrgTable::rows("agent_run_changes", format!("SELECT * FROM agent_run_changes WHERE run_id IN ({runs})")),
            OrgTable::of_org("agent_runner"),
        ]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(Router::new().route("/mcp", post(mcp)).route("/tools", get(tools)).route("/info", get(info)).merge(routes::router()))
    }

    /// What the project lets agents do by themselves is kept under its id.
    /// Their runners in that organization: a runner works with its person's token, which went with
    /// the membership, and one called by its id there must not be theirs any more. Their own
    /// default for runs in code there goes too (TEAM-39).
    fn member_removed(&self, tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
        tx.execute("DELETE FROM agent_runner WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;

        run_defaults::forget_person(tx, org_id, user_id)
    }

    /// The runs they asked for that are not over yet: no runner would take one, and nobody is left to
    /// answer it. A run they took through an MCP client does not name them any more, nor does a proposal
    /// to change who an issue is assigned to; the name of a runner they had stays on what it did, as
    /// after they leave.
    fn account_deleting(&self, tx: &Tx, person: &User) -> ApiResult<Option<AfterDeletion>> {
        runs::call_off(tx, person.id)?;
        runs::forget_mcp_name(tx, person)?;
        proposals::forget_name(tx, person)?;

        Ok(None)
    }

    /// The project's default for runs in code goes with it too (TEAM-39).
    fn project_deleting(&self, tx: &Tx, project_id: Id) -> ApiResult<()> {
        proposals::forget_trust(tx, project_id)?;

        run_defaults::forget_project(tx, project_id)
    }

    /// The runs of an organization that is being deleted (TEAM-63): their transcripts and
    /// proposals first, a batch of rows at a time, then the runs a few at a time, so that no
    /// transaction takes a long run's whole transcript at once. Its runners go with the rest of
    /// its rows.
    fn org_deleting(&self, app: &App, org_id: Id) -> ApiResult<Vec<Removed>> {
        let mine = "SELECT r.id FROM agent_run r JOIN project p ON p.id = r.project_id WHERE p.org_id = ?1";
        let mut removed = Vec::new();

        for (what, table) in [("agent run events", "agent_run_event"), ("agent proposals", "agent_proposal")] {
            let rows = org_deletion::in_batches(app, |tx| {
                Ok(tx.execute(
                    &format!("DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE run_id IN ({mine}) LIMIT ?2)"),
                    (org_id, retention::BATCH as i64),
                )?)
            })?;
            removed.push(Removed::rows(what, rows));
        }

        let runs = org_deletion::in_batches(app, |tx| {
            Ok(tx.execute(&format!("DELETE FROM agent_run WHERE id IN ({mine} ORDER BY r.id LIMIT ?2)"), (org_id, org_deletion::SMALL_BATCH as i64))?)
        })?;
        removed.push(Removed::rows("agent runs", runs));

        Ok(removed)
    }

    /// The transcript of the organization's finished runs, once the run ended longer ago than
    /// `AGENT_RUN_EVENT_DAYS`: the whole transcript of a run at once. The run, its summary and its
    /// proposals stay. A run still at work or waiting for a person keeps everything.
    fn clean_up(&self, app: &App, org_id: Option<Id>, now: chrono::DateTime<chrono::Utc>) -> ApiResult<Vec<Removed>> {
        let Some(org_id) = org_id else { return Ok(Vec::new()) };
        let before = retention::cutoff(now, retention::AGENT_RUN_EVENT_DAYS);
        let rows = retention::in_batches(app, |tx| {
            Ok(tx.execute(
                "DELETE FROM agent_run_event WHERE id IN (
                     SELECT e.id FROM agent_run r JOIN project p ON p.id = r.project_id JOIN agent_run_event e ON e.run_id = r.id
                     WHERE p.org_id = ?1 AND r.state IN ('succeeded', 'failed', 'cancelled') AND coalesce(r.finished_at, r.created_at) < ?2
                     LIMIT ?3)",
                (org_id, &before, retention::BATCH as i64),
            )?)
        })?;

        Ok(vec![Removed::rows("agent run events", rows)])
    }

    /// Runs the viewer asked for that wait for a person: a question, or proposals to decide.
    fn dashboard(&self, connection: &Connection, viewer: &AuthUser) -> ApiResult<Option<Value>> {
        let (visible, mut params) = visible_projects(viewer, "r.project_id");
        params.push(SqlValue::Integer(viewer.id));
        // Archived projects, and those that have this module switched off, stay out of the section.
        let on = format!("{} AND {}", hub_app::services::project_modules::on_in_project("agents", "r.project_id"), not_archived("r.project_id"));
        let tail = format!(
            "WHERE {visible} AND {on} AND r.requested_by = ? AND r.state != 'cancelled'
               AND (r.question_pending = 1 OR EXISTS (SELECT 1 FROM agent_proposal a WHERE a.run_id = r.id AND a.state = 'pending'))
             ORDER BY r.id DESC LIMIT 20"
        );
        let waiting: Vec<_> = runs::rows(connection, &tail, params)?.into_iter().map(|row| row.run).collect();

        Ok(if waiting.is_empty() { None } else { Some(json!({ "waiting": waiting })) })
    }

    /// One model key per provider a runner's engine can use (TEAM-34): a shared runner is handed
    /// the requester's key for the provider of the run it took, and no other (`runs::credentials`).
    fn personal_keys(&self) -> Vec<hub_core::runners::PersonalKey> {
        let key = |provider: AgentProvider, label: &str, hint: &str| hub_core::runners::PersonalKey {
            name: provider.personal_key().into(),
            label: label.into(),
            hint: hint.into(),
        };

        vec![
            key(
                AgentProvider::Anthropic,
                "Anthropic API key",
                "The model key for your agent runs on a shared runner; those runs are billed to it. The desktop app does not use it: it works with your own Claude sign-in.",
            ),
            key(
                AgentProvider::OpenAi,
                "OpenAI API key",
                "For your agent runs with OpenAI models (Codex) on a shared runner; those runs are billed to it. The desktop app does not use it.",
            ),
            key(
                AgentProvider::OpenRouter,
                "OpenRouter API key",
                "For your agent runs through OpenRouter on a shared runner; they are paid with your OpenRouter credits. Claude Code works reliably there only with Anthropic models served by Anthropic: restrict your OpenRouter account to the Anthropic provider, or use a preset that does. The desktop app does not use it.",
            ),
            key(
                AgentProvider::Zai,
                "Z.AI API key",
                "For your agent runs with GLM models on a shared runner, billed to your Z.AI balance. Use a key the Z.AI console labels Standard, created under Standard API Key; not a Compatible key and not a GLM Coding Plan key, whose terms do not allow this use. The desktop app does not use it.",
            ),
        ]
    }

    fn run_requester(&self, app: &App, caller: &AuthUser, run_id: Id, issue_id: Id) -> Option<ApiResult<Option<RunRequester>>> {
        Some(app.read(|connection| runs::requester(connection, caller, run_id, issue_id)))
    }

    fn holds_run(&self, app: &App, caller: &AuthUser, run_id: Id, issue_id: Id, repo: &str) -> Option<ApiResult<bool>> {
        Some(app.read(|connection| runs::holds_for_issue(connection, caller, run_id, issue_id, repo)))
    }

    fn runners(&self, connection: &Connection, viewer: &AuthUser, now: chrono::DateTime<chrono::Utc>) -> ApiResult<Vec<hub_core::runners::Runner>> {
        runs::known(connection, viewer, now)
    }

    fn start(&self, app: &App) {
        worker::start(app);
    }

    fn stop(&self, app: &App, within: std::time::Duration) {
        let going = worker::stop(app, within);

        if !going.is_empty() {
            tracing::warn!("agent runs {going:?} are still in progress and are queued again at the next start");
        }
    }

    fn seed_demo(&self, app: &App, language: DemoLanguage) -> ApiResult<()> {
        scheduled::seed_demo(app, language)
    }

    fn ai_models(&self) -> &dyn hub_app::module::AiModels {
        self
    }

    fn issue_presentation(&self) -> &dyn hub_app::module::IssuePresentation {
        self
    }

    fn scheduled_tasks(&self) -> &dyn hub_app::module::ScheduledTasks {
        self
    }
}

impl hub_app::module::AiModels for AgentsModule {
    /// The model and key an owner set for the organization's AI work, for an exploration's runner (TEAM-27).
    fn org_model(&self, app: &App, connection: &Connection, org_id: Id) -> Option<ApiResult<hub_app::OrgModel>> {
        Some(settings::org_model(app, connection, org_id, None))
    }

    /// An activity this module does not know (another module's, or a typo) gets the default.
    fn org_model_for(&self, app: &App, connection: &Connection, org_id: Id, activity: &str) -> Option<ApiResult<hub_app::OrgModel>> {
        Some(settings::org_model(app, connection, org_id, types::AgentActivity::parse(activity)))
    }

    fn model_prices(&self, app: &App, connection: &Connection, org_id: Id, provider: &str, model: &str) -> ApiResult<Option<hub_app::ModelPrices>> {
        settings::model_prices(app, connection, org_id, provider, model)
    }

    fn ai_providers(&self) -> Vec<hub_core::AiProviderInfo> {
        settings::ai_providers()
    }

    /// For the instance's administrator: no key, no hint of one, no address.
    fn org_ai_view(&self, app: &App, connection: &Connection, org_id: Id) -> Option<ApiResult<hub_core::OrgAiView>> {
        Some(settings::org_ai_view(app, connection, org_id))
    }
}

impl hub_app::module::IssuePresentation for AgentsModule {
    /// Marks issues an agent is working on, or where an agent waits for a person.
    fn decorate_issues(&self, connection: &Connection, rows: &mut [IssueRow]) -> ApiResult<()> {
        let ids: Vec<SqlValue> = rows.iter().map(|row| SqlValue::Integer(row.id)).collect();
        let busy = query_all(
            connection,
            &format!(
                "SELECT r.issue_id, sum(r.state IN ('queued', 'claimed', 'running')),
                        sum(r.state = 'waiting' OR EXISTS (SELECT 1 FROM agent_proposal a WHERE a.run_id = r.id AND a.state = 'pending'))
                 FROM agent_run r WHERE r.issue_id IN ({}) AND r.state != 'cancelled' GROUP BY r.issue_id",
                placeholders(ids.len())
            ),
            rusqlite::params_from_iter(ids),
            |row| Ok((row.get::<_, Id>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
        )?;

        for (issue_id, working, waiting) in busy.into_iter().filter(|(_, working, waiting)| working + waiting > 0) {
            if let Some(row) = rows.iter_mut().find(|row| row.id == issue_id) {
                row.ext.insert(catalog::OWN_MODULE.to_string(), json!({ "working": working, "waiting": waiting }));
            }
        }

        Ok(())
    }

    /// The issue's runs, newest first.
    fn issue_panel(&self, _app: &App, connection: &Connection, issue: &IssueRow, _viewer: &AuthUser) -> ApiResult<Option<Value>> {
        let runs: Vec<_> = runs::rows(connection, "WHERE r.issue_id = ? ORDER BY r.id DESC LIMIT 30", vec![SqlValue::Integer(issue.id)])?
            .into_iter()
            .map(|row| row.run)
            .collect();

        Ok(Some(json!({ "runs": runs })))
    }
}

impl hub_app::module::ScheduledTasks for AgentsModule {
    fn task_kinds(&self) -> Vec<TaskKind> {
        scheduled::kinds()
    }

    fn start_task(&self, app: &App, task: &ScheduledTask, actor: &AuthUser) -> Option<ApiResult<TaskStarted>> {
        (task.kind == scheduled::RUN_KIND).then(|| scheduled::start(app, task, actor))
    }
}

/// How to connect an agent to this instance.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentInfo {
    /// The address of the MCP endpoint.
    pub endpoint: String,
    /// The Claude Code command that registers it; `<token>` stands for an API token.
    pub example_command: String,
}

async fn tools(State(app): State<App>, _user: AuthUser) -> Json<Vec<AgentToolInfo>> {
    Json(catalog::infos(&app))
}

async fn info(State(app): State<App>, _user: AuthUser) -> Json<AgentInfo> {
    let endpoint = format!("{}/api/m/{}/mcp", app.config.base_url.trim_end_matches('/'), catalog::OWN_MODULE);
    let example_command = format!("claude mcp add --transport http {SERVER_NAME} {endpoint} --header \"Authorization: Bearer <token>\"");

    Json(AgentInfo { endpoint, example_command })
}

fn initialize(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested.filter(|version| PROTOCOL_VERSIONS.contains(version)).unwrap_or(PROTOCOL_VERSIONS[0]);

    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

/// What a tool produced, as text for the model: a string as it is, anything else as JSON.
fn tool_result(output: &Value, is_error: bool) -> Value {
    let text = match output {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    };

    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

/// A tool that fails has still been called: the model reads why in the result and can try
/// again. Only a name no tool answers to is an error of the protocol.
async fn call_tool(app: &App, user: AuthUser, params: &Value) -> Result<Value, RpcError> {
    let invalid = |message: &str| RpcError::new(rpc::INVALID_PARAMS, message);
    let name = params.get("name").and_then(Value::as_str).ok_or_else(|| invalid("tools/call needs the \"name\" of a tool"))?.to_string();
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(arguments) if arguments.is_object() => arguments.clone(),
        Some(_) => return Err(invalid("\"arguments\" must be an object")),
    };
    let tool = name.clone();
    let outcome = app
        .run_blocking(move |app| Ok(catalog::call(app, &user, &tool, &arguments)))
        .await
        .map_err(|error| RpcError::new(rpc::INTERNAL_ERROR, error.message))?;

    match outcome {
        Some(Ok(output)) => Ok(tool_result(&output, false)),
        Some(Err(error)) => Ok(tool_result(&Value::String(error.message), true)),
        None => Err(RpcError::new(rpc::INVALID_PARAMS, format!("Unknown tool: {name}"))),
    }
}

async fn answer(app: &App, user: AuthUser, method: &str, params: &Value) -> Result<Value, RpcError> {
    match method {
        "initialize" => Ok(initialize(params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": catalog::listing(app, &user) })),
        "tools/call" => call_tool(app, user, params).await,
        other => Err(RpcError::new(rpc::METHOD_NOT_FOUND, format!("Method not found: {other}"))),
    }
}

fn rejected(id: Value, error: &RpcError) -> Response {
    (StatusCode::BAD_REQUEST, Json(rpc::failure(id, error))).into_response()
}

/// While the organization is to be deleted (TEAM-63) or suspended (TEAM-178) its tools that only read
/// still answer; the others are refused (`catalog::call`).
async fn mcp(State(app): State<App>, OAuthOrMember(user): OAuthOrMember, headers: HeaderMap, body: Bytes) -> Response {
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return rejected(Value::Null, &RpcError::new(rpc::PARSE_ERROR, "Parse error: the request body is not JSON"));
    };

    if let Some(version) = headers.get(PROTOCOL_HEADER) {
        if !version.to_str().is_ok_and(|version| PROTOCOL_VERSIONS.contains(&version)) {
            let message = format!("Unsupported MCP-Protocol-Version; this server speaks {}", PROTOCOL_VERSIONS.join(", "));

            return rejected(Value::Null, &RpcError::new(rpc::INVALID_REQUEST, message));
        }
    }

    match rpc::classify(message) {
        Incoming::Notification => StatusCode::ACCEPTED.into_response(),
        Incoming::Invalid { id, error } => rejected(id, &error),
        Incoming::Call { id, method, params } => match answer(&app, user, &method, &params).await {
            Ok(result) => Json(rpc::success(id, result)).into_response(),
            Err(error) => Json(rpc::failure(id, &error)).into_response(),
        },
    }
}
