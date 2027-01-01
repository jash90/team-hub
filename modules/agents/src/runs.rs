//! Agent runs: starting them, following them, and the runner's side of carrying them out.
//! Everything here runs inside a transaction and announces `agent.run` when a run changes.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use hub_app::access::{project_access, project_access_by_id, visible_projects, ProjectAccess};
use hub_app::db::{placeholders, query_all, query_one};
use hub_app::services::issues::issue_access;
use hub_app::services::notifications::notify_and_mail;
use hub_app::services::oauth::host_of;
use hub_app::services::account_deletion::THEIR_ORGS;
use hub_app::services::outbox::News;
use hub_app::services::runner_credentials::GONE;
use hub_app::services::{orgs, personal_keys, runner_credentials, sso};
use hub_app::{ApiError, ApiResult, App, AuthUser, RunRequester, Tx};
use hub_core::text::truncate;
use hub_core::{Id, User};
use rusqlite::types::Value as SqlValue;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::proposals;
use crate::providers::{self, PROVIDERS};
use crate::{run_defaults, settings};
use crate::types::{
    AgentEngine, AgentEventKind, AgentProvider, AgentRun, AgentRunChanges, AgentRunDetail, AgentRunEvent, AgentRunKind, AgentRunState, AgentRunner,
    AgentRunnerEngine,
};

/// The runner id of the server itself.
pub const SERVER_RUNNER: &str = "server";
/// How changes made on an agent's behalf are labelled in histories and journals.
pub const AI_LABEL: &str = "AI agent";
const STALE_AFTER_MINUTES: i64 = 10;
const ONLINE_FOR_SECONDS: i64 = 120;
const MAX_INSTRUCTIONS: usize = 8000;
const MAX_EVENT_TEXT: usize = 100_000;
/// The diff a runner uploads is for a person to read, not an archive of the branch.
const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHANGED_ITEMS: usize = 2000;

const SELECT: &str =
    "SELECT r.id, i.key, coalesce(i.summary, ''), p.key, r.kind, r.instructions, r.state, r.requested_by, r.shared, r.runner_id, r.runner_name,
        r.model, r.repo, r.branch, r.pull_request_url, r.summary, r.input_tokens, r.output_tokens, r.cost_usd, r.cancel_requested,
        (SELECT count(*) FROM agent_proposal a WHERE a.run_id = r.id AND a.state = 'pending'),
        r.question_pending, r.created_at, r.started_at, r.finished_at, r.issue_id, r.project_id, r.runner_user_id,
        coalesce((SELECT n.interactive FROM agent_runner n WHERE n.id = r.runner_id AND n.org_id = p.org_id), 1),
        EXISTS (SELECT 1 FROM agent_run_changes c WHERE c.run_id = r.id), r.on_runner, r.on_runner_name, r.parent_key, r.provider,
        r.engine, r.engine_provider,
        CASE WHEN r.state = 'queued' AND (r.on_runner IS NOT NULL OR r.engine != 'claude-code' OR r.engine_provider IS NOT NULL) THEN NOT EXISTS (
            SELECT 1 FROM agent_runner n, json_each(coalesce(n.engines, '[\"claude-code/anthropic\"]')) e
            WHERE n.org_id = p.org_id
              AND n.last_seen_at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-120 seconds')
              AND e.value = r.engine || '/' || coalesce(r.engine_provider, 'anthropic')
              AND (r.engine NOT IN ('codex-login') OR (n.interactive AND NOT n.shared AND n.user_id = r.requested_by))
              AND (n.id = r.on_runner OR (r.on_runner IS NULL AND NOT n.pinned_only AND (n.shared OR n.user_id = r.requested_by OR r.shared)
                AND EXISTS (SELECT 1 FROM json_each(n.kinds) k WHERE k.value = r.kind)
                AND (coalesce(json_array_length(n.projects), 0) = 0 OR EXISTS (SELECT 1 FROM json_each(n.projects) j WHERE trim(j.value) = p.key COLLATE NOCASE))))
        ) ELSE 0 END, r.confined
    FROM agent_run r LEFT JOIN issue i ON i.id = r.issue_id JOIN project p ON p.id = r.project_id";
// `SELECT` counts a runner as connected for `ONLINE_FOR_SECONDS`, written out there, and as
// serving a run only when `claim` would hand it the run: sent to it by name, or offered to it
// (`offered` there) with a kind and a project it announced. A run on its requester's own sign-in
// is served only by their own desktop app (`SIGN_IN_ENGINES`, written out there too).
const _: () = assert!(ONLINE_FOR_SECONDS == 120);

/// The engines that work with the sign-in of the person at the runner
/// (`AgentEngine::on_own_sign_in`), as an SQL list: `SELECT` spells it out, `claim` uses it.
const SIGN_IN_ENGINES: &str = "('codex-login')";

/// The pair a runner from before engines runs, and a run that asks for none: Claude Code with
/// Anthropic. `SELECT`, `claim` and `docs/agent-runs.md` spell it out too.
const DEFAULT_PAIR: &str = "claude-code/anthropic";

/// A run with what the contract's shape leaves out.
pub struct RunRow {
    pub run: AgentRun,
    /// None for a project's run until it is given the issue it made.
    pub issue_id: Option<Id>,
    pub project_id: Id,
    /// Whose token the runner that holds the run uses; none for the server.
    pub runner_user_id: Option<Id>,
    /// The provider the run asked its engine to use; none: the engine's default. Not the
    /// server's choice, which `run.provider` shows for a run the server carried out.
    pub engine_provider: Option<AgentProvider>,
    /// The requester asked for the run, or answered for the runner holding it, in a confined session
    /// (`AuthUser::confined`).
    pub confined: bool,
}

impl RunRow {
    /// The run's issue, for what only makes sense on one.
    pub fn issue(&self) -> ApiResult<Id> {
        self.issue_id.ok_or_else(|| ApiError::conflict("This run works on its project, not on an issue"))
    }

    /// The run's issue key, for what only makes sense on one.
    pub fn key(&self) -> ApiResult<&str> {
        self.run.issue_key.as_deref().ok_or_else(|| ApiError::conflict("This run works on its project, not on an issue"))
    }

    pub fn on_server(&self) -> bool {
        self.run.runner_id.as_deref() == Some(SERVER_RUNNER)
    }

    /// The engine the run is for, and the provider it uses there.
    pub fn engine(&self) -> (AgentEngine, AgentProvider) {
        (self.run.engine, self.engine_provider.unwrap_or_else(|| self.run.engine.default_provider()))
    }

    /// True for a run that asked for no engine and no provider: Claude Code with Anthropic, what
    /// every run was before engines, and the only runs the server and an MCP client take.
    pub fn asks_default_engine(&self) -> bool {
        self.run.engine == AgentEngine::DEFAULT && self.engine_provider.is_none()
    }
}

/// The name a provider goes by.
pub fn provider_name(provider: AgentProvider) -> &'static str {
    PROVIDERS.iter().find(|info| info.id == provider).map_or("", |info| info.name)
}

/// How a runner's announcement and a run's engine meet: `engine/provider`.
fn pair_text((engine, provider): (AgentEngine, AgentProvider)) -> String {
    format!("{}/{}", engine.as_str(), provider.as_str())
}

/// The pairs a runner stored with its heartbeat; a runner from before engines runs Claude Code
/// with Anthropic.
fn stored_pairs(engines: Option<String>) -> Vec<String> {
    match engines {
        Some(text) => serde_json::from_str(&text).unwrap_or_default(),
        None => vec![DEFAULT_PAIR.to_string()],
    }
}

/// Refuses to give a run to a runner that does not announce its engine with its provider.
fn require_engine(pairs: &[String], wanted: (AgentEngine, AgentProvider)) -> ApiResult<()> {
    if pairs.contains(&pair_text(wanted)) {
        return Ok(());
    }

    Err(ApiError::bad_request(format!("That runner does not announce the {} engine with {}", wanted.0.name(), provider_name(wanted.1))))
}

/// Refuses a run on its requester's own sign-in (`AgentEngine::on_own_sign_in`) for a runner that
/// is not a person's desktop app: such a runner never announces the engine (`heartbeat`), and this
/// holds even for what it stored before. Whose desktop it is, is checked where the run is given:
/// only its owner sends work to it, or has it take a run.
fn require_sign_in_runner(wanted: (AgentEngine, AgentProvider), interactive: bool, shared: bool) -> ApiResult<()> {
    if !wanted.0.on_own_sign_in() || (interactive && !shared) {
        return Ok(());
    }

    Err(ApiError::bad_request(format!("The {} engine runs only on your own desktop app, with your own sign-in", wanted.0.name())))
}

