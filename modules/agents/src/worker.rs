//! The server as a runner, for runs that need no repository: it reads the issue, asks the
//! model, and turns what the model says into run events and proposals. It has no way to
//! change anything else. Model calls block for a long time, so this lives on threads of its
//! own, never on the worker pool.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::Utc;
use hub_app::db::query_all;
use hub_app::services::org_deletion::{self, WORKING_ORGS};
use hub_app::services::{accounts, limits, orgs, search};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::text::truncate;
use hub_core::Id;
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Value};

use crate::builtin;
use crate::model::{self, ReadTool};
use crate::proposals;
use crate::providers::{self, openrouter, Message, Model, ModelClient, ReplyPart, Stop, UserPart};
use crate::runs::{self, RunPatch, RunRow, AI_LABEL, SERVER_RUNNER};
use crate::settings::{self, OrgSetup, ServerSetup};
use crate::types::{AgentEventKind, AgentRunKind, AgentRunState};

const SERVER_NAME: &str = "Server";
/// How many issues `find_similar_issues` answers with, unless the model asks for another number.
const SIMILAR_ISSUES: i64 = 10;
const MAX_SIMILAR_ISSUES: i64 = 20;
/// How many issues like a description a run that turns it into issues is given to begin with.
const CANDIDATES: i64 = 15;
/// The most issues a run may name as already covering what it was asked for.
const MAX_DUPLICATES: usize = 20;
/// How much of an issue the model reads when it looks at one: enough to judge what it covers.
const READ_DESCRIPTION: usize = 4000;
const READ_COMMENTS: usize = 3;
const READ_COMMENT: usize = 1000;
const IDLE: Duration = Duration::from_secs(2);
const SWEEP_EVERY: Duration = Duration::from_secs(30);

fn actor() -> Actor {
    Actor::system(AI_LABEL)
}

fn status(app: &App, id: Id, kind: AgentEventKind, text: &str) -> ApiResult<()> {
    app.write(actor(), |tx| {
        runs::add_event(tx, id, kind, text, None, None)?;

        runs::announce(tx, id)
    })
}

/// The organizations the server is carrying out a run for, and when each was last served.
#[derive(Default)]
struct Turns {
    /// The run of each organization being carried out: at most one at a time.
    busy: HashMap<Id, Id>,
    /// The turn an organization was last served in; one never served has none.
    served: HashMap<Id, u64>,
    turn: u64,
}

/// Hands the server's runs out to its slots, in turn across organizations: of those with a
/// run the server may take now and none in progress, the one served least recently goes next
/// (the oldest run first among those never served), and within it the oldest run. A long run
/// of one organization then holds up nobody else's. Who was served is kept in memory: after a
/// restart every organization starts again as never served.
///
/// How many runs go at once is the instance's (`limits::server_agent_runs`), read each time a run
/// is taken: raised, more slots start; lowered, the slots beyond it take nothing new once their
/// runs end.
pub struct Dispatcher {
    app: App,
    turns: Mutex<Turns>,
    /// The slots started so far.
    slots: AtomicUsize,
    /// Set once the process is asked to stop: nothing new is taken.
    stopping: AtomicBool,
    /// Signalled whenever a run ends, for `stop` to wait on.
    ended: Condvar,
}

/// A run in progress: its organization is free again when the run ends, however it ends.
struct Slot<'a> {
    dispatcher: &'a Dispatcher,
    org_id: Id,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.dispatcher.turns().busy.remove(&self.org_id);
        self.dispatcher.ended.notify_all();
    }
}

impl Dispatcher {
    pub fn new(app: &App) -> Self {
        Self { app: app.clone(), turns: Mutex::new(Turns::default()), slots: AtomicUsize::new(0), stopping: AtomicBool::new(false), ended: Condvar::new() }
    }

