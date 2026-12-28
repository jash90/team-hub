//! What the tests of the headless runner add to the fake team-hub: the web side of
//! `docs/agent-runs.md` § Headless runners, test jobs as `docs/e2e-jobs.md` describes them,
//! a stand-in for GitHub that serves git over HTTP and wants a token, and a headless core.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{patch, post, put};
use axum::{Json, Router};
use hub_desktop_core::headless::RunnerEnv;
use hub_desktop_core::jobs::{JobOptions, JobRunner, JobUser};
use hub_desktop_core::model::{AppEvent, SandboxState};
use hub_desktop_core::{Desktop, OpenOptions};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, watch};

use super::{error, fake_agent, git, write, Bench, FakeHub, HubState, Shared, TempDir, NOW, TOKEN};

/// The token TeamHub hands a runner of somebody's own with each piece of work.
pub const GITHUB_TOKEN: &str = "ghu_test0123456789abcdefghijklmnopqrstuv";
pub const MODEL_KEY: &str = "sk-ant-test-0123456789-not-a-real-key";
/// What a shared runner is given with one person's work: a token for its repository, and
/// the model key that person stored.
pub const PERSON_GITHUB_TOKEN: &str = "ghs_person0123456789abcdefghijklmnopqrs";
pub const PERSON_MODEL_KEY: &str = "sk-ant-person-0123456789-not-a-real-key";

// ---------- headless runners: what the web decides ----------

pub async fn put_changes(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(runs state, headers);
    let Some(index) = state.run_index(id) else { return error(StatusCode::NOT_FOUND, "No such run") };

    if super::finished(&state.runs[index]) {
        return error(StatusCode::CONFLICT, "The run is finished");
    }

    state.writes.push(("PUT".into(), format!("/runs/{id}/changes"), json!({ "head": body["head"] })));
    state.changes.insert(id, body);

    Json(json!({ "ok": true })).into_response()
}

pub async fn get_changes(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>) -> Response {
    let state = guard!(runs state, headers);

    match state.changes.get(&id) {
        Some(changes) => Json(changes.clone()).into_response(),
        None => error(StatusCode::NOT_FOUND, "This run has no changes"),
    }
}

/// The runner says how an approved push or pull request went.
pub async fn report_result(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(runs state, headers);
    let Some(index) = state.proposals.iter().position(|proposal| proposal["id"] == id) else {
        return error(StatusCode::NOT_FOUND, "No such proposal");
    };
    let proposal = state.proposals[index].clone();
    let run_id = proposal["runId"].as_i64().unwrap();

    if (proposal["kind"] != "push" && proposal["kind"] != "pull_request") || !state.held_headless(run_id) {
        return error(StatusCode::BAD_REQUEST, "Only a headless runner reports, and only on a push or a pull request");
    }

    if proposal["state"] != "approved" || !proposal["result"].is_null() {
        return error(StatusCode::CONFLICT, "This proposal is not waiting for its runner");
    }

    state.writes.push(("POST".into(), format!("/proposals/{id}/result"), body.clone()));

    match body["error"].as_str() {
        Some(reason) => {
            state.proposals[index]["state"] = json!("failed");
            state.proposals[index]["note"] = json!(reason);
        }
        None => state.proposals[index]["result"] = body["result"].clone(),
    }

    Json(state.detail(run_id)).into_response()
}

impl FakeHub {
    /// A person deciding a push or a pull request of a headless runner's run on the web.
    pub async fn decide_like_the_web(&self, proposal_id: i64, approve: bool) -> reqwest_free::Answer {
        reqwest_free::post(&format!("{}/api/m/agents/proposals/{proposal_id}/decide", self.url), &json!({ "approve": approve, "note": null })).await
    }

    pub fn proposal_on_run(&self, run_id: i64, kind: &str) -> Value {
        self.run(run_id)["proposals"].as_array().unwrap().iter().rev().find(|proposal| proposal["kind"] == kind).cloned().unwrap_or(Value::Null)
    }

    /// Paths of the requests that changed something, in order.
    pub fn written(&self) -> Vec<String> {
        self.state().writes.iter().map(|(method, path, _)| format!("{method} {path}")).collect()
    }
}

/// The one HTTP call the tests make themselves, as the web interface would: a POST with the
/// person's token. Written on the core's own client so the tests need no other.
pub mod reqwest_free {
    use hub_desktop_core::api::HubClient;
    use hub_desktop_core::secrets::Secret;
    use serde_json::Value;

    pub type Answer = Result<Value, String>;

    pub async fn post(url: &str, body: &Value) -> Answer {
        let (base, path) = url.split_at(url.find("/api/").unwrap());
        let (client, path, body) = (HubClient::new(base, Secret::new(super::TOKEN)), path.to_string(), body.clone());

        tokio::task::spawn_blocking(move || client.post::<Value>(&path, &body).map_err(|error| error.to_string())).await.unwrap()
    }
}

// ---------- test jobs: docs/e2e-jobs.md ----------