fn iso(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn map_row(row: &rusqlite::Row) -> rusqlite::Result<RunRow> {
    let kind: String = row.get(4)?;
    let state: String = row.get(6)?;
    let engine_provider = row.get::<_, Option<String>>(35)?.as_deref().and_then(AgentProvider::parse);
    let runner_id: Option<String> = row.get(9)?;
    // Whom the server asked, while it holds the run or since it carried it out; else whom the run
    // asked its engine for. A run the server let go of when it restarted is queued again, and what
    // it chose then is no longer the run's.
    let provider = if runner_id.as_deref() == Some(SERVER_RUNNER) {
        row.get::<_, Option<String>>(33)?.as_deref().and_then(AgentProvider::parse)
    } else {
        engine_provider
    };

    Ok(RunRow {
        run: AgentRun {
            id: row.get(0)?,
            issue_key: row.get(1)?,
            issue_summary: match row.get::<_, Option<String>>(1)? {
                Some(_) => row.get(2)?,
                // A project's run is known by the first line of what it was asked.
                None => truncate(row.get::<_, String>(5)?.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default(), 120),
            },
            project_key: row.get(3)?,
            parent_key: row.get(32)?,
            kind: AgentRunKind::parse(&kind).unwrap_or(AgentRunKind::Custom),
            instructions: row.get(5)?,
            state: AgentRunState::parse(&state).unwrap_or(AgentRunState::Failed),
            requested_by: row.get(7)?,
            shared: row.get(8)?,
            runner_id,
            runner_name: row.get(10)?,
            model: row.get(11)?,
            engine: AgentEngine::parse(&row.get::<_, String>(34)?).unwrap_or(AgentEngine::DEFAULT),
            provider,
            engine_unserved: row.get(36)?,
            repo: row.get(12)?,
            branch: row.get(13)?,
            pull_request_url: row.get(14)?,
            summary: row.get(15)?,
            input_tokens: row.get(16)?,
            output_tokens: row.get(17)?,
            cost_usd: row.get(18)?,
            cancel_requested: row.get(19)?,
            pending_proposals: row.get(20)?,
            pending_question: row.get(21)?,
            runner_interactive: row.get(28)?,
            has_changes: row.get(29)?,
            on_runner: row.get(30)?,
            on_runner_name: row.get(31)?,
            created_at: row.get(22)?,
            started_at: row.get(23)?,
            finished_at: row.get(24)?,
        },
        issue_id: row.get(25)?,
        project_id: row.get(26)?,
        runner_user_id: row.get(27)?,
        engine_provider,
        confined: row.get(37)?,
    })
}

/// Runs for `tail`, the part of the statement after the FROM clause.
pub fn rows(connection: &Connection, tail: &str, params: Vec<SqlValue>) -> ApiResult<Vec<RunRow>> {
    query_all(connection, &format!("{SELECT} {tail}"), rusqlite::params_from_iter(params), map_row)
}

pub fn load(connection: &Connection, id: Id) -> ApiResult<RunRow> {
    rows(connection, "WHERE r.id = ?", vec![SqlValue::Integer(id)])?.pop().ok_or_else(|| ApiError::not_found("Run"))
}

/// The run and the caller's access to its project. A run the caller may not see is missing. A runner
/// with a credential of its own reaches only the runs it carries out, or carried out to their end.
pub fn run_access(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<(RunRow, ProjectAccess)> {
    user.require_agent_runs()?;
    let row = load(connection, id)?;
    let access = project_access_by_id(connection, user, row.project_id).map_err(|_| ApiError::not_found("Run"))?;

    if user.runner.is_some() && !held_by(&row, user) {
        return Err(ApiError::forbidden("This run is not one this runner carries out"));
    }

    Ok((row, access))
}

/// Whether the caller is the runner that took the run, whether or not the run has ended.
fn held_by(row: &RunRow, user: &AuthUser) -> bool {
    !row.on_server() && user.holds(row.run.runner_id.as_deref(), row.runner_user_id)
}

fn events(connection: &Connection, run_id: Id) -> ApiResult<Vec<AgentRunEvent>> {
    query_all(connection, "SELECT id, run_id, kind, text, data, actor_id, at FROM agent_run_event WHERE run_id = ?1 ORDER BY id", [run_id], |row| {
        let kind: String = row.get(2)?;
        let data: Option<String> = row.get(4)?;

        Ok(AgentRunEvent {
            id: row.get(0)?,
            run_id: row.get(1)?,
            kind: AgentEventKind::parse(&kind).unwrap_or(AgentEventKind::Status),
            text: row.get(3)?,
            data: data.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null),
            actor_id: row.get(5)?,
            at: row.get(6)?,
        })
    })
}

pub fn detail(connection: &Connection, id: Id) -> ApiResult<AgentRunDetail> {
    let row = load(connection, id)?;

    Ok(AgentRunDetail { events: events(connection, id)?, proposals: proposals::list(connection, &row)?, run: row.run })
}

/// Tells open pages and runners that the run changed.
pub fn announce(tx: &Tx, id: Id) -> ApiResult<()> {
    let row = load(tx, id)?;

    tx.emit("agent.run", Some(row.project_id), row.issue_id, json!({ "runId": id, "state": row.run.state, "key": row.run.issue_key }))
}

pub fn add_event(tx: &Tx, run_id: Id, kind: AgentEventKind, text: &str, data: Option<&Value>, actor_id: Option<Id>) -> ApiResult<Id> {
    tx.execute(
        "INSERT INTO agent_run_event (run_id, kind, text, data, actor_id, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (run_id, kind.as_str(), text, data.filter(|data| !data.is_null()).map(Value::to_string), actor_id, &tx.now),
    )?;

    Ok(tx.last_insert_rowid())
}

/// A notification for whoever asked for the run, and a mail if they want one: `news` says what
/// happened (`finished`, `failed`, `asks`, `proposes`) in words of the mail's own language. A
/// notification points at an issue, so a project's run tells nobody until it has one; its page
/// shows where it stands.
pub fn tell_requester(tx: &Tx, row: &RunRow, text: &str, news: News) -> ApiResult<()> {
    match (row.issue_id, &row.run.issue_key) {
        (Some(issue_id), Some(key)) => notify_and_mail(tx, row.run.requested_by, "agent", issue_id, &format!("{key}: {text}"), news),
        _ => Ok(()),
    }
}

fn set_state(tx: &Tx, id: Id, state: AgentRunState) -> ApiResult<()> {
    tx.execute("UPDATE agent_run SET state = ?1 WHERE id = ?2", (state.as_str(), id))?;

    if state == AgentRunState::Running {
        tx.execute("UPDATE agent_run SET started_at = coalesce(started_at, ?1) WHERE id = ?2", (&tx.now, id))?;
    }

    if state.is_finished() {
        tx.execute("UPDATE agent_run SET finished_at = ?1, question_pending = 0 WHERE id = ?2", (&tx.now, id))?;
    }

    if state == AgentRunState::Cancelled {
        proposals::reject_pending(tx, id, "The run was cancelled")?;
    }

    Ok(())
}

/// Ends a run and tells its requester how it went.
pub fn finish(tx: &Tx, id: Id, state: AgentRunState) -> ApiResult<()> {
    set_state(tx, id, state)?;
    let row = load(tx, id)?;

    match state {
        AgentRunState::Succeeded => {
            let outcome = row.run.summary.as_deref().and_then(|summary| summary.lines().find(|line| !line.trim().is_empty())).unwrap_or("no summary");

            let outcome = truncate(outcome, 140);

            tell_requester(tx, &row, &format!("the agent finished: {outcome}"), News { topic: "finished", excerpt: &outcome })
        }
        AgentRunState::Failed => tell_requester(tx, &row, "the agent run failed", News { topic: "failed", excerpt: "" }),
        _ => Ok(()),
    }
}

/// A run that waited for a person and no longer does goes on: back to its runner, or, when
/// the server carried it out and has nothing left to do, to its end.
pub fn settle(tx: &Tx, id: Id) -> ApiResult<()> {
    let row = load(tx, id)?;

    if row.run.state != AgentRunState::Waiting || row.run.pending_proposals > 0 || row.run.pending_question {
        return Ok(());
    }

    if row.on_server() {
        finish(tx, id, AgentRunState::Succeeded)
    } else {
        set_state(tx, id, AgentRunState::Running)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRun {
    pub verification: Option<crate::verification::Verification>,
    pub kind: AgentRunKind,
    #[serde(default)]
    pub instructions: String,
    pub model: Option<String>,
    pub repo: Option<String>,
    #[serde(default)]
    pub shared: bool,
    /// The caller's own runner that carries the run out. The run is created already claimed
    /// by it, so no other runner can take it in between.
    pub runner_id: Option<String>,
    /// A runner the run is sent to by name: it stays queued for that one (docs/runners.md).
    pub on_runner: Option<String>,
    /// For a project's run: an epic of the project that what it proposes goes under.
    pub parent_key: Option<String>,
    /// The engine a runner carries the run out with; none: Claude Code.
    pub engine: Option<AgentEngine>,
    /// The provider the engine uses; none: the engine's default (Anthropic for Claude Code,
    /// OpenAI for Codex).
    pub provider: Option<AgentProvider>,
}

impl NewRun {
    /// The engine the run asks for, and the provider to store: none for Claude Code with
    /// Anthropic, which is what a run that asks for nothing gets. A pair
    /// docs/engines-and-providers.md does not support is refused: no runner could take it.
    fn engine(&self) -> ApiResult<(AgentEngine, Option<AgentProvider>)> {
        let engine = self.engine.unwrap_or(AgentEngine::DEFAULT);
        let provider = self.provider.unwrap_or_else(|| engine.default_provider());

        if !engine.works_with(provider) {
            return Err(ApiError::bad_request(format!("The {} engine does not work with {}", engine.name(), provider_name(provider))));
        }

        let asked = engine != AgentEngine::DEFAULT || provider != engine.default_provider();

        Ok((engine, asked.then_some(provider)))
    }
}

/// A trimmed text of at most `max` characters without control characters; blank: none.
pub(crate) fn optional(text: Option<&str>, what: &str, max: usize) -> ApiResult<Option<String>> {
    match text.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) if text.chars().count() > max || text.chars().any(char::is_control) => {
            Err(ApiError::bad_request(format!("That is not a valid {what}")))
        }
        other => Ok(other.map(String::from)),
    }
}

/// Queues a run on an issue the caller may edit.
pub fn create(tx: &Tx, user: &AuthUser, key: &str, new: &NewRun) -> ApiResult<AgentRun> {
    if !new.kind.needs_issue() {
        return Err(ApiError::bad_request(format!("A run of kind {} works on a project, not on an issue", new.kind.as_str())));
    }

    let (issue_id, access) = issue_access(tx, user, key)?;
    access.require_edit()?;
    // No run at all, for the server or any runner, while the instance's administrator has turned
    // the organization's AI off.
    hub_app::services::limits::refuse_if_ai_off(tx, user.org)?;
    let instructions = new.instructions.trim();

    if instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(ApiError::bad_request(format!("The instructions are longer than {MAX_INSTRUCTIONS} characters")));
    }

    let (engine, engine_provider) = new.engine()?;
    let wanted = (engine, engine_provider.unwrap_or_else(|| engine.default_provider()));

    tx.execute(
        "INSERT INTO agent_run (issue_id, project_id, kind, instructions, requested_by, shared, model, repo, created_at, engine, engine_provider, confined, asked_confined) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
        (
            issue_id,
            access.id,
            new.kind.as_str(),
            instructions,
            user.id,
            new.shared,
            optional(new.model.as_deref(), "model", 80)?,
            optional(new.repo.as_deref(), "repository", 140)?,
            &tx.now,
            engine.as_str(),
            engine_provider.map(AgentProvider::as_str),
            user.confined,
        ),
    )?;
    let id = tx.last_insert_rowid();

    crate::verification::start(tx, access.id, user, id, new)?;
    match (&new.runner_id, &new.on_runner) {
        (Some(_), Some(_)) => {
            return Err(ApiError::bad_request("Give either runnerId (the caller is the runner) or onRunner (send it to one), not both"))
        }
        (Some(runner), None) => {
            let runner = runner_id(runner)?;
            let name = own_runner(tx, user, runner)?
                .ok_or_else(|| ApiError::bad_request("That runner has not announced itself yet; send a heartbeat first"))?;
            let (engines, shared, interactive): (Option<String>, bool, bool) = query_one(
                tx,
                "SELECT engines, shared, interactive FROM agent_runner WHERE id = ?1 AND org_id = ?2",
                (runner, user.org),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .unwrap_or((None, false, true));

            // The caller's own runner takes the run at once, so it must run what the run asks for,
            // and when it is the team's, with the caller's key for the run's provider.
            require_engine(&stored_pairs(engines), wanted)?;
            require_sign_in_runner(wanted, interactive, shared)?;

            if shared {
                require_model_key(tx, user, wanted.1)?;
            }
            if !interactive {
                name_a_repository(tx, id)?;
            }
            hold(tx, id, runner, &name, Some(user))?;
        }
        (None, Some(runner)) => {
            let (name, interactive) = pinnable(tx, user, runner_id(runner)?, new.kind, &access.key, wanted)?;

            tx.execute("UPDATE agent_run SET on_runner = ?1, on_runner_name = ?2 WHERE id = ?3", (runner.trim(), &name, id))?;
            add_event(tx, id, AgentEventKind::Status, &format!("Sent to {name}"), None, None)?;

            if !interactive {
                name_a_repository(tx, id)?;
            }

            announce(tx, id)?;
        }
        (None, None) => announce(tx, id)?,
    }

    Ok(load(tx, id)?.run)
}

/// Queues a run on a project the caller may edit, for a kind that works without an issue.
pub fn create_for_project(tx: &Tx, user: &AuthUser, key: &str, new: &NewRun) -> ApiResult<AgentRun> {
    let access = project_access(tx, user, key)?;
    access.require_edit()?;

    if new.kind.needs_issue() {
        return Err(ApiError::bad_request(format!("A run of kind {} works on an issue, not on a project", new.kind.as_str())));
    }

    if new.repo.is_some() || new.runner_id.is_some() || new.on_runner.is_some() {
        return Err(ApiError::bad_request("The server carries out a project's run; it takes no repository and no runner"));
    }

    // The server runs no engine (`AgentEngine`): it takes only runs that ask for none.
    if new.engine()?.1.is_some() {
        return Err(ApiError::bad_request("The server carries out a project's run; it takes no engine and no provider"));
    }

    // Only the server carries such a run out: it must be able to, or the run would wait forever.
    let settings = settings::load(tx.app(), tx, hub_app::services::orgs::project_org(tx, access.id)?, false, Utc::now())?;

    // The kind's own provider and model (TEAM-12): its key and the cap decide, not the default's.
    if let Some(refusal) = settings::refusal_for(&settings, new.kind) {
        return Err(refusal);
    }

    if !settings.server_kinds.contains(&new.kind) {
        return Err(ApiError::conflict("The server does not take this kind of run; an administrator can turn it on in the agents' settings"));
    }

    let instructions = new.instructions.trim();

    if instructions.is_empty() {
        return Err(ApiError::bad_request("Describe what is wanted"));
    }

    if instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(ApiError::bad_request(format!("The instructions are longer than {MAX_INSTRUCTIONS} characters")));
    }

    let parent_key =
        new.parent_key.as_deref().map(str::trim).filter(|key| !key.is_empty()).map(|key| proposals::epic_key(tx, access.id, key)).transpose()?;

    tx.execute(
        "INSERT INTO agent_run (issue_id, project_id, kind, instructions, requested_by, model, parent_key, created_at, confined, asked_confined) VALUES (NULL, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
        (access.id, new.kind.as_str(), instructions, user.id, optional(new.model.as_deref(), "model", 80)?, parent_key, &tx.now, user.confined),
    )?;
    let id = tx.last_insert_rowid();
    crate::verification::start(tx, access.id, user, id, new)?;
    announce(tx, id)?;

    Ok(load(tx, id)?.run)
}