    fn turns(&self) -> MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the next queued run the server may carry out. Each organization brings its own keys
    /// and cap, and each kind of run may have a provider of its own (TEAM-12), so a kind whose
    /// provider has no key, an organization with its cap spent, or one whose settings cannot be
    /// read, waits without holding up the others; one with a run in progress waits for it to end.
    /// The runs of an organization that is to be deleted (TEAM-63) or suspended (TEAM-178) wait: it can
    /// only be read. So do the runs of somebody whose account is suspended (TEAM-181), until they are
    /// restored. The server runs no engine: a run that asked for one, or for a provider (`RunRow::asks_default_engine`),
    /// waits for a runner that announces it (TEAM-33).
    /// Choosing and claiming happen under one lock, so two slots never take runs of one organization.
    fn take(&self) -> ApiResult<Option<(RunRow, ServerSetup, Slot<'_>)>> {
        let app = &self.app;
        let mut turns = self.turns();

        if self.stopping.load(Ordering::SeqCst) {
            return Ok(None);
        }

        // As many at once as the administrator allows now, however many slots are started.
        if turns.busy.len() >= limits::server_agent_runs(app) {
            return Ok(None);
        }

        // Not the organizations the administrator switched this module off for: their runs wait.
        let waiting: Vec<Id> = app.read(|connection| {
            query_all(
                connection,
                &format!(
                    "SELECT DISTINCT p.org_id FROM agent_run r JOIN project p ON p.id = r.project_id
                     WHERE r.state = 'queued' AND r.repo IS NULL AND r.engine = 'claude-code' AND r.engine_provider IS NULL
                       AND p.org_id IN {WORKING_ORGS} AND {}",
                    hub_app::services::project_modules::on_in_org(crate::catalog::OWN_MODULE, "p.org_id")
                ),
                [],
                |row| row.get(0),
            )
        })?;
        // The organization next in turn: (last served, oldest run it may hand the server, the run's
        // kind, org, setup).
        let mut next: Option<(u64, Id, AgentRunKind, Id, OrgSetup)> = None;

        for org_id in waiting.into_iter().filter(|org_id| !turns.busy.contains_key(org_id)) {
            let setup = match settings::server_setup(app, org_id, Utc::now()) {
                Ok(setup) => setup,
                Err(error) => {
                    tracing::warn!("the agent settings of organization {org_id}: {}", error.message);
                    continue;
                }
            };
            let kinds = setup.kinds();

            if kinds.is_empty() {
                continue;
            }

            let mut params: Vec<SqlValue> = vec![SqlValue::Integer(org_id)];
            params.extend(kinds.iter().map(|kind| SqlValue::Text(kind.as_str().to_string())));
            let candidate: Option<(Id, String)> = app.read(|connection| {
                hub_app::db::query_one(
                    connection,
                    &format!(
                        "SELECT r.id, r.kind FROM agent_run r JOIN project p ON p.id = r.project_id
                         WHERE r.state = 'queued' AND r.repo IS NULL AND r.engine = 'claude-code' AND r.engine_provider IS NULL
                           AND p.org_id = ? AND r.kind IN ({}) AND r.requested_by NOT IN (SELECT id FROM user WHERE active = 0) ORDER BY r.id LIMIT 1",
                        hub_app::db::placeholders(kinds.len())
                    ),
                    rusqlite::params_from_iter(params),
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })?;
            let Some((id, kind)) = candidate.and_then(|(id, kind)| AgentRunKind::parse(&kind).map(|kind| (id, kind))) else { continue };
            let served = turns.served.get(&org_id).copied().unwrap_or(0);

            if next.as_ref().is_none_or(|(best_served, best_id, _, _, _)| (served, id) < (*best_served, *best_id)) {
                next = Some((served, id, kind, org_id, setup));
            }
        }

        let Some((_, id, kind, org_id, setup)) = next else { return Ok(None) };
        let Some(setup) = setup.take(kind) else { return Ok(None) };
        // Still queued when it is claimed: a runner may have taken it in the meantime.
        let taken = app.write(actor(), |tx| {
            let Some(row) = runs::rows(tx, "WHERE r.id = ? AND r.state = 'queued'", vec![SqlValue::Integer(id)])?.pop() else { return Ok(None) };

            runs::hold(tx, row.run.id, SERVER_RUNNER, SERVER_NAME, None)?;

            Ok(Some(runs::load(tx, row.run.id)?))
        })?;
        let Some(row) = taken else { return Ok(None) };

        turns.turn += 1;
        let turn = turns.turn;
        turns.served.insert(org_id, turn);
        turns.busy.insert(org_id, row.run.id);

        Ok(Some((row, setup, Slot { dispatcher: self, org_id })))
    }

    /// Carries out the next queued run the server may take, on the calling thread. False when
    /// there was nothing to take, or the process is stopping.
    pub fn run_next(&self) -> ApiResult<bool> {
        let Some((row, setup, slot)) = self.take()? else { return Ok(false) };
        let id = row.run.id;
        // Runs of several organizations go at once: what is logged on their behalf, such as the
        // model's retries, names the run and its organization.
        let _span = tracing::info_span!("agent_run", id, org = slot.org_id).entered();

        if let Err(error) = carry_out(&self.app, &row, &setup) {
            tracing::warn!("agent run {id} failed: {}", error.message);
            self.app.write(actor(), |tx| {
                let row = runs::load(tx, id)?;

                if row.run.state.is_finished() {
                    return Ok(());
                }

                runs::add_event(tx, id, AgentEventKind::Error, &error.message, None, None)?;

                runs::update(tx, &row, &RunPatch { state: Some(AgentRunState::Failed), ..Default::default() }).map(|_| ())
            })?;
        }

        Ok(true)
    }

    /// Starts slots until there are as many as the administrator allows now. Never stops one: a
    /// slot beyond a lowered limit idles, as `take` gives it nothing.
    fn grow(self: &Arc<Self>) {
        let wanted = limits::server_agent_runs(&self.app);

        while !self.stopping.load(Ordering::SeqCst) {
            let started = self.slots.load(Ordering::SeqCst);

            if started >= wanted {
                break;
            }

            if self.slots.compare_exchange(started, started + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                let dispatcher = self.clone();

                spawn(&format!("agents-worker-{}", started + 1), move || dispatcher.work());
            }
        }
    }

    /// One slot: carries out runs until the process stops, and starts more slots when the
    /// administrator raises how many runs go at once (as does `start`'s own thread, while every
    /// slot is busy).
    fn work(self: &Arc<Self>) {
        while !self.stopping.load(Ordering::SeqCst) {
            self.grow();

            let busy = self.app.module_enabled(crate::catalog::OWN_MODULE)
                && self.run_next().unwrap_or_else(|error| {
                    tracing::warn!("the agent worker: {}", error.message);

                    false
                });

            if !busy {
                std::thread::sleep(IDLE);
            }
        }
    }

    /// Takes nothing new from now on, and waits at most `within` for the runs in progress to end.
    /// The runs still going then, none when all ended. A run still going when the process exits
    /// is queued again at the next start (`runs::requeue_interrupted`).
    pub fn stop(&self, within: Duration) -> Vec<Id> {
        self.stopping.store(true, Ordering::SeqCst);
        let turns = self.turns();
        let (turns, _) = self.ended.wait_timeout_while(turns, within, |turns| !turns.busy.is_empty()).unwrap_or_else(PoisonError::into_inner);

        turns.busy.values().copied().collect()
    }
}

/// Whether the run stops here: nothing more is asked of the model or proposed. A person asked for
/// it, or its organization can only be read now (to be deleted, or suspended while the run was under
/// way), or the account of whoever asked for the run was suspended, and then the run goes back to the
/// queue, where `take` leaves it until the organization works again, or the person is restored.
fn stopped(app: &App, id: Id) -> ApiResult<bool> {
    let (cancelled, frozen, suspended) = app.read(|connection| {
        let row = runs::load(connection, id)?;

        Ok((
            row.run.cancel_requested,
            org_deletion::is_frozen(connection, orgs::project_org(connection, row.project_id)?)?,
            accounts::is_suspended(connection, row.run.requested_by)?,
        ))
    })?;

    if !cancelled && !frozen && !suspended {
        return Ok(false);
    }

    app.write(actor(), |tx| {
        if !cancelled {
            return if frozen { runs::requeue_frozen(tx, id) } else { runs::requeue_suspended(tx, id) };
        }

        runs::add_event(tx, id, AgentEventKind::Status, "Cancelled", None, None)?;
        runs::finish(tx, id, AgentRunState::Cancelled)?;

        runs::announce(tx, id)
    })?;

    Ok(true)
}

fn builtin_read(app: &App, requester: &AuthUser, tool: &str, arguments: &Value) -> ApiResult<Value> {
    builtin::call(app, requester, tool, arguments).unwrap_or_else(|| Err(ApiError::internal("a built-in tool is missing")))
}

/// An issue as the model reads it when it judges what the issue covers: its fields, the
/// start of its description, its last comments, its links and the issues under it.
fn trimmed_issue(mut issue: Value) -> Value {
    if let Some(fields) = issue.as_object_mut() {
        fields.retain(|field, _| {
            matches!(
                field.as_str(),
                "key"
                    | "summary"
                    | "type"
                    | "status"
                    | "statusCategory"
                    | "priority"
                    | "labels"
                    | "parent"
                    | "description"
                    | "subtasks"
                    | "links"
                    | "comments"
            )
        });
    }

    if let Some(description) = issue["description"].as_str() {
        issue["description"] = json!(truncate(description, READ_DESCRIPTION));
    }

    if let Some(comments) = issue["comments"].as_array_mut() {
        let older = comments.len().saturating_sub(READ_COMMENTS);
        comments.drain(..older);

        for comment in comments.iter_mut() {
            if let Some(body) = comment["body"].as_str() {
                comment["body"] = json!(truncate(body, READ_COMMENT));
            }
        }
    }

    issue
}

/// What the model is given to read, with the names the project uses: the issue as the
/// requester sees it, with what the other modules know about it; or, for a project's run,
/// the issues most like the description and the epic the requester chose, if any.
fn context(app: &App, row: &RunRow, requester: &AuthUser) -> ApiResult<Value> {
    let mut project = builtin_read(app, requester, "get_project", &json!({ "key": row.run.project_key }))?;

    if let Some(project) = project.as_object_mut() {
        project.retain(|field, _| {
            matches!(field.as_str(), "key" | "name" | "statuses" | "issueTypes" | "priorities" | "labels" | "people" | "components")
        });
    }

    if let Some(key) = &row.run.issue_key {
        return Ok(json!({ "issue": builtin_read(app, requester, "get_issue", &json!({ "key": key }))?, "project": project }));
    }

    let candidates = app.read(|connection| search::similar(connection, requester, Some(row.project_id), &row.run.instructions, CANDIDATES))?;
    let mut data = json!({ "project": project, "candidates": candidates });

    if let Some(key) = &row.run.parent_key {
        data["parentEpic"] = trimmed_issue(builtin_read(app, requester, "get_issue", &json!({ "key": key }))?);
    }

    Ok(data)
}

/// Carries out a tool that reads the tracker, as the person who asked for the run: what the
/// model is given back, and what the run's page says was looked at.
fn read_tracker(app: &App, row: &RunRow, requester: &AuthUser, tool: ReadTool, input: &Value) -> ApiResult<(String, String)> {
    match tool {
        ReadTool::FindSimilarIssues => {
            let text = input["text"]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| ApiError::bad_request("Say what to look for in text"))?;
            let limit = input["limit"].as_i64().unwrap_or(SIMILAR_ISSUES).clamp(1, MAX_SIMILAR_ISSUES);
            // The issue being triaged is the closest to its own words; it is not a duplicate of itself.
            let mut found = app.read(|connection| search::similar(connection, requester, Some(row.project_id), text, limit + 1))?;
            found.retain(|issue| Some(&issue.key) != row.run.issue_key.as_ref());
            found.truncate(limit as usize);

            Ok((model::tracker_data(&json!({ "issues": found })), format!("Looked for issues like \"{text}\" ({} found)", found.len())))
        }
        ReadTool::SearchIssues => {
            let found = builtin_read(app, requester, tool.name(), input)?;
            let query = input["query"].as_str().unwrap_or_default();

            Ok((model::tracker_data(&found), format!("Searched: {query} ({} found)", found["total"])))
        }
        ReadTool::GetIssue => {
            let issue = trimmed_issue(builtin_read(app, requester, tool.name(), input)?);

            Ok((model::tracker_data(&issue), format!("Read {}", issue["key"].as_str().unwrap_or_default())))
        }
    }
}