#[derive(Default)]
pub struct E2eState {
    /// False: a server from before test jobs.
    pub off: bool,
    pub settings: Value,
    pub secrets: BTreeMap<String, String>,
    pub jobs: Vec<Value>,
    /// Job id → its log lines, as received.
    pub logs: BTreeMap<i64, Vec<String>>,
    /// How many lines each call to the log brought.
    pub log_batches: Vec<usize>,
    /// Run id → the report as posted.
    pub reports: BTreeMap<i64, Value>,
    /// (run id, path, content type, bytes).
    pub artifacts: Vec<(i64, String, String, Vec<u8>)>,
    /// The bodies of the claims, as sent.
    pub claims: Vec<Value>,
    /// Job id → what a list job's runner sent: `e2e list --reporter json` as printed.
    pub lists: BTreeMap<i64, Value>,
    /// The organization's model, handed with an exploration's claim (TEAM-27); null: no key is set.
    pub model: Value,
    /// What earlier runs left, handed with an exploration's claim (TEAM-29); null: none.
    pub brief: Value,
    /// Job id → the files of tests a `scenarios` job's claim hands over (TEAM-30).
    pub scenarios: BTreeMap<i64, Value>,
    /// Job id → (the suite's folder, the report) a `scenarios` job's runner sent.
    pub scenario_reports: BTreeMap<i64, (String, Value)>,
    /// The jobs whose runner said it verified the tests in team-hub's own suite (`scaffold=1`).
    pub scaffolded: Vec<i64>,
    /// team-hub's own suite, handed with an exploration's or a `scenarios` job's claim (TEAM-24);
    /// null: none, as a server from before sends.
    pub scaffold: Value,
    /// The test files a scenario's run is handed with its claim (TEAM-89), `testFiles`; null: none.
    pub test_files: Value,
    /// File id → the bytes `GET /jobs/{id}/test-files/{fileId}` serves.
    pub test_file_bytes: BTreeMap<i64, Vec<u8>>,
    /// The test files the runner asked for, as (job id, file id).
    pub test_file_downloads: Vec<(i64, i64)>,
    /// True: a server from before jobs could be given back (TEAM-156), which answers 404 to
    /// `POST /jobs/{id}/release`.
    pub no_release: bool,
}

fn job_index(state: &HubState, id: i64) -> Option<usize> {
    state.e2e.jobs.iter().position(|job| job["id"] == id)
}

async fn claim_job(State(state): Shared, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let mut state = guard!(state, headers);

    if state.e2e.off {
        return error(StatusCode::NOT_FOUND, "Not found");
    }

    if body["shared"] == true && state.refuses_shared {
        return error(StatusCode::FORBIDDEN, "Only an administrator's token can run a shared runner");
    }

    state.e2e.claims.push(body.clone());

    let projects = body["projects"].as_array().cloned();
    let pinned_only = body["pinnedOnly"] == true;
    let found = state.e2e.jobs.iter().position(|job| {
        let pinned_here = job["onRunner"] == body["runnerId"];

        let can = body["kinds"].as_array().cloned().unwrap_or_else(|| vec![json!("run")]);

        // A list job, and a run of one suite, go only to a runner that finds suites itself.
        let needs_suites = job["kind"] == "list" || job["suite"].is_string();
        // An exploration with steps or a time limit of its own only to one that passes them on (TEAM-133).
        let has_budgets = job["maxSteps"].is_number() || job["timeoutMs"].is_number();

        job["state"] == "queued"
            && can.contains(job.get("kind").unwrap_or(&json!("run")))
            && (!needs_suites || can.contains(&json!("suites")))
            && (!has_budgets || can.contains(&json!("explore-budgets")))
            && projects.as_ref().is_none_or(|projects| projects.contains(&job["projectKey"]))
            && (pinned_here || (job["onRunner"].is_null() && !pinned_only))
    });
    let Some(index) = found else { return Json(Value::Null).into_response() };

    state.e2e.jobs[index]["state"] = json!("claimed");
    state.e2e.jobs[index]["runnerName"] = body["runnerName"].clone();
    state.e2e.jobs[index]["runnerId"] = body["runnerId"].clone();

    let mut settings = state.e2e.settings.clone();

    settings["secrets"] = json!(state.e2e.secrets);

    let mut answer = json!({ "job": state.e2e.jobs[index], "settings": settings });

    if ["explore", "scenarios", "scenario-run"].iter().any(|kind| state.e2e.jobs[index]["kind"] == *kind) {
        answer["model"] = state.e2e.model.clone();

        if !state.e2e.scaffold.is_null() {
            answer["scaffold"] = state.e2e.scaffold.clone();
        }
    }

    if state.e2e.jobs[index]["kind"] == "explore" && !state.e2e.brief.is_null() {
        answer["brief"] = state.e2e.brief.clone();
    }

    if state.e2e.jobs[index]["kind"] == "scenario-run" && !state.e2e.test_files.is_null() {
        answer["testFiles"] = state.e2e.test_files.clone();
    }

    if let Some(scenarios) = state.e2e.jobs[index]["id"].as_i64().and_then(|id| state.e2e.scenarios.get(&id)) {
        answer["scenarios"] = scenarios.clone();
    }

    if body["shared"] == true {
        answer["credentials"] = json!({ "githubToken": state.person_keys["githubToken"], "gitBase": state.git_base });
    } else if body["interactive"] == false && !state.owner_token.is_null() {
        answer["credentials"] = json!({ "githubToken": state.owner_token, "gitBase": state.git_base });
    }

    Json(answer).into_response()
}