pub fn list_for_issue(connection: &Connection, user: &AuthUser, key: &str) -> ApiResult<Vec<AgentRun>> {
    let (issue_id, _) = issue_access(connection, user, key)?;

    Ok(rows(connection, "WHERE r.issue_id = ? ORDER BY r.id DESC LIMIT 100", vec![SqlValue::Integer(issue_id)])?
        .into_iter()
        .map(|row| row.run)
        .collect())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RunFilter {
    /// One state, or several separated by commas.
    pub state: Option<String>,
    pub mine: bool,
    pub project: Option<String>,
    /// True: only a project's runs, those without an issue; false (the default): only runs on
    /// an issue, as every client that knew no other kind expects.
    pub without_issue: bool,
    pub limit: Option<i64>,
}

/// Runs in the projects the caller may see, newest first; for a runner with a credential of its own,
/// those it holds or held (`run_access`).
pub fn list(connection: &Connection, user: &AuthUser, filter: &RunFilter) -> ApiResult<Vec<AgentRun>> {
    user.require_agent_runs()?;
    let (visible, mut params) = visible_projects(user, "r.project_id");
    let mut conditions = vec![visible, format!("r.issue_id IS {}NULL", if filter.without_issue { "" } else { "NOT " })];

    if let Some(runner) = &user.runner {
        conditions.push("r.runner_id = ? AND r.runner_user_id IS NULL".to_string());
        params.push(SqlValue::Text(runner.id.clone()));
    }

    if let Some(states) = filter.state.as_deref().map(str::trim).filter(|states| !states.is_empty()) {
        let states: Vec<&str> = states.split(',').map(str::trim).collect();

        if states.iter().any(|state| AgentRunState::parse(state).is_none()) {
            return Err(ApiError::bad_request("That is not a run state"));
        }

        conditions.push(format!("r.state IN ({})", placeholders(states.len())));
        params.extend(states.into_iter().map(|state| SqlValue::Text(state.to_string())));
    }

    if filter.mine {
        conditions.push("r.requested_by = ?".to_string());
        params.push(SqlValue::Integer(user.id));
    }

    if let Some(project) = filter.project.as_deref().map(str::trim).filter(|project| !project.is_empty()) {
        conditions.push("p.key = ? COLLATE NOCASE".to_string());
        params.push(SqlValue::Text(project.to_string()));
    }

    params.push(SqlValue::Integer(filter.limit.unwrap_or(100).clamp(1, 500)));

    Ok(rows(connection, &format!("WHERE {} ORDER BY r.id DESC LIMIT ?", conditions.join(" AND ")), params)?.into_iter().map(|row| row.run).collect())
}

/// Stops a run. Nobody is working on a queued run, or on one that waits for a person on
/// the server's behalf, so those end at once; a runner at work is asked to stop.
pub fn cancel(tx: &Tx, user: &AuthUser, id: Id) -> ApiResult<AgentRun> {
    let (row, access) = run_access(tx, user, id)?;
    access.require_edit()?;

    if row.run.state.is_finished() {
        return Ok(row.run);
    }

    stop(tx, &row, Some(user.id))?;

    Ok(load(tx, id)?.run)
}

/// Stops a run that is not over, at the word of `by`.
fn stop(tx: &Tx, row: &RunRow, by: Option<Id>) -> ApiResult<()> {
    let id = row.run.id;

    if row.run.state == AgentRunState::Queued || (row.run.state == AgentRunState::Waiting && row.on_server()) {
        add_event(tx, id, AgentEventKind::Status, "Cancelled", None, by)?;
        finish(tx, id, AgentRunState::Cancelled)?;
    } else {
        tx.execute("UPDATE agent_run SET cancel_requested = 1 WHERE id = ?1", [id])?;
        add_event(tx, id, AgentEventKind::Status, "Asked to stop", None, by)?;
    }

    announce(tx, id)
}

/// Stops every run `user_id` asked for that is not over: their account is being deleted.
pub fn call_off(tx: &Tx, user_id: Id) -> ApiResult<()> {
    let open: Vec<Id> = query_all(
        tx,
        "SELECT id FROM agent_run WHERE requested_by = ?1 AND state NOT IN ('succeeded', 'failed', 'cancelled') ORDER BY id",
        [user_id],
        |row| row.get(0),
    )?;

    for id in open {
        stop(tx, &load(tx, id)?, tx.actor.user_id)?;
    }

    Ok(())
}

/// What the runs taken by an MCP client of `person` say of who took them (`runner_tools`), without the
/// name: the last that took a run it still has, whatever the person was called then, and one that went
/// back to the queue since by the name, in the person's organizations.
pub fn forget_mcp_name(tx: &Tx, person: &User) -> ApiResult<()> {
    let runner = mcp_runner(person.id);
    tx.execute("UPDATE agent_run SET runner_name = ?2 WHERE runner_id = ?1", (&runner, MCP_RUNNER))?;
    tx.execute(
        &format!(
            "UPDATE agent_run_event SET text = ?4 WHERE id IN (
                 SELECT max(e.id) FROM agent_run r JOIN agent_run_event e ON e.run_id = r.id
                 WHERE r.runner_id = ?2 AND e.kind = 'status' AND e.text LIKE 'Taken by %' GROUP BY r.id
                 UNION SELECT e.id FROM agent_run_event e JOIN agent_run r ON r.id = e.run_id JOIN project p ON p.id = r.project_id
                 WHERE e.kind = 'status' AND e.text = ?3 AND p.org_id IN ({THEIR_ORGS}))"
        ),
        (person.id, &runner, format!("Taken by {MCP_RUNNER} · {}", person.name), format!("Taken by {MCP_RUNNER}")),
    )?;

    Ok(())
}

/// What a run taken by an MCP client names as its runner, before the name of the client's person.
pub const MCP_RUNNER: &str = "MCP";

/// The runner that an MCP client of `user_id` is.
pub fn mcp_runner(user_id: Id) -> String {
    format!("mcp-{user_id}")
}

/// A person's answer to the run's question.
pub fn answer(tx: &Tx, user: &AuthUser, id: Id, text: &str) -> ApiResult<AgentRunDetail> {
    let (row, access) = run_access(tx, user, id)?;
    access.require_edit()?;
    let text = text.trim();

    if text.is_empty() {
        return Err(ApiError::bad_request("The answer is empty"));
    }

    if row.run.state.is_finished() {
        return Err(ApiError::conflict("The run has already ended"));
    }

    add_event(tx, id, AgentEventKind::Answer, text, None, Some(user.id))?;
    tx.execute("UPDATE agent_run SET question_pending = 0 WHERE id = ?1", [id])?;
    settle(tx, id)?;
    announce(tx, id)?;

    detail(tx, id)
}

// ---------- the runner's side ----------