/// The model says which existing issues already cover the request. Each must be one the
/// requester can see; the run's page then shows them, and nothing is changed.
fn report_duplicates(app: &App, row: &RunRow, requester: &AuthUser, input: &Value) -> ApiResult<String> {
    let items = input["items"].as_array().filter(|items| !items.is_empty()).ok_or_else(|| ApiError::bad_request("Name the issues in items"))?;

    if items.len() > MAX_DUPLICATES {
        return Err(ApiError::bad_request(format!("Name at most {MAX_DUPLICATES} issues")));
    }

    let duplicates = app.read(|connection| {
        items
            .iter()
            .map(|item| {
                let key = proposals::project_issue_key(connection, requester, row.project_id, item["key"].as_str().unwrap_or_default())?;
                let (key, summary, status): (String, String, String) = connection.query_row(
                    "SELECT i.key, i.summary, s.name FROM issue i JOIN status s ON s.id = i.status_id WHERE i.key = ?1 COLLATE NOCASE AND i.project_id = ?2",
                    (&key, row.project_id),
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;

                Ok(json!({ "key": key, "summary": summary, "status": status, "why": item["why"].as_str().unwrap_or_default().trim() }))
            })
            .collect::<ApiResult<Vec<Value>>>()
    })?;

    app.write(actor(), |tx| {
        runs::add_event(tx, row.run.id, AgentEventKind::Tool, "Found existing issues", Some(&json!({ "duplicates": duplicates })), None)?;

        runs::announce(tx, row.run.id)
    })?;

    Ok("Recorded: the person sees these issues. Propose nothing for the same work.".to_string())
}

fn proposals_made(app: &App, id: Id) -> ApiResult<i64> {
    app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM agent_proposal WHERE run_id = ?1", [id], |row| row.get(0))?))
}

struct Usage {
    input: i64,
    output: i64,
    cost: f64,
}

fn carry_out(app: &App, row: &RunRow, setup: &ServerSetup) -> ApiResult<()> {
    let id = row.run.id;
    let kind = row.run.kind;
    // OpenRouter's catalog, before anything is written: a run may go ahead without it, but not
    // merely because another caller is fetching it right now.
    let catalog = if setup.provider.catalog { openrouter::catalog_waiting(app, &setup.api_url).ok() } else { None };
    let chosen: Model = setup.model_for(row.run.model.as_deref(), catalog.as_ref().map(|catalog| catalog.as_slice()))?;
    let client = ModelClient::new(setup.provider, &setup.api_url, &setup.api_key, model::timeout(kind), &app.config.outbound).with_referer(setup.referer.clone());
    // What the instance's administrator allows a run now, read once as it starts.
    let run_limits = limits::run_limits(app);
    let max_steps = model::max_steps(kind, &run_limits);

    app.write(actor(), |tx| {
        tx.execute("UPDATE agent_run SET model = ?1, provider = ?2 WHERE id = ?3", (&chosen.id, setup.provider.id.as_str(), id))?;

        // The provider assigned to this kind of run lost its key: the person sees why another answers.
        if let Some(from) = setup.fell_back_from {
            runs::record(
                tx,
                row,
                &runs::NewEvent {
                    kind: AgentEventKind::Status,
                    text: format!("{} has no key any more, so the organization's default model is used", from.name),
                    data: Value::Null,
                },
            )?;
        }

        let reading = if kind.needs_issue() { "Reading the issue" } else { "Reading the project" };
        runs::record(tx, row, &runs::NewEvent { kind: AgentEventKind::Status, text: reading.to_string(), data: Value::Null })?;

        Ok(())
    })?;

    let requester = app.read(|connection| proposals::person(app, connection, row))?;
    let mut data = context(app, row, &requester)?;
    let checked = crate::verification::prepare(app, row, &requester, setup.provider.id, &mut data)?;
    let mut system = model::system_prompt(kind);
    let mut tools = model::tools(kind);
    if checked.is_some() {
        system.push_str(crate::verification::PROMPT);
        crate::verification::require_evidence(&mut tools);
    }
    let mut messages = vec![model::first_message(kind, &row.run.instructions, &data, row.run.parent_key.as_deref())];
    let mut usage = Usage { input: 0, output: 0, cost: 0.0 };
    let mut summary = String::new();
    let mut reminded = false;
    // Whether the model named existing issues as covering the request.
    let mut reported = false;
    // Whether the model stopped on its own, rather than because its steps ran out.
    let mut ended = false;

    for step in 1..=max_steps {
        let last_step = step == max_steps;

        if stopped(app, id)? {
            return Ok(());
        }

        status(
            app,
            id,
            AgentEventKind::Status,
            &if step == 1 { format!("Asking {}", chosen.name) } else { format!("Asking {} again (step {step})", chosen.name) },
        )?;
        // The tools stay the same to the end; the last step is told, and reads nothing more.
        if last_step && !model::read_tools(kind).is_empty() {
            providers::note(&mut messages, &model::last_step_note(kind));
        }

        let reply = client.send(&chosen, &system, &tools, &messages, model::max_output_tokens(kind, &run_limits)).map_err(|error| {
            // A provider error may echo part of the prompt. Never record it with source attached.
            if checked.is_some() {
                ApiError::upstream("The model could not process the repository snapshot")
            } else {
                error
            }
        })?;

        usage.input += reply.input_tokens;
        usage.output += reply.output_tokens;
        // What the provider says it charged, where it says so (OpenRouter); else the price list's.
        // An OpenRouter model known by its id alone has no price list, and a step neither prices
        // stops the run, so that no step slips past the monthly cap counted at nothing.
        let cost = reply.reported_cost.or_else(|| providers::cost(&chosen, &reply));
        usage.cost += cost.unwrap_or(0.0);
        app.write(actor(), |tx| {
            tx.execute(
                "UPDATE agent_run SET input_tokens = ?1, output_tokens = ?2, cost_usd = ?3 WHERE id = ?4",
                (usage.input, usage.output, usage.cost, id),
            )?;

            runs::announce(tx, id)
        })?;

        if cost.is_none() {
            return Err(ApiError::upstream("OpenRouter did not say what the model's answer cost and its prices could not be had, so the run stopped"));
        }

        if stopped(app, id)? {
            return Ok(());
        }

        if reply.stop == Stop::Refusal {
            return Err(ApiError::upstream("The model declined to work on this request"));
        }

        if let Some(sha) = &checked {
            crate::verification::check_output(&data, &reply.parts, sha)?;
        }
        let cut_off = reply.stop == Stop::MaxTokens;
        let mut results = Vec::new();
        let mut said = Vec::new();

        for part in &reply.parts {
            match part {
                ReplyPart::Text(text) => {
                    let text = text.trim();

                    if !text.is_empty() {
                        status(app, id, AgentEventKind::Message, text)?;
                        said.push(text.to_string());
                    }
                }
                // An answer that was cut off may hold half a proposal; none of it is used.
                ReplyPart::ToolCall { id: call_id, name, input } if !cut_off => {
                    let name = name.as_str();
                    let read = ReadTool::of(name).filter(|read| !last_step && model::read_tools(kind).contains(read));
                    let proposal = model::proposal_of(name).filter(|proposal| model::proposal_kinds(kind).contains(proposal));
                    let reporting = name == model::REPORT_DUPLICATES && model::reports_duplicates(kind);
                    // Existing issues that cover the request and new ones for it exclude each other:
                    // whichever the model gives first stands, and the other is refused.
                    let unreadable = Value::Null;
                    let mut cleaned;
                    let arguments = if checked.is_some() && (proposal.is_some() || reporting) {
                        cleaned = input.clone().unwrap_or(Value::Null);
                        if let Some(object) = cleaned.as_object_mut() {
                            object.remove("reviewedCommit");
                        }
                        &cleaned
                    } else {
                        input.as_ref().unwrap_or(&unreadable)
                    };
                    let outcome = match (read, proposal) {
                        _ if input.is_none() => Err(ApiError::bad_request("The arguments of this call are not valid JSON; make the call again")),
                        _ if reporting && proposals_made(app, id)? > 0 => {
                            Err(ApiError::bad_request("Issues are already proposed in this run; name an overlap in possibleDuplicates instead"))
                        }
                        _ if reporting => report_duplicates(app, row, &requester, arguments).inspect(|_| reported = true),
                        (None, Some(_)) if reported => {
                            Err(ApiError::bad_request("You reported that existing issues cover this request; propose nothing for the same work"))
                        }
                        (Some(read), _) => read_tracker(app, row, &requester, read, arguments).and_then(|(content, event)| {
                            status(app, id, AgentEventKind::Tool, &event)?;

                            Ok(content)
                        }),
                        (None, Some(proposal)) => proposals::submit(app, actor(), id, proposal, arguments).map(|proposal| {
                            format!("Recorded as proposal {}. A person will decide on it; do not propose the same thing again.", proposal.id)
                        }),
                        (None, None) if ReadTool::of(name).is_some() && last_step => {
                            Err(ApiError::bad_request("This is the last step; nothing more is read"))
                        }
                        (None, None) => Err(ApiError::bad_request(format!("There is no tool called \"{name}\""))),
                    };
                    let (content, failed) = match outcome {
                        Ok(text) => (text, false),
                        Err(error) => {
                            let event = if ReadTool::of(name).is_some() {
                                format!("A search failed: {}", error.message)
                            } else if reporting {
                                format!("A report was refused: {}", error.message)
                            } else {
                                format!("A proposal was refused: {}", error.message)
                            };

                            status(app, id, AgentEventKind::Tool, &event)?;

                            (error.message, true)
                        }
                    };

                    results.push(UserPart::ToolResult { id: call_id.clone(), content, is_error: failed });
                }
                ReplyPart::ToolCall { .. } => {}
            }
        }

        if !said.is_empty() {
            summary = said.join("\n\n");
        }

        if cut_off {
            return Err(ApiError::upstream("The model's answer was cut off before it was complete"));
        }

        if usage.input + usage.output > run_limits.max_run_tokens {
            return Err(ApiError::conflict(format!("The run used more than {} tokens and was stopped", run_limits.max_run_tokens)));
        }

        messages.push(Message::Assistant(reply));

        if !results.is_empty() {
            messages.push(Message::User(results));
            continue;
        }

        // The model is free not to call a tool; a run whose whole point is a proposal asks once more.
        if proposals_made(app, id)? == 0 && model::must_propose(kind) && !reminded {
            reminded = true;
            let names: Vec<&str> = model::proposal_kinds(kind).iter().map(|kind| model::tool_name(*kind)).collect();
            messages.push(Message::user(format!("You have not made a proposal yet. Call {} now with what you suggest.", names.join(" or "))));
            continue;
        }

        ended = true;
        break;
    }

    if stopped(app, id)? {
        return Ok(());
    }

    // A run that searched until its steps ran out, and then neither proposed nor reported, has failed.
    if !ended && model::must_conclude(kind) && !reported && proposals_made(app, id)? == 0 {
        return Err(ApiError::conflict("The agent ran out of steps before it proposed anything"));
    }

    app.write(actor(), |tx| {
        let row = runs::load(tx, id)?;
        let state = if row.run.pending_proposals > 0 { AgentRunState::Waiting } else { AgentRunState::Succeeded };
        let summary = if summary.is_empty() { "The model gave no summary.".to_string() } else { summary.clone() };

        runs::update(tx, &row, &RunPatch { state: Some(state), summary: Some(summary), ..Default::default() }).map(|_| ())
    })
}

/// Carries out the next queued run the server may take, with a dispatcher that has served
/// nobody yet: the oldest run the server may take goes. False when there was nothing to do.
pub fn run_next(app: &App) -> ApiResult<bool> {
    Dispatcher::new(app).run_next()
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.to_string()).spawn(work) {
        tracing::error!("could not start {name}: {error}");
    }
}