async fn patch_job(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(state, headers);
    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };

    if matches!(state.e2e.jobs[index]["state"].as_str(), Some("succeeded" | "failed" | "cancelled")) {
        return error(StatusCode::CONFLICT, "The job is finished");
    }

    // A held job that was called off is only marked; it ends with its runner's next write.
    if state.e2e.jobs[index]["cancelRequested"] == true {
        state.e2e.jobs[index]["state"] = json!("cancelled");
        state.e2e.jobs[index]["finishedAt"] = json!(NOW);

        return Json(state.e2e.jobs[index].clone()).into_response();
    }

    if !body.as_object().is_some_and(|fields| fields.keys().all(|name| ["state", "step", "commit", "error", "suiteModel", "repoSuite", "briefDropped"].contains(&name.as_str()))) {
        return error(StatusCode::BAD_REQUEST, "A job takes state, step, commit, error, suiteModel, repoSuite and briefDropped");
    }

    if !body["state"].is_null() && body["state"] != "running" && body["state"] != "failed" {
        return error(StatusCode::BAD_REQUEST, "A runner sets a job running or failed");
    }

    if body.get("step").is_some() || body.get("state").is_some() {
        state.writes.push(("PATCH".into(), format!("/jobs/{id}"), body.clone()));
    }

    for (field, value) in body.as_object().cloned().unwrap_or_default() {
        state.e2e.jobs[index][field] = value;
    }

    if state.e2e.jobs[index]["state"] == "running" && state.e2e.jobs[index]["startedAt"].is_null() {
        state.e2e.jobs[index]["startedAt"] = json!(NOW);
    }

    Json(state.e2e.jobs[index].clone()).into_response()
}

async fn job_log(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(state, headers);

    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };

    if matches!(state.e2e.jobs[index]["state"].as_str(), Some("succeeded" | "failed" | "cancelled")) {
        return error(StatusCode::CONFLICT, "The job is finished");
    }

    let lines: Vec<String> = body["lines"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|line| line.as_str().unwrap_or_default().chars().take(2000).collect())
        .collect();

    state.e2e.log_batches.push(lines.len());

    let log = state.e2e.logs.entry(id).or_default();

    log.extend(lines);

    Json(json!({ "seq": log.len() })).into_response()
}

async fn post_report(
    State(state): Shared,
    headers: HeaderMap,
    UrlPath(key): UrlPath<String>,
    Query(query): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut state = guard!(state, headers);
    let Ok(report) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "The report is not JSON") };

    if report["schemaVersion"] != "report-1" {
        return error(StatusCode::BAD_REQUEST, "Not a report of the e2e framework");
    }

    let run_id = state.id();

    if let Some(job) = query.get("job").and_then(|job| job.parse::<i64>().ok()) {
        let Some(index) = job_index(&state, job) else { return error(StatusCode::NOT_FOUND, "No such job") };

        state.e2e.jobs[index]["runId"] = json!(run_id);
    }

    state.writes.push(("POST".into(), format!("/projects/{key}/runs?job={}", query.get("job").cloned().unwrap_or_default()), Value::Null));
    state.e2e.reports.insert(run_id, report);

    Json(json!({ "run": { "id": run_id, "projectKey": key }, "created": true, "linkedIssues": [], "url": format!("/projects/{key}/e2e/runs/{run_id}") }))
        .into_response()
}

async fn put_artifact(
    State(state): Shared,
    headers: HeaderMap,
    UrlPath(run_id): UrlPath<i64>,
    Query(query): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut state = guard!(state, headers);
    let Some(path) = query.get("path").filter(|path| !path.is_empty()) else { return error(StatusCode::BAD_REQUEST, "An artifact needs its path") };

    if !state.e2e.reports.contains_key(&run_id) {
        return error(StatusCode::NOT_FOUND, "No such run");
    }

    let content_type = headers.get("content-type").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
    let id = state.id();

    state.e2e.artifacts.push((run_id, path.clone(), content_type, body.to_vec()));

    Json(json!({ "id": id })).into_response()
}

/// A test file of a scenario's run (TEAM-89): only while the job is claimed or running.
async fn get_test_file(State(state): Shared, headers: HeaderMap, UrlPath((id, file_id)): UrlPath<(i64, i64)>) -> Response {
    let mut state = guard!(state, headers);
    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };

    if !matches!(state.e2e.jobs[index]["state"].as_str(), Some("claimed" | "running")) {
        return error(StatusCode::CONFLICT, "This job has ended");
    }

    state.e2e.test_file_downloads.push((id, file_id));

    match state.e2e.test_file_bytes.get(&file_id) {
        Some(bytes) => (StatusCode::OK, [("content-type", "application/octet-stream")], bytes.clone()).into_response(),
        None => error(StatusCode::NOT_FOUND, "Test file not found"),
    }
}