/// The run, for the runner that claimed it, whether or not it has ended.
pub fn holder(tx: &Tx, user: &AuthUser, id: Id) -> ApiResult<RunRow> {
    let (row, _) = run_access(tx, user, id)?;

    if !held_by(&row, user) {
        return Err(ApiError::forbidden("Only the runner that claimed this run may write to it"));
    }

    Ok(row)
}

/// The run, for the runner that claimed it; nobody else may write to it. A person's runner is known by its
/// person alone, so a confined session of theirs passes for it, and confines a run of theirs (`git_access`).
pub fn held(tx: &Tx, user: &AuthUser, id: Id) -> ApiResult<RunRow> {
    let row = holder(tx, user, id)?;

    if row.run.state.is_finished() {
        return Err(ApiError::conflict("The run has already ended"));
    }

    tx.execute(
        "UPDATE agent_run SET runner_seen_at = ?1, confined = confined OR (?3 AND requested_by = ?4) WHERE id = ?2",
        (&tx.now, id, user.confined, user.id),
    )?;

    Ok(row)
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewEvent {
    pub kind: AgentEventKind,
    pub text: String,
    #[serde(default)]
    pub data: Value,
}

/// Something the runner reports. A question makes the run wait for a person.
pub fn record(tx: &Tx, row: &RunRow, event: &NewEvent) -> ApiResult<Id> {
    let id = row.run.id;
    let text = event.text.trim();

    // What the person said to the agent in the runner's own app is theirs: the runner acts
    // as that person. It answers no question; a pending one is answered through `answer`,
    // which is also what lets the run go on. The server's own runs have no such person.
    let said_by = if event.kind == AgentEventKind::Answer {
        if row.run.pending_question {
            return Err(ApiError::conflict("The run waits for an answer to its question; give it as the answer"));
        }

        Some(row.runner_user_id.ok_or_else(|| ApiError::bad_request("Answers come from people"))?)
    } else {
        None
    };

    if text.is_empty() || text.len() > MAX_EVENT_TEXT {
        return Err(ApiError::bad_request("An event needs a text of reasonable length"));
    }

    let event_id = add_event(tx, id, event.kind, text, Some(&event.data), said_by)?;

    if event.kind == AgentEventKind::Question {
        tx.execute("UPDATE agent_run SET question_pending = 1 WHERE id = ?1", [id])?;
        set_state(tx, id, AgentRunState::Waiting)?;
        let question = truncate(text, 500);

        tell_requester(tx, row, &format!("the agent asks: {}", truncate(text, 140)), News { topic: "asks", excerpt: &question })?;
    } else if row.run.state == AgentRunState::Claimed {
        set_state(tx, id, AgentRunState::Running)?;
    }

    announce(tx, id)?;

    Ok(event_id)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunPatch {
    pub state: Option<AgentRunState>,
    pub summary: Option<String>,
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    pub model: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

impl RunPatch {
    /// True when the patch only says where the code went, which often becomes known after
    /// the run has ended: the person pushes and opens the pull request afterwards.
    fn only_names_the_code(&self) -> bool {
        self.state.is_none()
            && self.summary.is_none()
            && self.model.is_none()
            && self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cost_usd.is_none()
    }
}

/// What the runner reports about a run it holds. A run that has ended still takes its
/// branch and its pull request, and nothing else.
pub fn report(tx: &Tx, user: &AuthUser, id: Id, patch: &RunPatch) -> ApiResult<AgentRun> {
    let row = holder(tx, user, id)?;

    if row.run.state.is_finished() && !patch.only_names_the_code() {
        return Err(ApiError::conflict("The run has already ended; only its branch and pull request can still be recorded"));
    }

    if !row.run.state.is_finished() {
        tx.execute("UPDATE agent_run SET runner_seen_at = ?1 WHERE id = ?2", (&tx.now, id))?;
    }

    update(tx, &row, patch)
}

/// What the runner reports about the run as a whole: its state, its result, what it cost.
pub fn update(tx: &Tx, row: &RunRow, patch: &RunPatch) -> ApiResult<AgentRun> {
    let id = row.run.id;

    // Tokens without a cost: priced here where the engine says no price ([`listed_cost`]). A cost
    // stored that is not what the price list made of the totals so far (read before this patch
    // changes the model or the tokens) is one the runner said, and stays.
    let priced_here = patch.cost_usd.is_none() && (patch.input_tokens.is_some() || patch.output_tokens.is_some());
    let listed_before = if priced_here { listed_cost(tx, row)? } else { None };

    if let Some(summary) = &patch.summary {
        tx.execute("UPDATE agent_run SET summary = ?1 WHERE id = ?2", (summary.trim(), id))?;
    }

    if let Some(branch) = &patch.branch {
        tx.execute("UPDATE agent_run SET branch = ?1 WHERE id = ?2", (optional(Some(branch), "branch name", 250)?, id))?;
    }

    if let Some(url) = &patch.pull_request_url {
        let url = optional(Some(url), "pull request address", 500)?;

        if url.as_deref().is_some_and(|url| !url.starts_with("https://") && !url.starts_with("http://")) {
            return Err(ApiError::bad_request("The pull request address must start with https://"));
        }

        tx.execute("UPDATE agent_run SET pull_request_url = ?1 WHERE id = ?2", (url, id))?;
    }

    if let Some(model) = &patch.model {
        tx.execute("UPDATE agent_run SET model = ?1 WHERE id = ?2", (optional(Some(model), "model", 80)?, id))?;
    }

    if patch.input_tokens.is_some_and(|tokens| tokens < 0)
        || patch.output_tokens.is_some_and(|tokens| tokens < 0)
        || patch.cost_usd.is_some_and(|cost| !(0.0..1e9).contains(&cost))
    {
        return Err(ApiError::bad_request("Tokens and cost cannot be negative"));
    }

    tx.execute(
        "UPDATE agent_run SET input_tokens = coalesce(?1, input_tokens), output_tokens = coalesce(?2, output_tokens), cost_usd = coalesce(?3, cost_usd) WHERE id = ?4",
        (patch.input_tokens, patch.output_tokens, patch.cost_usd, id),
    )?;

    if priced_here {
        if let Some(cost) = listed_cost(tx, row)? {
            let stored: Option<f64> = tx.query_row("SELECT cost_usd FROM agent_run WHERE id = ?1", [id], |row| row.get(0))?;
            let listed = match (stored, listed_before) {
                (None, _) => true,
                (Some(stored), Some(before)) => (stored - before).abs() < 1e-9,
                (Some(_), None) => false,
            };

            if listed {
                tx.execute("UPDATE agent_run SET cost_usd = ?1 WHERE id = ?2", (cost, id))?;
            }
        }
    }

    match patch.state {
        Some(AgentRunState::Queued | AgentRunState::Claimed) => return Err(ApiError::bad_request("A runner cannot put a run back in the queue")),
        Some(state) if state.is_finished() => finish(tx, id, state)?,
        Some(state) => set_state(tx, id, state)?,
        None => {}
    }

    announce(tx, id)?;

    Ok(load(tx, id)?.run)
}

/// Replaces what the run's thread is known to have committed. The runner sends the whole
/// picture each time; a run that has ended still takes it, like its branch.
pub fn put_changes(tx: &Tx, user: &AuthUser, id: Id, changes: &AgentRunChanges) -> ApiResult<AgentRun> {
    holder(tx, user, id)?;

    let is_commit = |sha: &str| (7..=64).contains(&sha.len()) && sha.chars().all(|character| character.is_ascii_hexdigit());

    if !is_commit(&changes.base) || !is_commit(&changes.head) || changes.commits.iter().any(|commit| !is_commit(&commit.sha)) {
        return Err(ApiError::bad_request("A commit is named by its hexadecimal id"));
    }

    if changes.patch.len() > MAX_PATCH_BYTES || changes.commits.len() > MAX_CHANGED_ITEMS || changes.files.len() > MAX_CHANGED_ITEMS {
        return Err(ApiError::bad_request("The changes are too large to show; send a shorter diff and say it was cut"));
    }

    let stored = AgentRunChanges { updated_at: tx.now.clone(), ..changes.clone() };

    tx.execute(
        "INSERT INTO agent_run_changes (run_id, body, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (run_id) DO UPDATE SET body = ?2, updated_at = ?3",
        (id, serde_json::to_string(&stored)?, &tx.now),
    )?;
    announce(tx, id)?;

    Ok(load(tx, id)?.run)
}

/// What the run's thread has committed, for anyone who can see the run.
pub fn changes(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<AgentRunChanges> {
    run_access(connection, user, id)?;

    let body: Option<String> = query_one(connection, "SELECT body FROM agent_run_changes WHERE run_id = ?1", [id], |row| row.get(0))?;

    body.and_then(|body| serde_json::from_str(&body).ok()).ok_or_else(|| ApiError::not_found("Changes"))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heartbeat {
    pub runner_id: String,
    pub name: String,
    #[serde(default)]
    pub kinds: Vec<AgentRunKind>,
    pub projects: Option<Vec<String>>,
    #[serde(default)]
    pub version: String,
    /// False for a runner with nobody at it; absent means there is someone (the desktop app).
    #[serde(default = "yes")]
    pub interactive: bool,
    /// Take only the runs sent to this runner by name.
    #[serde(default)]
    pub pinned_only: bool,
    /// The team's runner: it works on each run with its requester's own keys
    /// (`docs/runners.md`). Only an administrator's runner with nobody at it can be.
    #[serde(default)]
    pub shared: bool,
    /// The engines it runs. Absent, as from a runner from before engines: Claude Code with
    /// Anthropic.
    #[serde(default)]
    pub engines: Option<Vec<AnnouncedEngine>>,
}

/// An engine a runner announces: its id alone (with the engine's default provider), or with the
/// providers it can use there. Free text, so that a runner that knows an engine or provider this
/// server does not still announces itself: what the server does not know is dropped.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum AnnouncedEngine {
    Id(String),
    WithProviders {
        id: String,
        #[serde(default)]
        providers: Option<Vec<String>>,
    },
}

/// The `engine/provider` pairs announced that a run can ask for, each once. An engine on the
/// sign-in of the person at the runner (`AgentEngine::on_own_sign_in`) counts only from a
/// person's desktop app (`own_sign_in`): a runner nobody sits at, or the team's, has nobody's
/// sign-in to run it with, and is never handed one.
fn announced_pairs(engines: &[AnnouncedEngine], own_sign_in: bool) -> Vec<String> {
    let mut pairs: Vec<String> = Vec::new();

    for entry in engines {
        let (id, providers) = match entry {
            AnnouncedEngine::Id(id) => (id, None),
            AnnouncedEngine::WithProviders { id, providers } => (id, providers.as_ref()),
        };
        let Some(engine) = AgentEngine::parse(id.trim()).filter(|engine| own_sign_in || !engine.on_own_sign_in()) else { continue };
        let providers: Vec<AgentProvider> = match providers {
            Some(named) => named.iter().filter_map(|provider| AgentProvider::parse(provider.trim())).collect(),
            None => vec![engine.default_provider()],
        };

        for provider in providers.into_iter().filter(|provider| engine.works_with(*provider)) {
            let pair = pair_text((engine, provider));

            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }

    pairs
}

/// The model key of a run that asks for no provider: the requester's Anthropic key. A run's
/// own is its provider's (`AgentProvider::personal_key`).
pub const MODEL_KEY: &str = AgentProvider::Anthropic.personal_key();

/// Refuses work for a shared runner when the requester has not stored their key for the run's
/// provider: a shared runner has no model key of its own (docs/runners.md). Nor when it would not be
/// given theirs (`refuse_shared_key`).
fn require_model_key(tx: &Tx, user: &AuthUser, provider: AgentProvider) -> ApiResult<()> {
    refuse_shared_key(tx.app(), tx, user.confined, user.org, user.id)?;

    if personal_keys::has(tx, user.id, provider.personal_key())? {
        return Ok(());
    }

    Err(ApiError::conflict(no_model_key(provider)))
}

/// A person's model key serves all their organizations, so for a confined run it goes to a shared runner
/// only while they belong to no other than `org_id`, as they change it then (`orgs::refuse_shared`).
fn refuse_shared_key(app: &App, connection: &Connection, confined: bool, org_id: Id, user_id: Id) -> ApiResult<()> {
    if !confined || !orgs::belongs_elsewhere(connection, org_id, user_id)? {
        return Ok(());
    }

    // Where a password does not let them in, nobody is told to sign in with one.
    let closed = !sso::required::closed_to(app, connection, user_id, Some(org_id))?.is_empty();

    Err(ApiError::conflict(if closed { KEY_KEPT_HERE } else { KEY_KEPT }))
}

/// What a person is told when a shared runner cannot work on their run without their key.
fn no_model_key(provider: AgentProvider) -> String {
    format!("A shared runner works with your own model key; add your {} API key in Settings → My keys first", provider_name(provider))
}

/// A condition, for `claim`, that the requester of run `r` has stored the key of the run's
/// provider. The names come from `AgentProvider::personal_key`, never from a caller.
fn run_key_stored() -> String {
    let names: String = AgentProvider::ALL
        .iter()
        .map(|provider| format!(" WHEN '{}' THEN '{}'", provider.as_str(), provider.personal_key()))
        .collect();

    personal_keys::stored_condition("r.requested_by", &format!("(CASE coalesce(r.engine_provider, 'anthropic'){names} END)"))
}

fn yes() -> bool {
    true
}

fn runner_id(text: &str) -> ApiResult<&str> {
    let id = text.trim();

    if id.is_empty() || id.len() > 100 || id == SERVER_RUNNER || id.chars().any(|character| character.is_control() || character.is_whitespace()) {
        return Err(ApiError::bad_request("A runner id is 1 to 100 characters without spaces"));
    }

    Ok(id)
}

/// A runner saying it is there, and what it can do.
pub fn heartbeat(tx: &Tx, user: &AuthUser, beat: &Heartbeat) -> ApiResult<()> {
    user.require_agent_runs()?;
    let id = runner_id(&beat.runner_id)?;
    let name = optional(Some(&beat.name), "runner name", 120)?.unwrap_or_else(|| id.to_string());
    own_runner(tx, user, id)?;

    // A shared runner is handed other people's model keys (`AgentProvider::personal_key`), which
    // they store on their account and not in one organization: whoever runs such a runner, and
    // the address its model calls go to, could read every one. So only the instance's administrator runs one, not an
    // owner of the organization, who could otherwise collect the keys its members keep for runs
    // anywhere (docs/runners.md); or a runner whose own credential the administrator let take runs.
    if beat.shared && (beat.interactive || !runs_shared(user)) {
        return Err(ApiError::forbidden("Only an administrator's runner with nobody at it can be shared"));
    }

    if user.runner.is_some() && !beat.shared {
        return Err(ApiError::forbidden("A runner that signs in with a credential of its own is a shared one"));
    }

    let kinds: Vec<&str> = beat.kinds.iter().map(|kind| kind.as_str()).collect();
    // Replaced on every heartbeat: a runner that goes back to a version without engines runs
    // Claude Code with Anthropic again. A shared runner takes every pair it announces, each
    // with the requester's key for the run's provider (TEAM-34): `claim` checks it is stored.
    let engines = beat.engines.as_deref().map(|engines| json!(announced_pairs(engines, beat.interactive && !beat.shared)).to_string());

    tx.execute(
        "INSERT INTO agent_runner (id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared, org_id, engines) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (org_id, id) DO UPDATE SET name = ?2, kinds = ?4, projects = ?5, version = ?6, last_seen_at = ?7, interactive = ?8, pinned_only = ?9, shared = ?10, engines = ?12",
        (
            id,
            name,
            user.person(),
            json!(kinds).to_string(),
            beat.projects.as_ref().map(|projects| json!(projects).to_string()),
            beat.version.trim(),
            &tx.now,
            beat.interactive,
            beat.pinned_only,
            beat.shared,
            user.org,
            engines,
        ),
    )?;

    Ok(())
}

/// The project's repository, when exactly one is connected to it: the only one a run that names none
/// can mean.
fn only_repository(tx: &Tx, project_id: Id) -> ApiResult<Option<String>> {
    let connected = tx.app().project_repositories(tx, project_id)?;

    Ok(match connected.as_slice() {
        [only] => Some(only.full_name.clone()),
        _ => None,
    })
}

/// Sees to it that a run going to a runner nobody sits at names a repository, the only thing such a
/// runner works in (TEAM-227): one that names none gets the project's only one. An error when there is
/// none to give it.
fn name_a_repository(tx: &Tx, id: Id) -> ApiResult<()> {
    let row = load(tx, id)?;

    if row.run.repo.is_some() {
        return Ok(());
    }

    let repo = only_repository(tx, row.project_id)?.ok_or_else(|| ApiError::bad_request(CHOOSE_A_REPOSITORY))?;

    tx.execute("UPDATE agent_run SET repo = ?1 WHERE id = ?2", (&repo, id))?;

    add_event(tx, id, AgentEventKind::Status, &format!("Works in {repo}, the project's only repository"), None, None)?;

    Ok(())
}

/// Which queued runs without a repository are for a runner nobody sits at, as a condition on
/// `agent_run r` and its parameters: those of a project with one repository connected, which
/// `name_a_repository` gives them, and not what the server's own agent takes by itself. The others
/// wait, for the server or for somebody's computer, which finds the clone by the project.
fn without_a_repository(tx: &Tx, org_id: Id) -> ApiResult<(String, Vec<SqlValue>)> {
    let waiting: Vec<Id> = query_all(
        tx,
        "SELECT DISTINCT r.project_id FROM agent_run r JOIN project p ON p.id = r.project_id
         WHERE r.state = 'queued' AND r.repo IS NULL AND r.issue_id IS NOT NULL AND p.org_id = ?1",
        [org_id],
        |row| row.get(0),
    )?;
    let mut named = Vec::new();

    for project_id in waiting {
        if only_repository(tx, project_id)?.is_some() {
            named.push(project_id);
        }
    }

    if named.is_empty() {
        return Ok(("r.repo IS NOT NULL".to_string(), Vec::new()));
    }

    let settings = settings::load(tx.app(), tx, org_id, false, Utc::now())?;
    let by_the_server: Vec<AgentRunKind> =
        settings.server_kinds.iter().copied().filter(|kind| settings::refusal_for(&settings, *kind).is_none()).collect();
    let mut condition = format!("(r.repo IS NOT NULL OR (r.project_id IN ({})", placeholders(named.len()));
    let mut params: Vec<SqlValue> = named.into_iter().map(SqlValue::Integer).collect();

    if !by_the_server.is_empty() {
        condition.push_str(&format!(
            " AND NOT (r.on_runner IS NULL AND r.engine = 'claude-code' AND r.engine_provider IS NULL AND r.kind IN ({}))",
            placeholders(by_the_server.len())
        ));
        params.extend(by_the_server.into_iter().map(|kind| SqlValue::Text(kind.as_str().to_string())));
    }

    condition.push_str("))");

    Ok((condition, params))
}

/// The name of the runner a run of this kind in this project, for this engine and provider, may
/// be sent to by name, and whether it is somebody's computer. That takes such work from its owner
/// only; a service from anyone who may start the run.
fn pinnable(
    tx: &Tx,
    user: &AuthUser,
    runner: &str,
    kind: AgentRunKind,
    project_key: &str,
    wanted: (AgentEngine, AgentProvider),
) -> ApiResult<(String, bool)> {
    type Found = (Option<Id>, String, String, Option<String>, bool, bool, Option<String>, bool);
    let found: Option<Found> = query_one(
        tx,
        &format!("SELECT user_id, name, kinds, projects, interactive, shared, engines, {GONE} FROM agent_runner n WHERE id = ?1 AND org_id = ?2"),
        (runner, user.org),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?)),
    )?;
    let Some((owner, name, kinds, projects, interactive, shared, engines, gone)) = found else {
        return Err(ApiError::bad_request("That runner has not connected to this server"));
    };

    if gone {
        return Err(ApiError::bad_request("The credential of that runner was revoked, so it takes no more work: choose another runner"));
    }

    if interactive && owner != Some(user.id) {
        return Err(ApiError::forbidden("That runner is somebody's computer; only its owner sends work to it by name"));
    }

    let kinds: Vec<String> = serde_json::from_str(&kinds).unwrap_or_default();
    let projects: Option<Vec<String>> = projects.and_then(|projects| serde_json::from_str(&projects).ok());

    if !kinds.iter().any(|taken| taken == kind.as_str()) {
        return Err(ApiError::bad_request("That runner does not take runs of this kind"));
    }

    if projects.is_some_and(|projects| !projects.iter().any(|key| key.trim().eq_ignore_ascii_case(project_key))) {
        return Err(ApiError::bad_request("That runner does not work for this project"));
    }

    require_engine(&stored_pairs(engines), wanted)?;
    require_sign_in_runner(wanted, interactive, shared)?;

    // After the engine: a runner that cannot run the pair at all is no reason to add a key.
    if shared {
        require_model_key(tx, user, wanted.1)?;
    }

    Ok((name, interactive))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claim {
    pub runner_id: String,
    pub kinds: Vec<AgentRunKind>,
    pub projects: Option<Vec<String>>,
    /// Claim this run and no other.
    pub run_id: Option<Id>,
}

/// Whether the caller may run a shared runner for agent runs: the instance's administrator, or a runner
/// whose own credential they let take such runs (`AuthUser::require_agent_runs`).
fn runs_shared(user: &AuthUser) -> bool {
    user.is_operator() || user.runner.as_ref().is_some_and(|runner| runner.agent_runs)
}

/// The name of the caller's runner with this id; none when it has not announced itself. A runner's id is
/// its organization's: another organization's runner of the same id is another runner.
fn own_runner(tx: &Tx, user: &AuthUser, runner: &str) -> ApiResult<Option<String>> {
    runner_credentials::check_runner_id(tx, user, runner)?;
    let owner: Option<(Option<Id>, String)> =
        query_one(tx, "SELECT user_id, name FROM agent_runner WHERE id = ?1 AND org_id = ?2", (runner, user.org), |row| Ok((row.get(0)?, row.get(1)?)))?;

    match owner {
        Some((owner, _)) if owner != user.person() => Err(ApiError::conflict("That runner id belongs to somebody else's runner")),
        other => Ok(other.map(|(_, name)| name)),
    }
}

/// Hands the oldest queued run that fits to this runner, or the one it names. A run is
/// offered to its requester's own runners, or to anyone who can see the project when it is
/// shared. Transactions are serialised, so two runners never get the same run.
pub fn claim(tx: &Tx, user: &AuthUser, wanted: &Claim) -> ApiResult<Option<Id>> {
    user.require_agent_runs()?;
    let runner = runner_id(&wanted.runner_id)?;
    let owner = own_runner(tx, user, runner)?;

    // One with a credential of its own announces itself as shared first (`heartbeat`): it is given
    // nothing as somebody's own runner.
    if wanted.kinds.is_empty() || (user.runner.is_some() && owner.is_none()) {
        return Ok(None);
    }

    // A runner announced as shared stops being shared once its person no longer administers the
    // instance: it would be handed other people's keys.
    tx.execute(
        "UPDATE agent_runner SET last_seen_at = ?1, shared = shared AND ?4 WHERE id = ?2 AND org_id = ?3",
        (&tx.now, runner, user.org, runs_shared(user)),
    )?;

    let (pinned_only, shared, engines, interactive): (bool, bool, Option<String>, bool) = query_one(
        tx,
        "SELECT pinned_only, shared, engines, interactive FROM agent_runner WHERE id = ?1 AND org_id = ?2",
        (runner, user.org),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?
    .unwrap_or((false, false, None, true));
    // What it announced with its last heartbeat; one that never sent one runs Claude Code.
    let pairs = stored_pairs(engines);

    if pairs.is_empty() {
        return Ok(None);
    }

    let (visible, mut params) = visible_projects(user, "r.project_id");
    // Sent to this runner by name; or to nobody, and then its requester's own or one marked
    // as shared. The team's runner takes anyone's.
    let offered = match (pinned_only, shared) {
        (true, _) => "r.on_runner = ?",
        (false, true) => "(r.on_runner = ? OR r.on_runner IS NULL)",
        (false, false) => "(r.on_runner = ? OR (r.on_runner IS NULL AND (r.requested_by = ? OR r.shared = 1)))",
    };
    // A project's run is the server's: no runner takes one.
    let mut conditions = vec![
        visible,
        "r.state = 'queued'".to_string(),
        "r.issue_id IS NOT NULL".to_string(),
        crate::verification::EXTERNAL.to_string(),
        offered.to_string(),
        format!("r.kind IN ({})", placeholders(wanted.kinds.len())),
        // A run of somebody who has left the organization, or is switched off there, waits for
        // nobody: no runner works on it in their name, and no shared one with their key. Nor on one
        // of somebody the instance's administrator suspended, until they are restored.
        "r.requested_by IN (SELECT m.user_id FROM org_member m JOIN user u ON u.id = m.user_id WHERE m.org_id = p.org_id AND m.active = 1 AND u.active = 1)".to_string(),
        // The same once the organization's identity provider, which let them in to ask for it, is gone.
        sso::still_lets_in(tx.app(), "r", "asked_confined"),
    ];
    params.push(SqlValue::Text(runner.to_string()));

    if !pinned_only && !shared {
        params.push(SqlValue::Integer(user.id));
    }

    if shared {
        // It has no model key of its own: a run whose requester has stored none for the run's
        // provider waits for another runner, or for the key.
        conditions.push(run_key_stored());
    }

    params.extend(wanted.kinds.iter().map(|kind| SqlValue::Text(kind.as_str().to_string())));
    // Only a run whose engine it runs, with the provider the run asked for.
    conditions.push(format!("(r.engine || '/' || coalesce(r.engine_provider, 'anthropic')) IN ({})", placeholders(pairs.len())));
    params.extend(pairs.into_iter().map(SqlValue::Text));

    // A run on its requester's own sign-in only on their own desktop app: not on another person's
    // computer, even when the run lets anyone's runner take it, and never on a runner nobody sits at.
    if interactive && !shared {
        conditions.push(format!("(r.engine NOT IN {SIGN_IN_ENGINES} OR r.requested_by = ?)"));
        params.push(SqlValue::Integer(user.id));
    } else {
        conditions.push(format!("r.engine NOT IN {SIGN_IN_ENGINES}"));
    }

    if !interactive {
        let (condition, projects) = without_a_repository(tx, user.org)?;

        conditions.push(condition);
        params.extend(projects);
    }

    if let Some(projects) = wanted.projects.as_ref().filter(|projects| !projects.is_empty()) {
        conditions.push(format!("p.key COLLATE NOCASE IN ({})", placeholders(projects.len())));
        params.extend(projects.iter().map(|key| SqlValue::Text(key.trim().to_string())));
    }

    if let Some(run_id) = wanted.run_id {
        conditions.push("r.id = ?".to_string());
        params.push(SqlValue::Integer(run_id));
    }

    let Some(row) = rows(tx, &format!("WHERE {} ORDER BY r.on_runner IS NULL, r.id LIMIT 1", conditions.join(" AND ")), params)?.pop() else {
        return Ok(None);
    };
    let name = owner.unwrap_or_else(|| runner.to_string());

    hold(tx, row.run.id, runner, &name, Some(user))?;
    name_the_model(tx, &row)?;

    if !interactive {
        name_a_repository(tx, row.run.id)?;
    }

    Ok(Some(row.run.id))
}

/// Tells a run a runner has just taken the model it runs on, when it named none and its engine
/// would otherwise pick one and say nothing ([`run_defaults::unnamed_model`], TEAM-111). Only on a
/// claim: a run its own runner started at once is the runner's to describe.
fn name_the_model(tx: &Tx, row: &RunRow) -> ApiResult<()> {
    let engine = row.run.engine;
    let provider = row.engine_provider.unwrap_or_else(|| engine.default_provider());
    let Some(model) = run_defaults::unnamed_model(tx, orgs::project_org(tx, row.project_id)?, engine, provider)? else { return Ok(()) };

    tx.execute("UPDATE agent_run SET model = ?1 WHERE id = ?2 AND (model IS NULL OR trim(model) = '')", (model, row.run.id))?;

    Ok(())
}

/// What a run of Codex with an OpenAI key cost, from its token totals and OpenAI's price list,
/// where its runner says only the tokens: Codex reports no price (TEAM-111). An estimate: the
/// totals are priced as one at the model's base prices, since Codex reports only the session's
/// running total (no request's long-prompt rate, above 272K tokens, is known), and every input
/// token at the full price, since the runner does not pass on how many were read from OpenAI's
/// cache. None for another engine or provider, or a model without prices.
fn listed_cost(tx: &Tx, row: &RunRow) -> ApiResult<Option<f64>> {
    let provider = row.engine_provider.unwrap_or_else(|| row.run.engine.default_provider());

    if (row.run.engine, provider) != (AgentEngine::Codex, AgentProvider::OpenAi) {
        return Ok(None);
    }

    let (model, input, output): (Option<String>, Option<i64>, Option<i64>) =
        tx.query_row("SELECT model, input_tokens, output_tokens FROM agent_run WHERE id = ?1", [row.run.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let Some(prices) = model.as_deref().and_then(|model| providers::provider(provider).model(model)).map(|known| known.prices) else { return Ok(None) };

    Ok(Some((input.unwrap_or(0) as f64 * prices.input + output.unwrap_or(0) as f64 * prices.output) / 1_000_000.0))
}

/// The runner holding a run, as far as what it is given goes: the team's (`shared`), one with
/// a person at it (`interactive`), and whose it is.
struct Holder {
    shared: bool,
    interactive: bool,
    owner: Option<Id>,
}

fn holder_of(connection: &Connection, id: Id) -> ApiResult<Option<Holder>> {
    query_one(
        connection,
        "SELECT n.shared, n.interactive, r.runner_user_id FROM agent_run r
         JOIN agent_runner n ON n.id = r.runner_id AND n.org_id = (SELECT p.org_id FROM project p WHERE p.id = r.project_id) WHERE r.id = ?1",
        [id],
        |row| Ok(Holder { shared: row.get(0)?, interactive: row.get(1)?, owner: row.get(2)? }),
    )
}

const NOT_LINKED: &str = "This run is on your own runner, which works on GitHub as you, but your GitHub account is not linked; link it in Settings → Profile, then start the run again";
const KEY_KEPT: &str = "You signed in through your organization, and a shared runner does not get your own model key that way; sign in with a password, or use your own computer";
const KEY_KEPT_HERE: &str = "This organization lets you in only with a company account, and a shared runner does not get your own model key that way, as it serves your other organizations too; use your own computer";
const CHOOSE_A_REPOSITORY: &str =
    "That runner works only in a repository the run names, and this project does not have exactly one connected: choose the repository";
const NO_REPOSITORY: &str =
    "This run names no repository, and only the requester's own runner works without one; nothing can be given to this runner for git";

/// What the runner holding a run gets for it (`docs/runners.md`), on a runner nobody sits at:
/// git access (`git_access`), and on a shared runner the requester's model key for the run's
/// provider and no other (`model_key`). None for somebody's computer, which works with that
/// person's own sign-ins. This is the one place keys leave the server. It may ask GitHub, so
/// it is never called inside a write. An error means the runner can get nothing to work on
/// the run with: the caller ends the run (`refuse`).
pub fn credentials(app: &App, id: Id) -> ApiResult<Option<Value>> {
    let (row, holder) = app.read(|connection| Ok((load(connection, id)?, holder_of(connection, id)?)))?;
    // A run queued before the instance's administrator turned the organization's AI off goes to no
    // runner, a person's own included: it ends, saying why.
    app.read(|connection| hub_app::services::limits::refuse_if_ai_off(connection, hub_app::services::orgs::project_org(connection, row.project_id)?))?;
    let Some(holder) = holder.filter(|holder| !holder.interactive) else { return Ok(None) };
    let mut keys = serde_json::Map::new();

    if holder.shared {
        keys.extend(model_key(app, &row)?);
    }

    keys.extend(git_access(app, &row, &holder)?);

    Ok(Some(Value::Object(keys)))
}

/// The requester's key for the run's provider, for the shared runner holding the run:
/// `modelKey: { provider, apiKey, baseUrl? }`, `baseUrl` where the run's engine reaches that
/// provider when it is not the engine's default (`AgentEngine::base_url`). For Anthropic also
/// `anthropicApiKey`, which runners from before TEAM-34 read. Another provider's key is never
/// sent. Without the key, an error that says where to set it: the run cannot be worked on; nor can a
/// confined one whose requester's key is not this organization's alone (`refuse_shared_key`).
fn model_key(app: &App, row: &RunRow) -> ApiResult<serde_json::Map<String, Value>> {
    let (engine, provider) = row.engine();
    let value = app
        .read(|connection| {
            refuse_shared_key(app, connection, row.confined, orgs::project_org(connection, row.project_id)?, row.run.requested_by)?;

            personal_keys::reveal(app, connection, row.run.requested_by, provider.personal_key())
        })?
        .ok_or_else(|| ApiError::conflict(no_model_key(provider)))?;
    let mut keys = serde_json::Map::new();

    if provider == AgentProvider::Anthropic {
        keys.insert("anthropicApiKey".to_string(), Value::String(value.clone()));
    }

    let mut model = json!({ "provider": provider.as_str(), "apiKey": value });

    if let Some(url) = engine.base_url(provider) {
        model["baseUrl"] = json!(url);
    }

    keys.insert("modelKey".to_string(), model);

    Ok(keys)
}

/// A fresh git token for the runner holding a run, for a run that outlasts the one it claimed
/// with or a runner that restarted (`githubToken`, `githubTokenExpiresAt`, `gitBase`, `commitAuthor`).
pub fn renewed_git_token(app: &App, id: Id) -> ApiResult<Value> {
    let (row, holder) = app.read(|connection| Ok((load(connection, id)?, holder_of(connection, id)?)))?;
    let Some(holder) = holder.filter(|holder| !holder.interactive) else {
        return Err(ApiError::conflict(
            "No GitHub token can be given for this run: its runner is somebody's computer, which uses their own git sign-in",
        ));
    };

    git_access(app, &row, &holder).map(Value::Object)
}

/// `githubToken` for a run, `gitBase`, where its repository is cloned from, and `commitAuthor`. On the
/// requester's own runner that is not shared, their own GitHub token (`App::user_token`), so
/// what the agent pushes is theirs; on any other runner, and for a confined run, a token that
/// reaches only the run's repository (`App::repository_token`): the requester's token never reaches
/// somebody else's machine, nor whoever signs people in to one organization, which their GitHub
/// account is not limited to. Either may expire (`githubTokenExpiresAt`) and is renewed through
/// `renewed_git_token`. There is no other key: without one of these the runner gets nothing,
/// and the error says why.
fn git_access(app: &App, row: &RunRow, holder: &Holder) -> ApiResult<serde_json::Map<String, Value>> {
    let mut keys = serde_json::Map::new();
    let (token, expires_at) = if !holder.shared && holder.owner == Some(row.run.requested_by) && !row.confined {
        let token = app.user_token(row.run.requested_by)?.ok_or_else(|| ApiError::conflict(NOT_LINKED))?;

        (token.token, token.expires_at)
    } else {
        let repo = row.run.repo.as_deref().map(str::trim).filter(|repo| !repo.is_empty()).ok_or_else(|| ApiError::conflict(NO_REPOSITORY))?;
        let token = app.repository_token(row.project_id, repo)?.ok_or_else(|| {
            ApiError::conflict(format!(
                "No GitHub App installation reaches {repo} in this project, so the runner gets no git access for this run; connect the repository through the GitHub App, then start the run again"
            ))
        })?;

        (token.token, Some(token.expires_at))
    };

    keys.insert("githubToken".to_string(), Value::String(token));

    if let Some(at) = expires_at {
        keys.insert("githubTokenExpiresAt".to_string(), Value::String(at));
    }

    // Where the run's repository is cloned from: the runner is not set up with it.
    match app.git_base(row.project_id) {
        Ok(Some(base)) => {
            keys.insert("gitBase".to_string(), Value::String(base));
        }
        Ok(None) => {}
        Err(error) => tracing::warn!("no git address for run {}: {}", row.run.id, error.message),
    }

    keys.insert("commitAuthor".to_string(), app.read(|connection| commit_author(app, connection, row))?);

    Ok(keys)
}

/// Whose name the run's commits carry: the person who requested it. The address is the one of the
/// code host account they linked, or else one of this server's that no mail reaches; never the address
/// of their account here, which the history of a repository would show to everybody who reads it. A
/// confined run's requester is not named by their GitHub account: it is not that organization's.
fn commit_author(app: &App, connection: &Connection, row: &RunRow) -> ApiResult<Value> {
    let person = row.run.requested_by;
    let name: String = query_one(connection, "SELECT name FROM user WHERE id = ?1", [person], |row| row.get(0))?.unwrap_or_default();
    let linked = if row.confined { None } else { app.commit_email(connection, person)? };
    let email = linked.unwrap_or_else(|| format!("{person}@users.noreply.{}", host_of(&app.config.base_url)));

    Ok(json!({ "name": name, "email": email }))
}

/// Ends a run its runner was just handed and can get nothing to work on with: left claimed it
/// would come back to the same runner on every claim and block its queue.
pub fn refuse(tx: &Tx, id: Id, why: &str) -> ApiResult<()> {
    tx.execute("UPDATE agent_run SET summary = ?1 WHERE id = ?2", (why, id))?;
    add_event(tx, id, AgentEventKind::Error, why, None, None)?;
    finish(tx, id, AgentRunState::Failed)?;

    announce(tx, id)
}

/// The person who requested a run, when that is the caller and a runner of their own holds it
/// while it is for issue `issue_id` and not over (`Module::run_requester`): what is done for the
/// run in their name, such as opening its pull request, is done with their own GitHub account.
/// The same rule as `git_access`: whoever holds somebody else's run (a shared run, or one sent to
/// their runner) never acts as its requester, and gets `None`. Confined when the run or the caller is.
pub fn requester(connection: &Connection, caller: &AuthUser, id: Id, issue_id: Id) -> ApiResult<Option<RunRequester>> {
    let held_for_caller =
        query_one(connection, "SELECT requested_by, runner_user_id, issue_id, state, runner_id, confined FROM agent_run WHERE id = ?1", [id], |row| {
            let (requested_by, runner_user, issue, state, runner): (Id, Option<Id>, Option<Id>, String, Option<String>) =
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?);
            let held = requested_by == caller.id
                && runner_user == Some(caller.id)
                && issue == Some(issue_id)
                && runner.as_deref().is_some_and(|runner| runner != SERVER_RUNNER)
                && AgentRunState::parse(&state).is_some_and(|state| state != AgentRunState::Queued && !state.is_finished());

            Ok(held.then_some(RunRequester { user_id: requested_by, confined: row.get::<_, bool>(5)? || caller.confined }))
        })?;

    Ok(held_for_caller.flatten())
}

/// Whether the runner that calls, with a credential of its own, holds run `id`, for issue `issue_id` and
/// in `repo`, while the run is not over (`Module::holds_run`): what it does for the run it does as the App.
pub fn holds_for_issue(connection: &Connection, caller: &AuthUser, id: Id, issue_id: Id, repo: &str) -> ApiResult<bool> {
    let (row, _) = run_access(connection, caller, id)?;
    let in_repo = row.run.repo.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(repo));

    Ok(caller.runner.is_some() && row.issue_id == Some(issue_id) && in_repo && !row.run.state.is_finished())
}

/// Marks a queued run as taken by a runner of `user`, none for the server's. A run of their own is
/// confined with them; a runner with a credential of its own is nobody's.
pub fn hold(tx: &Tx, id: Id, runner: &str, name: &str, user: Option<&AuthUser>) -> ApiResult<()> {
    if user.is_some() && crate::verification::request(tx, id)?.is_some() {
        return Err(ApiError::conflict("Only the server can verify repository files for this run"));
    }
    let person = user.and_then(AuthUser::person);
    tx.execute(
        "UPDATE agent_run SET state = 'claimed', runner_id = ?1, runner_name = ?2, runner_user_id = ?3, runner_seen_at = ?4, confined = confined OR (?6 AND requested_by = ?3) WHERE id = ?5",
        (runner, name, person, &tx.now, id, person.is_some() && user.is_some_and(|user| user.confined)),
    )?;

    // A runner asks no provider of the server's (`provider`), and its engine uses the provider the
    // run asked for (`engine_provider`, which stays): no model of another provider, such as one the
    // server started the run with before it went back to the queue, or one the person picked when
    // the organization was on another provider.
    if runner != SERVER_RUNNER {
        let (model, engine, asked): (Option<String>, String, Option<String>) =
            tx.query_row("SELECT model, engine, engine_provider FROM agent_run WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let engine = AgentEngine::parse(&engine).unwrap_or(AgentEngine::DEFAULT);
        let provider = asked.as_deref().and_then(AgentProvider::parse).unwrap_or_else(|| engine.default_provider());
        let foreign = model.as_deref().is_some_and(|model| !model_of(model, provider));

        tx.execute("UPDATE agent_run SET model = CASE WHEN ?1 THEN NULL ELSE model END, provider = NULL WHERE id = ?2", (foreign, id))?;
    }

    add_event(tx, id, AgentEventKind::Status, &format!("Taken by {name}"), None, None)?;

    announce(tx, id)
}

/// Whether a model id can be `provider`'s, as far as it can be told without a catalog: OpenRouter's
/// models are not listed here, but their ids are always `vendor/model`, and no other provider's
/// ever holds a slash; a model another provider lists is that one's.
pub(crate) fn model_of(model: &str, provider: AgentProvider) -> bool {
    if provider == AgentProvider::OpenRouter {
        return model.contains('/');
    }

    !model.contains('/') && !PROVIDERS.iter().any(|other| other.id != provider && other.model(model).is_some())
}

/// The engines and providers of stored `engine/provider` pairs, each engine once.
fn runner_engines(pairs: &[String]) -> Vec<AgentRunnerEngine> {
    let mut engines: Vec<AgentRunnerEngine> = Vec::new();

    for pair in pairs {
        let Some((engine, provider)) = pair.split_once('/') else { continue };
        let (Some(engine), Some(provider)) = (AgentEngine::parse(engine), AgentProvider::parse(provider)) else { continue };

        match engines.iter_mut().find(|known| known.engine == engine) {
            Some(known) => known.providers.push(provider),
            None => engines.push(AgentRunnerEngine { engine, providers: vec![provider] }),
        }
    }

    engines
}

/// The runners as the list every module contributes to shows them (`docs/runners.md`), each
/// with the runs it holds in projects the viewer may see.
pub fn known(connection: &Connection, user: &AuthUser, now: DateTime<Utc>) -> ApiResult<Vec<hub_core::runners::Runner>> {
    use hub_core::runners::{Runner, RunnerActive, RunnerWork};

    let (visible, params) = visible_projects(user, "r.project_id");
    let held = rows(
        connection,
        &format!("WHERE {visible} AND r.state IN ('claimed', 'running', 'waiting') AND r.runner_id IS NOT NULL ORDER BY r.id"),
        params,
    )?;

    Ok(runners(connection, user, now)?
        .into_iter()
        .map(|runner| {
            let active = held
                .iter()
                .filter(|row| row.run.runner_id.as_deref() == Some(runner.id.as_str()))
                .map(|row| match &row.run.issue_key {
                    Some(key) => RunnerActive { title: format!("{key} · {}", row.run.issue_summary), href: orgs::issue_path(key, user.org) },
                    None => RunnerActive { title: format!("{} · {}", row.run.project_key, row.run.kind.as_str()), href: "/agents".to_string() },
                })
                .collect();

            Runner {
                work: vec![RunnerWork {
                    module: crate::catalog::OWN_MODULE.to_string(),
                    what: runner.kinds.iter().map(|kind| kind.as_str().to_string()).collect(),
                    projects: runner.projects,
                    pinned_only: runner.pinned_only,
                    online: runner.online,
                    last_seen_at: runner.last_seen_at.clone(),
                    active,
                    // What its last heartbeat announced (TEAM-39: the Runners page shows it).
                    engines: runner
                        .engines
                        .iter()
                        .flat_map(|entry| entry.providers.iter().map(move |provider| pair_text((entry.engine, *provider))))
                        .collect(),
                    codex_limited_until: None,
                }],
                id: runner.id,
                name: runner.name,
                user_id: runner.user_id,
                interactive: runner.interactive,
                shared: runner.shared,
                online: runner.online,
                last_seen_at: runner.last_seen_at,
                version: Some(runner.version).filter(|version| !version.is_empty()),
            }
        })
        .collect())
}

fn requeue(tx: &Tx, id: Id, why: &str) -> ApiResult<()> {
    let cancelled: bool = tx.query_row("SELECT cancel_requested FROM agent_run WHERE id = ?1", [id], |row| row.get(0))?;

    add_event(tx, id, AgentEventKind::Status, why, None, None)?;
    tx.execute("UPDATE agent_run SET runner_id = NULL, runner_name = NULL, runner_user_id = NULL, runner_seen_at = NULL WHERE id = ?1", [id])?;

    if cancelled {
        finish(tx, id, AgentRunState::Cancelled)?;
    } else {
        set_state(tx, id, AgentRunState::Queued)?;
    }

    announce(tx, id)
}

/// Settles the runs of runners that are gone for good (`runner_credentials::GONE`, TEAM-230). One sent to
/// such a runner by name ends with the reason, whether it waits for the runner or for a person's answer,
/// which would reach nobody: whom to send it to instead is its requester's choice. One the runner took from
/// the queue goes back there, unless it waits for a person: it does once it has the answer.
fn settle_gone(tx: &Tx) -> ApiResult<usize> {
    let left: Vec<(Id, Option<String>, bool)> = query_all(
        tx,
        &format!(
            "SELECT r.id, CASE WHEN r.on_runner IS NOT NULL THEN coalesce(r.on_runner_name, n.name) END, r.cancel_requested
             FROM agent_run r JOIN project p ON p.id = r.project_id JOIN agent_runner n ON n.org_id = p.org_id AND n.id = coalesce(r.on_runner, r.runner_id)
             WHERE r.state NOT IN ('succeeded', 'failed', 'cancelled') AND {GONE}
               AND (r.on_runner IS NOT NULL OR r.state IN ('claimed', 'running') OR r.cancel_requested) ORDER BY r.id"
        ),
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;

    for (id, sent_to, cancelled) in &left {
        match sent_to {
            Some(name) if !cancelled => {
                refuse(tx, *id, &format!("The credential of the runner {name} was revoked, so it takes no more work: start the run again on another runner"))?
            }
            _ => requeue(tx, *id, "The credential of the runner was revoked; the run is queued again")?,
        }
    }

    Ok(left.len())
}

/// Runs whose runner has not been heard from for ten minutes, neither on the run nor with a
/// heartbeat, go back to the queue for another runner; so do, at once, those of a runner that will
/// never be heard from ([`settle_gone`]). `now` is a parameter so that tests need not wait.
pub fn requeue_stale(tx: &Tx, now: DateTime<Utc>) -> ApiResult<usize> {
    let gone = settle_gone(tx)?;
    let cutoff = iso(now - Duration::minutes(STALE_AFTER_MINUTES));
    let stale: Vec<Id> = query_all(
        tx,
        // A runner heard from for another organization now is not keeping this run alive.
        "SELECT r.id FROM agent_run r LEFT JOIN agent_runner n ON n.id = r.runner_id AND n.org_id = (SELECT org_id FROM project WHERE id = r.project_id)
         WHERE r.state IN ('claimed', 'running') AND r.runner_id IS NOT NULL AND r.runner_id != ?1
           AND max(coalesce(r.runner_seen_at, ''), coalesce(n.last_seen_at, '')) < ?2",
        (SERVER_RUNNER, cutoff),
        |row| row.get(0),
    )?;

    for id in &stale {
        requeue(tx, *id, "The runner stopped answering; the run is queued again")?;
    }

    Ok(gone + stale.len())
}

/// Runs the server was carrying out when it stopped start over.
pub fn requeue_interrupted(tx: &Tx) -> ApiResult<usize> {
    let interrupted: Vec<Id> =
        query_all(tx, "SELECT id FROM agent_run WHERE state IN ('claimed', 'running') AND runner_id = ?1", [SERVER_RUNNER], |row| row.get(0))?;

    for id in &interrupted {
        requeue(tx, *id, "The server restarted; the run is queued again")?;
    }

    Ok(interrupted.len())
}

/// A run the server was carrying out when its organization became one that can only be read
/// (`org_deletion::is_frozen`) starts over once the organization works again.
pub fn requeue_frozen(tx: &Tx, id: Id) -> ApiResult<()> {
    requeue(tx, id, "The organization can only be read now; the run is queued again")
}

/// A run the server was carrying out when whoever asked for it was suspended
/// (`services::accounts`) starts over once they are restored.
pub fn requeue_suspended(tx: &Tx, id: Id) -> ApiResult<()> {
    requeue(tx, id, "The account of whoever asked for this run is suspended; the run is queued again")
}

/// The caller's own runners, and other people's that are online (those can take shared runs):
/// those working for the caller's organization, and none that is gone for good.
pub fn runners(connection: &Connection, user: &AuthUser, now: DateTime<Utc>) -> ApiResult<Vec<AgentRunner>> {
    let online_since = iso(now - Duration::seconds(ONLINE_FOR_SECONDS));
    let all = query_all(
        connection,
        &format!("SELECT id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared, engines FROM agent_runner n WHERE org_id = ?1 AND NOT {GONE} ORDER BY last_seen_at DESC"),
        [user.org],
        |row| {
            let kinds: String = row.get(3)?;
            let projects: Option<String> = row.get(4)?;
            let last_seen_at: String = row.get(6)?;

            Ok(AgentRunner {
                id: row.get(0)?,
                name: row.get(1)?,
                user_id: row.get(2)?,
                kinds: serde_json::from_str::<Vec<String>>(&kinds).unwrap_or_default().iter().filter_map(|kind| AgentRunKind::parse(kind)).collect(),
                projects: projects.and_then(|projects| serde_json::from_str(&projects).ok()),
                version: row.get(5)?,
                online: last_seen_at >= online_since,
                last_seen_at,
                interactive: row.get(7)?,
                pinned_only: row.get(8)?,
                shared: row.get(9)?,
                engines: runner_engines(&stored_pairs(row.get(10)?)),
            })
        },
    )?;

    Ok(all.into_iter().filter(|runner| runner.user_id == Some(user.id) || runner.online).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sql_lists_of_engines_on_ones_own_sign_in_are_the_engines_that_are() {
        let engines: Vec<String> = AgentEngine::ALL.iter().filter(|engine| engine.on_own_sign_in()).map(|engine| format!("'{}'", engine.as_str())).collect();
        let listed = format!("({})", engines.join(", "));

        assert_eq!(SIGN_IN_ENGINES, listed);
        assert!(SELECT.contains(&format!("r.engine NOT IN {listed}")), "SELECT spells the list out");
    }

    #[test]
    fn an_engine_on_ones_own_sign_in_counts_only_from_a_persons_desktop_app() {
        let announced = [AnnouncedEngine::Id("codex".into()), AnnouncedEngine::Id("codex-login".into())];

        assert_eq!(announced_pairs(&announced, true), vec!["codex/openai".to_string(), "codex-login/openai".to_string()]);
        assert_eq!(announced_pairs(&announced, false), vec!["codex/openai".to_string()]);
        assert!(require_sign_in_runner((AgentEngine::CodexLogin, AgentProvider::OpenAi), true, false).is_ok());
        assert!(require_sign_in_runner((AgentEngine::CodexLogin, AgentProvider::OpenAi), false, false).is_err());
        assert!(require_sign_in_runner((AgentEngine::CodexLogin, AgentProvider::OpenAi), true, true).is_err());
        assert!(require_sign_in_runner((AgentEngine::Codex, AgentProvider::OpenAi), false, true).is_ok());
    }
}