/// The dispatchers `start` began, found again by `stop`.
static STARTED: Mutex<Vec<Arc<Dispatcher>>> = Mutex::new(Vec::new());

fn started() -> MutexGuard<'static, Vec<Arc<Dispatcher>>> {
    STARTED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the background threads: as many slots as the operator allows
/// (`TEAM_HUB_SERVER_AGENT_RUNS`, or what they set since, `limits::server_agent_runs`) carry out
/// runs, and one returns runs to the queue when their runner has gone silent. Runs the server was carrying out when it last stopped are queued
/// again first, before any slot could take one.
pub fn start(app: &App) {
    match app.write(actor(), runs::requeue_interrupted) {
        Ok(0) => {}
        Ok(count) => tracing::info!("{count} agent runs cut off by the last stop are queued again"),
        Err(error) => tracing::warn!("could not requeue interrupted runs: {}", error.message),
    }

    let dispatcher = Arc::new(Dispatcher::new(app));
    started().push(dispatcher.clone());
    dispatcher.grow();

    // Slots busy with long runs cannot start more themselves: this one starts them when the
    // administrator raises how many go at once.
    let grower = dispatcher.clone();
    spawn("agents-slots", move || {
        while !grower.stopping.load(Ordering::SeqCst) {
            std::thread::sleep(IDLE);
            grower.grow();
        }
    });

    let sweeper = app.clone();
    spawn("agents-sweeper", move || loop {
        std::thread::sleep(SWEEP_EVERY);

        if let Err(error) = sweeper.write(actor(), |tx| runs::requeue_stale(tx, Utc::now()).map(|_| ())) {
            tracing::warn!("could not check for silent runners: {}", error.message);
        }
    });
}

/// The process is asked to stop: the slots `start` began for this application take nothing new,
/// and this waits at most `within` for the runs in progress. The runs still going then, none when
/// all ended. It may be asked again, and waits again for what is still going.
pub fn stop(app: &App, within: Duration) -> Vec<Id> {
    let deadline = std::time::Instant::now() + within;
    let ours: Vec<Arc<Dispatcher>> = started().iter().filter(|dispatcher| dispatcher.app.same(app)).cloned().collect();
    let going: Vec<Id> = ours.iter().flat_map(|dispatcher| dispatcher.stop(deadline.saturating_duration_since(std::time::Instant::now()))).collect();

    if going.is_empty() {
        started().retain(|dispatcher| !dispatcher.app.same(app));
    }

    going
}