/// `POST /jobs/{id}/release { reason, until? }` (TEAM-156): an exploration on its requester's own sign-in
/// goes back to the queue, for the same runner, before a report came; the third time it fails.
async fn release_job(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(state, headers);

    if state.e2e.no_release {
        return error(StatusCode::NOT_FOUND, "Not found");
    }

    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };
    let job = state.e2e.jobs[index].clone();

    if !matches!(job["state"].as_str(), Some("claimed" | "running")) {
        return error(StatusCode::CONFLICT, "The job is not held by a runner");
    }

    if job["kind"] != "explore" || !matches!(job["modelSource"].as_str(), Some("codex-login" | "claude-login")) {
        return error(StatusCode::BAD_REQUEST, "Only an exploration on its requester's own sign-in is given back");
    }

    if !job["runId"].is_null() {
        return error(StatusCode::CONFLICT, "The report of this exploration has arrived");
    }

    if !body["reason"].is_string() || body["until"].as_str().is_some_and(|until| chrono::DateTime::parse_from_rfc3339(until).is_err()) {
        return error(StatusCode::BAD_REQUEST, "A reason, and until as RFC 3339");
    }

    state.writes.push(("POST".into(), format!("/jobs/{id}/release"), body.clone()));

    let released = job["releasedCount"].as_i64().unwrap_or(0) + 1;
    let runner = job["runnerName"].as_str().unwrap_or("its runner").to_string();

    state.e2e.logs.entry(id).or_default().push(format!("[server] Given back by {runner}: {}", body["reason"].as_str().unwrap_or_default()));
    state.e2e.jobs[index]["releasedCount"] = json!(released);

    if released >= 3 {
        state.e2e.jobs[index]["state"] = json!("failed");
        state.e2e.jobs[index]["error"] = body["reason"].clone();
        state.e2e.jobs[index]["finishedAt"] = json!(NOW);
    } else {
        for field in ["runnerName", "runnerId", "startedAt", "step"] {
            state.e2e.jobs[index][field] = Value::Null;
        }

        state.e2e.jobs[index]["state"] = json!("queued");
        state.e2e.jobs[index]["waitingReason"] = body["reason"].clone();
        state.e2e.jobs[index]["waitingUntil"] = body["until"].clone();
    }

    Json(state.e2e.jobs[index].clone()).into_response()
}

async fn finish_job(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(state, headers);
    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };
    let job = &state.e2e.jobs[index];

    // A job that has already ended is answered as it ended, so a runner may always finish.
    if matches!(job["state"].as_str(), Some("succeeded" | "failed" | "cancelled")) {
        return Json(job.clone()).into_response();
    }

    let delivered = match job["kind"].as_str() {
        Some("list") => state.e2e.lists.contains_key(&id),
        Some("scenarios") => state.e2e.scenario_reports.contains_key(&id),
        _ => !job["runId"].is_null(),
    };
    let ended = match (job["cancelRequested"] == true, body["error"].as_str(), delivered) {
        (true, _, _) => "cancelled",
        (false, None, true) => "succeeded",
        _ => "failed",
    };

    state.writes.push(("POST".into(), format!("/jobs/{id}/finish"), body.clone()));
    state.e2e.jobs[index]["state"] = json!(ended);
    state.e2e.jobs[index]["error"] = body["error"].clone();
    state.e2e.jobs[index]["finishedAt"] = json!(NOW);
    state.announce("e2e.job", json!({ "jobId": id, "state": ended }));

    Json(state.e2e.jobs[index].clone()).into_response()
}

/// `POST /jobs/{id}/scenarios-report?suite=`: the report of the tests a `scenarios` job verified.
async fn take_scenarios_report(
    State(state): Shared,
    headers: HeaderMap,
    UrlPath(id): UrlPath<i64>,
    Query(query): Query<BTreeMap<String, String>>,
    Json(report): Json<Value>,
) -> Response {
    let mut state = guard!(state, headers);
    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };

    if state.e2e.jobs[index]["kind"] != "scenarios" {
        return error(StatusCode::BAD_REQUEST, "Only a job that verifies tests made from an exploration sends their report here");
    }

    let results = report["run"]["results"].as_array().cloned().unwrap_or_default();
    let verified = results.iter().filter(|result| result["status"] == "passed" || result["file"].as_str().is_some_and(|file| file.contains(".bugbash."))).count();

    state.writes.push(("POST".into(), format!("/jobs/{id}/scenarios-report"), Value::Null));
    state.e2e.scenario_reports.insert(id, (query.get("suite").cloned().unwrap_or_default(), report));

    if query.get("scaffold").is_some_and(|flag| flag == "1") {
        state.e2e.scaffolded.push(id);
    }

    Json(json!({ "verified": verified, "rejected": results.len() - verified })).into_response()
}

async fn take_list(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Json(body): Json<Value>) -> Response {
    let mut state = guard!(state, headers);
    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };

    if state.e2e.jobs[index]["kind"] != "list" {
        return error(StatusCode::BAD_REQUEST, "That job runs the suite");
    }

    let tests = body["pairs"].as_array().map_or(0, Vec::len);

    state.writes.push(("POST".into(), format!("/jobs/{id}/catalog"), Value::Null));
    state.e2e.lists.insert(id, body);

    Json(json!({ "tests": tests })).into_response()
}

/// `GET /api/runners`: what the modules know of each runner, merged by its id.
pub async fn list_runners(State(state): Shared, headers: HeaderMap) -> Response {
    let state = guard!(state, headers);
    let mut runners: BTreeMap<String, Value> = BTreeMap::new();
    let mut add = |id: &Value, name: &Value, interactive: &Value, shared: &Value, version: &Value, work: Value| {
        let entry = runners.entry(id.as_str().unwrap_or_default().to_string()).or_insert_with(|| {
            json!({
                "id": id, "name": name, "userId": 1, "interactive": interactive.as_bool().unwrap_or(true), "shared": shared.as_bool().unwrap_or(false),
                "online": true, "lastSeenAt": NOW, "version": version, "work": [],
            })
        });

        entry["work"].as_array_mut().unwrap().push(work);
    };

    for runner in &state.runners {
        let active: Vec<Value> = state
            .runs
            .iter()
            .filter(|run| run["runnerId"] == runner["runnerId"] && matches!(run["state"].as_str(), Some("claimed" | "running" | "waiting")))
            .map(|run| json!({ "title": format!("{} {}", run["issueKey"].as_str().unwrap(), run["kind"].as_str().unwrap()), "href": format!("/issues/{}", run["issueKey"].as_str().unwrap()) }))
            .collect();
        let work = json!({
            "module": "agents", "what": runner["kinds"], "projects": runner["projects"], "pinnedOnly": runner["pinnedOnly"].as_bool().unwrap_or(false),
            "online": true, "lastSeenAt": NOW, "active": active,
        });

        add(&runner["runnerId"], &runner["name"], &runner["interactive"], &runner["shared"], &runner["version"], work);
    }

    let mut claimed_by: Vec<&Value> = Vec::new();

    for claim in state.e2e.claims.iter().rev() {
        if !claimed_by.iter().any(|known| known["runnerId"] == claim["runnerId"]) {
            claimed_by.push(claim);
        }
    }

    for claim in claimed_by {
        let work = json!({
            "module": "e2e", "what": ["tests"], "projects": claim["projects"], "pinnedOnly": claim["pinnedOnly"].as_bool().unwrap_or(false),
            "online": true, "lastSeenAt": NOW, "active": [],
        });

        add(&claim["runnerId"], &claim["runnerName"], &claim["interactive"], &claim["shared"], &claim["version"], work);
    }

    Json(runners.into_values().collect::<Vec<_>>()).into_response()
}

async fn list_jobs(State(state): Shared, headers: HeaderMap, UrlPath(key): UrlPath<String>) -> Response {
    let state = guard!(state, headers);

    Json(state.e2e.jobs.iter().rev().filter(|job| job["projectKey"] == key.as_str()).cloned().collect::<Vec<_>>()).into_response()
}

/// What a person starting a job on the web (or in the desktop app) does.
async fn start_job(State(state): Shared, headers: HeaderMap, UrlPath(key): UrlPath<String>, Json(body): Json<Value>) -> Response {
    let known = {
        let state = guard!(state, headers);

        if state.e2e.settings["repo"].is_null() {
            return error(StatusCode::CONFLICT, "This project has no repository for its tests");
        }

        body["onRunner"].is_null() || state.e2e.claims.iter().any(|claim| claim["runnerId"] == body["onRunner"])
    };

    if !known {
        return error(StatusCode::BAD_REQUEST, "That runner does not take test jobs for this project");
    }

    let hub = FakeHub { url: String::new(), state };
    let id = hub.queue_job(body["ref"].as_str(), body["filter"].as_str(), body["video"].as_str().unwrap_or("on"), body["onRunner"].as_str());
    let mut job = hub.job(id);

    job["projectKey"] = json!(key);

    Json(job).into_response()
}

async fn get_job(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>, Query(query): Query<BTreeMap<String, String>>) -> Response {
    let state = guard!(state, headers);
    let Some(index) = job_index(&state, id) else { return error(StatusCode::NOT_FOUND, "No such job") };
    let after = query.get("after").and_then(|after| after.parse::<usize>().ok()).unwrap_or(0);
    let lines = state.e2e.logs.get(&id).cloned().unwrap_or_default();
    let log: Vec<Value> = lines.iter().enumerate().skip(after).map(|(index, text)| json!({ "seq": index + 1, "text": text })).collect();

    Json(json!({ "job": state.e2e.jobs[index], "log": log, "logTruncated": false })).into_response()
}

async fn cancel_job_route(State(state): Shared, headers: HeaderMap, UrlPath(id): UrlPath<i64>) -> Response {
    {
        let state = guard!(state, headers);

        if job_index(&state, id).is_none() {
            return error(StatusCode::NOT_FOUND, "No such job");
        }
    }

    let hub = FakeHub { url: String::new(), state };

    hub.cancel_job(id);

    Json(hub.job(id)).into_response()
}

async fn get_settings(State(state): Shared, headers: HeaderMap) -> Response {
    let state = guard!(state, headers);
    let mut settings = state.e2e.settings.clone();

    settings["secretNames"] = json!(state.e2e.secrets.keys().collect::<Vec<_>>());

    Json(settings).into_response()
}

pub fn e2e_routes() -> Router<Arc<Mutex<HubState>>> {
    Router::new()
        .route("/projects/{key}/jobs", axum::routing::get(list_jobs).post(start_job))
        .route("/projects/{key}/settings", axum::routing::get(get_settings))
        .route("/jobs/{id}/cancel", post(cancel_job_route))
        .route("/jobs/claim", post(claim_job))
        .route("/jobs/{id}", patch(patch_job).get(get_job))
        .route("/jobs/{id}/log", post(job_log))
        .route("/jobs/{id}/finish", post(finish_job))
        .route("/jobs/{id}/release", post(release_job))
        .route("/jobs/{id}/test-files/{file_id}", axum::routing::get(get_test_file))
        .route("/jobs/{id}/catalog", post(take_list))
        .route("/jobs/{id}/scenarios-report", post(take_scenarios_report))
        .route("/projects/{key}/runs", post(post_report))
        .route("/runs/{id}/artifacts", put(put_artifact))
}

impl FakeHub {
    /// The project's test settings, as an administrator would save them.
    pub fn set_e2e(&self, settings: Value, secrets: &[(&str, &str)]) {
        let mut state = self.state();

        state.e2e.settings = settings;
        state.e2e.secrets = secrets.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    }

    /// What `POST /projects/{key}/jobs` does: a queued job from the project's settings.
    pub fn queue_job(&self, reference: Option<&str>, filter: Option<&str>, video: &str, on_runner: Option<&str>) -> i64 {
        let mut state = self.state();
        let id = state.id();
        let settings = state.e2e.settings.clone();
        let job = json!({
            "id": id, "projectKey": "WEB", "state": "queued", "repo": settings["repo"], "ref": reference.unwrap_or(settings["ref"].as_str().unwrap_or("main")),
            "commit": null, "filter": filter, "video": video, "trace": settings["trace"].as_str().unwrap_or("on"), "requestedBy": 1,
            "runnerName": null, "runId": null, "error": null, "cancelRequested": false, "step": null, "onRunner": on_runner, "onRunnerName": null,
            "createdAt": NOW, "startedAt": null, "finishedAt": null,
        });

        state.e2e.jobs.push(job);
        state.announce("e2e.job", json!({ "jobId": id, "state": "queued" }));

        id
    }

    /// What `POST /projects/{key}/catalog` queues: a job that only lists the suite's tests.
    pub fn queue_list_job(&self, reference: &str) -> i64 {
        let id = self.queue_job(Some(reference), None, "off", None);
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["kind"] = json!("list");
        state.e2e.jobs[index]["branch"] = json!("main");

        id
    }

    /// An exploration of the app at `app_url` toward `goal`, as "Explore the app" asks for it.
    pub fn queue_explore_job(&self, goal: &str, app_url: &str, video: &str) -> i64 {
        let id = self.queue_job(None, None, video, None);
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["kind"] = json!("explore");
        state.e2e.jobs[index]["goal"] = json!(goal);
        state.e2e.jobs[index]["appUrl"] = json!(app_url);

        id
    }

    /// An exploration of a project that has only an app (TEAM-24): no repository, ref or commit.
    pub fn queue_app_explore_job(&self, goal: &str, app_url: &str) -> i64 {
        let id = self.queue_explore_job(goal, app_url, "on");
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["repo"] = json!("");
        state.e2e.jobs[index]["ref"] = json!("");

        id
    }

    /// A run of a scenario composed in team-hub (TEAM-84): no repository, ref or commit, the app's
    /// address, a video and a trace; its test comes in the scaffold (`state.e2e.scaffold`).
    pub fn queue_scenario_run_job(&self, app_url: &str) -> i64 {
        let id = self.queue_job(None, None, "on", None);
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["kind"] = json!("scenario-run");
        state.e2e.jobs[index]["repo"] = json!("");
        state.e2e.jobs[index]["ref"] = json!("");
        state.e2e.jobs[index]["appUrl"] = json!(app_url);

        id
    }

    /// A `scenarios` job (TEAM-30): the tests made from an exploration, `files` as `(path, content)`
    /// relative to the suite's folder, checked out at the exploration's commit.
    pub fn queue_scenarios_job(&self, files: &[(&str, &str)]) -> i64 {
        let id = self.queue_job(None, None, "off", None);
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["kind"] = json!("scenarios");
        state.e2e.jobs[index]["trace"] = json!("off");
        let files: Vec<Value> = files.iter().map(|(path, content)| json!({ "path": path, "content": content })).collect();
        state.e2e.scenarios.insert(id, json!({ "folder": "tests", "files": files }));

        id
    }

    /// A run of one suite, as "Run tests" asks for the tests ticked in it.
    pub fn queue_suite_job(&self, reference: &str, suite: &str) -> i64 {
        let id = self.queue_job(Some(reference), None, "off", None);
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["suite"] = json!(suite);

        id
    }

    pub fn job(&self, id: i64) -> Value {
        let state = self.state();

        state.e2e.jobs[job_index(&state, id).unwrap()].clone()
    }

    pub fn job_log(&self, id: i64) -> Vec<String> {
        self.state().e2e.logs.get(&id).cloned().unwrap_or_default()
    }

    /// A person cancelling the job on the web: a running one ends when its runner next looks.
    pub fn cancel_job(&self, id: i64) {
        let mut state = self.state();
        let index = job_index(&state, id).unwrap();

        state.e2e.jobs[index]["cancelRequested"] = json!(true);

        if state.e2e.jobs[index]["state"] == "queued" {
            state.e2e.jobs[index]["state"] = json!("cancelled");
        }
    }

    /// The artifacts of a run: path → (content type, bytes).
    pub fn artifacts_of(&self, run_id: i64) -> BTreeMap<String, (String, Vec<u8>)> {
        self.state()
            .e2e
            .artifacts
            .iter()
            .filter(|(run, ..)| *run == run_id)
            .map(|(_, path, kind, bytes)| (path.clone(), (kind.clone(), bytes.clone())))
            .collect()
    }
}

// ---------- a stand-in for GitHub ----------

/// Bare repositories served over HTTP by git's own `http-backend`, to whoever sends the
/// token as GitHub takes it (any user name, the token as the password).
pub struct GitHost {
    pub root: TempDir,
    /// What `RUNNER_GIT_BASE` is set to, and what the fake hub says repositories are cloned from.
    pub url: String,
    pub requests: GitRequests,
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let group = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
            let character = |shift: u32, present: bool| if present { ALPHABET[((group >> shift) & 63) as usize] as char } else { '=' };

            [character(18, true), character(12, true), character(6, chunk.len() > 1), character(0, chunk.len() > 2)]
        })
        .collect()
}

/// What the stand-in was asked: (path and query, whether it carried a token it takes).
type GitRequests = Arc<Mutex<Vec<(String, bool)>>>;

async fn serve_git(State((root, requests)): State<(PathBuf, GitRequests)>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let header = |name: &str| parts.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
    let sent = header("authorization");
    // The stand-in GitHub of the server's own tests hands out ghs_1, ghs_2 and on (real_server.rs).
    let minted = (1..100).map(|number| format!("ghs_{number}"));
    let authorised = [GITHUB_TOKEN, PERSON_GITHUB_TOKEN]
        .map(String::from)
        .into_iter()
        .chain(minted)
        .any(|token| sent == format!("Basic {}", base64(format!("x-access-token:{token}").as_bytes())));
    let query = parts.uri.query().unwrap_or_default().to_string();

    requests.lock().unwrap().push((format!("{}?{query}", parts.uri.path()), authorised));

    if !authorised {
        return (StatusCode::UNAUTHORIZED, [("www-authenticate", "Basic realm=\"git\"")], "A token is needed").into_response();
    }

    let body = axum::body::to_bytes(body, 64 * 1024 * 1024).await.unwrap_or_default();
    let mut child = tokio::process::Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", &root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "x-access-token")
        .env("REQUEST_METHOD", parts.method.as_str())
        .env("PATH_INFO", parts.uri.path())
        .env("QUERY_STRING", &query)
        .env("CONTENT_TYPE", header("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();

    tokio::spawn(async move {
        let _ = input.write_all(&body).await;
    });

    let output = child.wait_with_output().await.unwrap().stdout;
    let split = output.windows(4).position(|window| window == b"\r\n\r\n").unwrap_or(output.len());
    let mut response = Response::builder();

    for line in String::from_utf8_lossy(&output[..split]).lines() {
        match line.split_once(": ") {
            Some(("Status", status)) => response = response.status(status.split(' ').next().and_then(|code| code.parse::<u16>().ok()).unwrap_or(500)),
            Some((name, value)) => response = response.header(name, value),
            None => {}
        }
    }

    response.body(axum::body::Body::from(output.get(split + 4..).unwrap_or_default().to_vec())).unwrap()
}

/// GitHub with one repository, `acme/web`: one commit on `main`.
pub async fn github(label: &str) -> GitHost {
    let root = TempDir::new(&format!("{label}-github"));
    let bare = root.path().join("acme/web.git");
    let seed = root.path().join("seed");

    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "--initial-branch=main", "."]);
    git(root.path(), &["clone", bare.to_str().unwrap(), "seed"]);
    write(&seed, "README.md", "# web\n");
    write(&seed, "src/login.ts", "export const limit = 5;\n");
    git(&seed, &["add", "--all"]);
    git(&seed, &["commit", "-m", "Initial commit"]);
    git(&seed, &["push", "origin", "HEAD:main"]);

    let requests: GitRequests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().fallback(serve_git).with_state((root.path().to_path_buf(), Arc::clone(&requests)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    GitHost { root, url, requests }
}

impl GitHost {
    pub fn bare(&self) -> PathBuf {
        self.root.path().join("acme/web.git")
    }

    /// The working copy the repository was seeded from, for adding to it as somebody else would.
    pub fn seed(&self) -> PathBuf {
        self.root.path().join("seed")
    }

    pub fn commit_on_main(&self, file: &str, content: &str, message: &str) -> String {
        write(&self.seed(), file, content);
        git(&self.seed(), &["add", "--all"]);
        git(&self.seed(), &["commit", "-m", message]);
        git(&self.seed(), &["push", "origin", "HEAD:main"]);
        git(&self.seed(), &["rev-parse", "HEAD"])
    }

    pub fn refs(&self) -> String {
        git(&self.bare(), &["for-each-ref", "--format=%(refname)"])
    }

    pub fn tip(&self, branch: &str) -> String {
        git(&self.bare(), &["rev-parse", &format!("refs/heads/{branch}")])
    }

    pub fn authorised_requests(&self) -> usize {
        self.requests.lock().unwrap().iter().filter(|(_, authorised)| *authorised).count()
    }

    /// Puts the smallest suite a test job can run into `e2e/` on `main`: its `e2e` writes a report of one
    /// passed test, or works until it is stopped (`SUITE_MODE=slow`). Answers the settings that run it.
    pub fn commit_suite(&self, mode: &str) -> Value {
        let seed = self.seed();

        write(&seed, "e2e/package.json", "{ \"name\": \"small-suite\", \"private\": true }\n");
        write(&seed, "e2e/e2e.config.ts", "import { defineConfig } from 'e2e';\n\nexport default defineConfig({});\n");
        write(&seed, "e2e/install.sh", "mkdir -p node_modules/.bin && ln -sf ../../tools/e2e.js node_modules/.bin/e2e\n");
        write(&seed, "e2e/tools/e2e.js", SMALL_E2E);
        git(&seed, &["add", "--all"]);
        git(&seed, &["update-index", "--chmod=+x", "e2e/tools/e2e.js"]);
        git(&seed, &["commit", "-m", "A suite"]);
        git(&seed, &["push", "origin", "HEAD:main"]);

        json!({
            "repo": "acme/web", "ref": "main", "directory": "e2e", "installCommand": "sh install.sh", "runArgs": "", "video": "off", "trace": "off",
            // A suite with a browser of its own has none installed for it.
            "env": { "CHROMIUM_EXECUTABLE": "/opt/chromium", "SUITE_MODE": mode }, "timeoutMinutes": 30,
        })
    }
}

/// The `e2e` of `GitHost::commit_suite`; its report says which variables it was started with.
const SMALL_E2E: &str = r#"#!/usr/bin/env node
const fs = require('node:fs');
console.log(`pid ${process.pid}`);
if (process.env.SUITE_MODE === 'slow') {
  setInterval(() => console.log('still running'), 100);
} else {
  const result = { testId: 'cart.e2e.ts::adds a product', titlePath: ['adds a product'], file: 'cart.e2e.ts', source: { file: 'cart.e2e.ts', line: 5, column: 1 },
    targetId: 'chromium', agent: 'default', repeat: 0, tags: [], selected: true, status: 'passed', skip: null,
    attempts: [{ index: 0, status: 'passed', durationMs: 1200, steps: [], error: null }] };
  fs.mkdirSync('.e2e', { recursive: true });
  fs.writeFileSync('.e2e/report.json', JSON.stringify({ schemaVersion: 'report-1', run: { id: 'run-1', runner: { name: 'e2e', version: '0.23.0' }, status: 'passed',
    startedAt: '2026-12-01T10:00:00Z', finishedAt: '2026-12-01T10:00:01Z', vcs: { commit: '0123456789abcdef0123456789abcdef01234567', branch: 'main' },
    serialGroups: [], errors: [], results: [result] }, variables: Object.keys(process.env) }));
  console.log('1 test, report written');
}
"#;

// ---------- the headless core, wired for tests ----------

/// The environment of a shared runner: an address, a token, no model key of its own, and no
/// address for git, which comes with each piece of work.
pub fn shared_variables(hub: &FakeHub, git_host: &GitHost, data: &Path) -> Vec<(String, String)> {
    runner_variables(hub, git_host, data).into_iter().filter(|(name, _)| name != "ANTHROPIC_API_KEY" && name != "RUNNER_GIT_BASE").collect()
}

/// The environment a cloud runner would be given, as name and value pairs.
pub fn runner_variables(hub: &FakeHub, git_host: &GitHost, data: &Path) -> Vec<(String, String)> {
    [
        ("TEAM_HUB_URL", hub.url.clone()),
        ("TEAM_HUB_TOKEN", TOKEN.to_string()),
        ("ANTHROPIC_API_KEY", MODEL_KEY.to_string()),
        ("RUNNER_DATA_DIR", data.to_string_lossy().into_owned()),
        ("RUNNER_GIT_BASE", git_host.url.clone()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect()
}

pub fn runner_env(variables: &[(String, String)]) -> RunnerEnv {
    RunnerEnv::read(|name| variables.iter().find(|(known, _)| known == name).map(|(_, value)| value.clone()))
}

pub fn for_tests(options: &mut OpenOptions) {
    options.helper = Some(fake_agent());
    options.stop_grace = Duration::from_millis(400);
    options.poll_every = Duration::from_millis(100);
    options.sandbox = Some(SandboxState::Unavailable);

    // Not who the computer the tests run on belongs to.
    if let Some(headless) = &mut options.headless {
        headless.own_author = None;
    }
}

/// A headless core opened the way `hub-runner` opens it, from variables; `more` adds to or
/// replaces what `runner_variables` gives, `adjust` changes how it is opened.
pub async fn open_headless(label: &str, hub: &FakeHub, git_host: &GitHost, more: &[(&str, &str)], adjust: impl FnOnce(&mut OpenOptions)) -> Bench {
    open_headless_in(TempDir::new(label), hub, git_host, more, adjust).await
}

pub async fn open_headless_in(
    data: TempDir,
    hub: &FakeHub,
    git_host: &GitHost,
    more: &[(&str, &str)],
    adjust: impl FnOnce(&mut OpenOptions),
) -> Bench {
    let mut variables = runner_variables(hub, git_host, data.path());

    hub.state().git_base = json!(git_host.url);

    for (name, value) in more {
        variables.retain(|(known, _)| known != name);
        variables.push((name.to_string(), value.to_string()));
    }

    let mut options = runner_env(&variables).open_options().expect("the address and the token are set");

    for_tests(&mut options);
    adjust(&mut options);

    let desktop = Desktop::open(options).unwrap();
    let events: broadcast::Receiver<AppEvent> = desktop.subscribe();

    desktop.run(|core| Ok(core.reconnect())).await.unwrap();

    Bench { desktop, data, keychain: Arc::new(hub_desktop_core::secrets::MemoryKeychain::default()), events }
}

/// The job runner of a headless core, with short intervals; jobs run as the test's own user
/// unless `user` says otherwise.
pub fn job_runner(bench: &Bench, user: JobUser) -> (JobRunner, watch::Sender<bool>, watch::Receiver<bool>) {
    let folders = hub_desktop_core::headless::Folders::under(bench.data.path());
    let mut options = JobOptions::new(folders, user);

    options.log_every = Duration::from_millis(200);
    options.look_every = Duration::from_millis(200);
    options.idle_every = Duration::from_millis(100);

    let (stop, stopped) = watch::channel(false);

    (JobRunner::new(Arc::clone(bench.desktop.core()), options), stop, stopped)
}

/// Every file under a folder, with its bytes: for looking for something that must not be there.
pub fn holds(folder: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();

    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).unwrap();

        if meta.is_dir() {
            found.extend(holds(&path, needle));
        } else if meta.is_file() && std::fs::read(&path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle.as_bytes())) {
            found.push(path);
        }
    }

    found
}
