//! Explorations for AI agents (TEAM-29, `docs/e2e-jobs.md` → "Exploring the app"): the MCP tools
//! `list_explorations` and `get_exploration` give the next agent what earlier explorations of a
//! project found, read from the record each run keeps (`e2e_run.explore`), the issues filed from
//! its findings (`e2e_finding_issue`) and the library steps saved from it (`e2e_library_step`), with
//! how each did (`metrics.rs`): its steps, duration and model cost, and its findings new or repeated.
//! Filter the list with `runIds` and pass `nextBeforeRunId` as `beforeRunId` until it is null.
//! For a single run, `list_findings`, `list_scenarios` and `get_exploration_artifacts` return
//! findings, scenario verdicts and artifact metadata respectively.
//! Whoever may see the project in their own organization reads them, as the run's page; every text
//! of a report goes out with each value of a secret and each test account's password written as
//! its name (`library::redact`, which looks only for values of `MIN_SECRET_CHARS` or more).

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_app::access::project_access;
use hub_app::db::{query_all, query_one};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};

use crate::findings::{finding_issues, finding_key};
use crate::library::{redact, Secrets};
use crate::metrics::{project_findings, RunFindings};
use crate::model::{count_at, findings_of_kind, EXPLORATION_COST, IS_EXPLORATION, NEWEST_JOB};
use crate::report::finding_rank;

/// How many explorations `list_explorations` returns unless asked for another number.
pub const DEFAULT_LIMIT: i64 = 20;
/// The most `list_explorations` returns.
pub const MAX_LIMIT: i64 = 50;

const NO_PROJECT_KEY: &str = "\"projectKey\" is required";
const NO_RUN_ID: &str = "\"runId\" is required";
const BAD_LIMIT: &str = "\"limit\" is a whole number from 1 to 50";

pub fn list_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "projectKey": { "type": "string", "description": "Project key, e.g. WEB" },
            "beforeRunId": {"type":"integer","minimum":1,"description":"Use nextBeforeRunId from the previous page, keeping the same filters."},
            "runIds": {"type":"array","minItems":1,"maxItems":50,"items":{"type":"integer","minimum":1},"description":"Only these exploration run IDs, newest first."},
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": format!("How many of the newest explorations to return, {DEFAULT_LIMIT} unless given") },
        },
        "required": ["projectKey"],
    })
}

pub fn get_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "projectKey": { "type": "string", "description": "Project key, e.g. WEB" },
            "runId": { "type": "integer", "description": "The exploration's run id, as list_explorations gives it" },
        },
        "required": ["projectKey", "runId"],
    })
}

/// One exploration in the list.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationItem {
    pub run_id: Id,
    /// The `explore` job that produced it; none for a report posted without one.
    pub job_id: Option<Id>,
    pub started_at: String,
    /// When its job ended, else its start plus the run's duration.
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    /// The run's status: `passed`, `failed`, …
    pub status: String,
    pub goal: String,
    /// The test account (the session of `e2e explore --session`) it started signed in as; its name only.
    pub account: Option<String>,
    /// The steps the agent ran, also those the run did not keep.
    pub steps: i64,
    /// The findings the record keeps (of kind `issue` or `warning`).
    pub findings: i64,
    /// Findings of a record over 2 MB the run did not keep.
    pub findings_not_kept: i64,
    /// How many of the kept findings were filed as an issue the caller can see.
    pub findings_with_issue: i64,
    /// What its model cost, in US dollars (`metrics.rs`); none when nothing says.
    pub cost_usd: Option<f64>,
    /// Of the kept findings, those no earlier exploration of the project reported (by title and
    /// path) and those one did.
    pub new_findings: i64,
    pub repeated_findings: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationStep {
    pub index: i64,
    pub title: String,
    pub instruction: String,
    /// `passed`, `failed`, `blocked` or `exhausted`, as the record says.
    pub status: Option<String>,
    pub summary: Option<String>,
    pub error_code: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationFinding {
    /// What the finding is known by (`findings::finding_key`).
    pub key: String,
    /// `issue` (a defect a user would hit) or `warning` (cosmetic).
    pub kind: String,
    /// 1 (trivial) to 5 (critical); none when the record says something else.
    pub severity: Option<i64>,
    pub title: String,
    pub expected: String,
    pub actual: String,
    pub reproduction: Vec<String>,
    pub path: Option<String>,
    /// The index of the step it was reported in.
    pub step: Option<i64>,
    /// The issue it was filed as, when the caller can see it.
    pub issue_key: Option<String>,
    /// An earlier exploration of the project reported it already (by title and path).
    pub repeated: bool,
}

/// A library step first saved from a step of the exploration.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationLibraryStep {
    pub id: Id,
    pub kind: String,
    pub title: String,
    pub version: i64,
    /// The index of the exploration's step it was saved from.
    pub step_index: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationDetail {
    pub project_key: String,
    pub run_id: Id,
    pub job_id: Option<Id>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub status: String,
    pub goal: String,
    pub account: Option<String>,
    pub cost_usd: Option<f64>,
    pub new_findings: i64,
    pub repeated_findings: i64,
    /// Why it stopped: `finished`, `skipped`, `step-limit`, `time`, `stuck` or `aborted`.
    pub ended: Option<String>,
    pub summary: Option<String>,
    /// What the run did not keep of a record over 2 MB (`{ steps, findings }`, how many of each);
    /// none when it kept it whole.
    pub trimmed: Option<Value>,
    pub steps: Vec<ExplorationStep>,
    /// Issues before warnings, the most severe first, then in the order reported.
    pub findings: Vec<ExplorationFinding>,
    pub library_steps: Vec<ExplorationLibraryStep>,
}

fn project_key_of(arguments: &Value) -> ApiResult<&str> {
    arguments["projectKey"].as_str().filter(|key| !key.trim().is_empty()).ok_or_else(|| ApiError::bad_request(NO_PROJECT_KEY))
}

/// `limit` as given: a whole number from 1 to `MAX_LIMIT`, else `DEFAULT_LIMIT` when left out.
fn limit_of(arguments: &Value) -> ApiResult<i64> {
    match &arguments["limit"] {
        Value::Null => Ok(DEFAULT_LIMIT),
        value => value.as_i64().filter(|limit| (1..=MAX_LIMIT).contains(limit)).ok_or_else(|| ApiError::bad_request(BAD_LIMIT)),
    }
}

/// `runId` as a number, or as text that is one.
fn run_id_of(arguments: &Value) -> ApiResult<Id> {
    let id = match &arguments["runId"] {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };

    id.ok_or_else(|| ApiError::bad_request(NO_RUN_ID))
}

/// The columns of an exploration in the list, from the run aliased `r` and its newest job `j`.
fn item_columns() -> String {
    format!(
        "r.id, j.id, r.started_at, j.finished_at, r.duration_ms, r.status,
         CASE json_type(r.explore, '$.goal') WHEN 'text' THEN json_extract(r.explore, '$.goal') ELSE '' END,
         j.session,
         (CASE json_type(r.explore, '$.steps') WHEN 'array' THEN json_array_length(r.explore, '$.steps') ELSE 0 END) + {lost_steps},
         {issues} + {warnings}, {lost_findings}, {EXPLORATION_COST}",
        lost_steps = count_at("$.trimmed.steps"),
        issues = findings_of_kind("issue"),
        warnings = findings_of_kind("warning"),
        lost_findings = count_at("$.trimmed.findings"),
    )
}

fn map_item(row: &rusqlite::Row) -> rusqlite::Result<ExplorationItem> {
    let started_at: String = row.get(2)?;
    let duration_ms: Option<i64> = row.get(4)?;
    let finished_at: Option<String> = row.get::<_, Option<String>>(3)?.or_else(|| ended_at(&started_at, duration_ms));

    Ok(ExplorationItem {
        run_id: row.get(0)?,
        job_id: row.get(1)?,
        started_at,
        finished_at,
        duration_ms,
        status: row.get(5)?,
        goal: row.get(6)?,
        account: row.get(7)?,
        steps: row.get(8)?,
        findings: row.get(9)?,
        findings_not_kept: row.get(10)?,
        findings_with_issue: 0,
        cost_usd: row.get(11)?,
        new_findings: 0,
        repeated_findings: 0,
    })
}

/// The start plus the duration, as the server writes a time.
fn ended_at(started_at: &str, duration_ms: Option<i64>) -> Option<String> {
    let started = DateTime::parse_from_rfc3339(started_at).ok()?;
    let ended = started.checked_add_signed(ChronoDuration::try_milliseconds(duration_ms?)?)?;

    Some(ended.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Fills in what needs the caller and the project: how many findings have an issue the caller
/// sees, how many are new and repeated, and the goal without a secret's value.
fn finish_item(connection: &Connection, user: &AuthUser, secrets: &Secrets, findings: &std::collections::HashMap<Id, RunFindings>, item: &mut ExplorationItem) -> ApiResult<()> {
    item.findings_with_issue = finding_issues(connection, user, item.run_id)?.len() as i64;
    item.goal = redact(&item.goal, secrets);

    if let Some(counts) = findings.get(&item.run_id) {
        item.new_findings = counts.new;
        item.repeated_findings = counts.repeated;
    }

    Ok(())
}

fn anchor(connection: &Connection, project: Id, id: Id) -> ApiResult<String> {
    query_one(
        connection,
        &format!("SELECT r.started_at FROM e2e_run r WHERE r.project_id = ?1 AND r.id = ?2 AND {IS_EXPLORATION}"),
        (project, id),
        |row| row.get(0),
    )?
    .ok_or_else(|| ApiError::not_found("Exploration"))
}

fn selected_ids(arguments: &Value) -> ApiResult<Option<String>> {
    let Some(ids) = arguments.get("runIds").filter(|value| !value.is_null()) else { return Ok(None) };
    if !ids.as_array().is_some_and(|ids| (1..=50).contains(&ids.len()) && ids.iter().all(|id| id.as_i64().is_some_and(|id| id > 0))) {
        return Err(ApiError::bad_request("runIds must contain 1 to 50 positive integers"));
    }
    Ok(Some(ids.to_string()))
}

/// `list_explorations`: the project's explorations, newest first (as the runs list orders them).
pub fn list(app: &App, connection: &Connection, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    let key = project_key_of(arguments)?;
    let limit = limit_of(arguments)?;
    let access = project_access(connection, user, key)?;
    let secrets = Secrets::of_project(app, connection, access.id)?;
    let selected = selected_ids(arguments)?;
    let before = arguments
        .get("beforeRunId")
        .filter(|value| !value.is_null())
        .map(|v| v.as_i64().filter(|id| *id > 0).ok_or_else(|| ApiError::bad_request("beforeRunId must be a positive integer")))
        .transpose()?;
    let started = before.map(|id| anchor(connection, access.id, id)).transpose()?;
    let mut items = query_all(
        connection,
        &format!(
            "SELECT {columns} FROM e2e_run r {NEWEST_JOB}
             WHERE r.project_id = ?1 AND {IS_EXPLORATION}
               AND (?3 IS NULL OR (r.started_at, r.id) < (?3, ?4))
               AND (?5 IS NULL OR r.id IN (SELECT value FROM json_each(?5)))
             ORDER BY r.started_at DESC, r.id DESC LIMIT ?2",
            columns = item_columns()
        ),
        (access.id, limit + 1, started, before, selected),
        map_item,
    )?;

    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let next = items.last().filter(|_| more).map(|item| item.run_id);
    let findings = match items.is_empty() {
        true => Default::default(),
        false => project_findings(app, connection, access.id)?,
    };

    for item in &mut items {
        finish_item(connection, user, &secrets, &findings, item)?;
    }

    Ok(json!({ "projectKey": access.key, "explorations": items, "nextBeforeRunId": next }))
}

/// A text of the record, when it is one and not blank.
fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

/// A whole number of the record, when it is one of at least `least`.
fn whole(value: &Value, least: i64) -> Option<i64> {
    value.as_i64().filter(|number| *number >= least)
}

/// The steps of the record as the run's page reads them (`stepOf` of the web app): one without a
/// whole index of at least 1 is left out.
fn steps_of(record: &Value, secrets: &Secrets) -> Vec<ExplorationStep> {
    let hidden = |value: &Value| text(value).map(|text| redact(text, secrets));

    record["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|step| step.is_object())
        .filter_map(|step| {
            Some(ExplorationStep {
                index: whole(&step["index"], 1)?,
                title: hidden(&step["title"]).unwrap_or_default(),
                instruction: hidden(&step["instruction"]).unwrap_or_default(),
                status: text(&step["status"]).filter(|status| ["passed", "failed", "blocked", "exhausted"].contains(status)).map(str::to_string),
                summary: hidden(&step["summary"]),
                error_code: text(&step["errorCode"]).map(str::to_string),
            })
        })
        .collect()
}

/// The findings of the record, as the report lists them (`finding_rank`), each with the issue it
/// was filed as among `issues` (finding key, issue key), and whether it is repeated (`repeated_at`,
/// by its position in the record, `metrics::RunFindings`).
fn findings_of(record: &Value, secrets: &Secrets, issues: &[(String, String)], repeated_at: &[bool]) -> Vec<ExplorationFinding> {
    let hidden = |value: &Value| text(value).map(|text| redact(text, secrets));
    let mut findings: Vec<(&Value, String, bool)> = record["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(position, finding)| finding_key(finding, position).map(|key| (finding, key, repeated_at.get(position).copied().unwrap_or(false))))
        .collect();
    findings.sort_by_key(|(finding, _, _)| finding_rank(finding));

    findings
        .into_iter()
        .map(|(finding, key, repeated)| ExplorationFinding {
            kind: finding["kind"].as_str().unwrap_or_default().to_string(),
            severity: whole(&finding["severity"], 1).filter(|severity| *severity <= 5),
            title: hidden(&finding["title"]).unwrap_or_default(),
            expected: hidden(&finding["expected"]).unwrap_or_default(),
            actual: hidden(&finding["actual"]).unwrap_or_default(),
            reproduction: finding["reproduction"].as_array().into_iter().flatten().filter_map(hidden).collect(),
            path: hidden(&finding["path"]),
            step: whole(&finding["step"], 1),
            issue_key: issues.iter().find(|(finding, _)| *finding == key).map(|(_, issue)| issue.clone()),
            repeated,
            key,
        })
        .collect()
}

/// `get_exploration`: one exploration of the project, with its steps, findings and library steps.
pub fn get(app: &App, connection: &Connection, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    report(app, connection, user, arguments, false)
}

fn report(app: &App, connection: &Connection, user: &AuthUser, arguments: &Value, findings_only: bool) -> ApiResult<Value> {
    let key = project_key_of(arguments)?;
    let run_id = run_id_of(arguments)?;
    let access = project_access(connection, user, key)?;
    let found = query_one(
        connection,
        &format!(
            "SELECT {columns}, r.explore FROM e2e_run r {NEWEST_JOB}
             WHERE r.id = ?1 AND r.project_id = ?2 AND {IS_EXPLORATION}",
            columns = item_columns()
        ),
        (run_id, access.id),
        |row| Ok((map_item(row)?, row.get::<_, String>(12)?)),
    )?;
    let Some((item, record)) = found else {
        return Err(ApiError::not_found("Exploration"));
    };
    let record: Value = serde_json::from_str(&record).unwrap_or(Value::Null);
    let secrets = Secrets::of_project(app, connection, access.id)?;
    let counts = project_findings(app, connection, access.id)?.get(&run_id).cloned().unwrap_or_default();

    let issues: Vec<(String, String)> = finding_issues(connection, user, run_id)?.into_iter().map(|issue| (issue.finding, issue.key)).collect();
    let findings = findings_of(&record, &secrets, &issues, &counts.repeated_at);
    if findings_only {
        return Ok(json!({
            "projectKey": access.key, "runId": run_id, "findings": findings,
            "findingsNotKept": item.findings_not_kept,
        }));
    }
    let library_steps = query_all(
        connection,
        "SELECT id, kind, title, version, source_step_index FROM e2e_library_step
         WHERE source_run_id = ?1 AND project_id = ?2 ORDER BY source_step_index, id",
        (run_id, access.id),
        |row| Ok(ExplorationLibraryStep { id: row.get(0)?, kind: row.get(1)?, title: row.get(2)?, version: row.get(3)?, step_index: row.get(4)? }),
    )?;
    let library_steps = library_steps.into_iter().map(|step| ExplorationLibraryStep { title: redact(&step.title, &secrets), ..step }).collect();

    let detail = ExplorationDetail {
        project_key: access.key,
        run_id: item.run_id,
        job_id: item.job_id,
        started_at: item.started_at,
        finished_at: item.finished_at,
        duration_ms: item.duration_ms,
        status: item.status,
        goal: redact(&item.goal, &secrets),
        account: item.account,
        cost_usd: item.cost_usd,
        new_findings: counts.new,
        repeated_findings: counts.repeated,
        ended: text(&record["ended"]).map(str::to_string),
        summary: text(&record["summary"]).map(|summary| redact(summary, &secrets)),
        trimmed: record.get("trimmed").filter(|trimmed| trimmed.is_object()).cloned(),
        steps: steps_of(&record, &secrets),
        findings,
        library_steps,
    };

    Ok(serde_json::to_value(detail)?)
}

/// Keep the same issue visibility, redaction and repeat classification as the full report.
pub fn findings(app: &App, connection: &Connection, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    report(app, connection, user, arguments, true)
}

pub fn artifacts(app: &App, connection: &Connection, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    let access = project_access(connection, user, project_key_of(arguments)?)?;
    let run = run_id_of(arguments)?;
    anchor(connection, access.id, run)?;
    let secrets = Secrets::of_project(app, connection, access.id)?;
    let rows = query_all(connection, "SELECT id, path, kind, size FROM e2e_artifact WHERE run_id = ?1 ORDER BY id", [run], |row| {
        let id: Id = row.get(0)?;
        Ok(json!({"id":id,"path":redact(&row.get::<_,String>(1)?,&secrets),"kind":row.get::<_,String>(2)?,
            "size":row.get::<_,i64>(3)?, "url":format!("/api/m/e2e/artifacts/{id}")}))
    })?;
    Ok(json!({"projectKey":access.key,"runId":run,"artifacts":rows}))
}

pub fn scenarios(app: &App, connection: &Connection, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    let access = project_access(connection, user, project_key_of(arguments)?)?;
    let run = run_id_of(arguments)?;
    anchor(connection, access.id, run)?;
    let secrets = Secrets::of_project(app, connection, access.id)?;
    let ids: Vec<Id> = query_all(
        connection,
        "SELECT id FROM e2e_job WHERE project_id = ?1 AND source_run_id = ?2 AND kind = 'scenarios' ORDER BY id DESC",
        (access.id, run),
        |row| row.get(0),
    )?;
    let mut jobs = Vec::new();
    for id in ids {
        let job = crate::scenarios::scenario_job(connection, id)?;
        let mut tests = job.tests;
        for test in &mut tests {
            test.title = redact(&test.title, &secrets);
            test.file = redact(&test.file, &secrets);
            test.reason = test.reason.as_deref().map(|reason| redact(reason, &secrets));
            test.finding = test.finding.as_deref().map(|key| redact(key, &secrets));
        }
        jobs.push(json!({"jobId":id,"state":job.job.state,"pullRequestNumber":job.pull_request_number,
            "pullRequestState":job.pull_request_state,"tests":tests}));
    }
    Ok(json!({"projectKey":access.key,"runId":run,"jobs":jobs}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exploration_without_a_job_ends_as_long_after_its_start_as_it_took() {
        assert_eq!(ended_at("2026-12-08T10:00:00.000Z", Some(240_000)).as_deref(), Some("2026-12-08T10:04:00.000Z"));
        assert_eq!(ended_at("2026-12-08T10:00:00+02:00", Some(1)).as_deref(), Some("2026-12-08T08:00:00.001Z"));
        assert_eq!(ended_at("2026-12-08T10:00:00.000Z", None), None);
        assert_eq!(ended_at("not a time", Some(1)), None);
    }

    #[test]
    fn a_limit_is_a_whole_number_from_one_to_fifty_and_a_run_id_may_come_as_text() {
        assert_eq!(limit_of(&json!({})).unwrap(), DEFAULT_LIMIT);
        assert_eq!(limit_of(&json!({ "limit": 50 })).unwrap(), 50);
        for bad in [json!(0), json!(51), json!(1.5), json!("3"), json!(true)] {
            assert!(limit_of(&json!({ "limit": bad })).is_err(), "{bad}");
        }

        assert_eq!(run_id_of(&json!({ "runId": 7 })).unwrap(), 7);
        assert_eq!(run_id_of(&json!({ "runId": " 7 " })).unwrap(), 7);
        assert!(run_id_of(&json!({ "runId": "seven" })).is_err());
        assert!(run_id_of(&json!({})).is_err());
    }

    #[test]
    fn null_run_ids_leave_the_list_unfiltered() {
        assert_eq!(selected_ids(&json!({"runIds": null})).unwrap(), None);
    }

    #[test]
    fn steps_and_findings_the_record_cannot_place_are_left_out() {
        let record = json!({
            "steps": [{ "index": 0, "title": "No place" }, "not a step", { "index": 2, "title": "Two", "status": "weird" }],
            "findings": [{ "kind": "note", "title": "No kind" }, { "kind": "warning", "index": 1, "severity": 9, "title": "W" }, { "id": "f", "kind": "issue", "severity": 2, "title": "I" }],
        });
        let steps = steps_of(&record, &Secrets::default());
        assert_eq!(steps.iter().map(|step| (step.index, step.title.as_str(), step.status.clone())).collect::<Vec<_>>(), vec![(2, "Two", None)]);

        let findings = findings_of(&record, &Secrets::default(), &[("f".to_string(), "WEB-7".to_string())], &[false, true, false]);
        assert_eq!(
            findings.iter().map(|finding| (finding.key.as_str(), finding.severity, finding.issue_key.as_deref(), finding.repeated)).collect::<Vec<_>>(),
            vec![("f", Some(2), Some("WEB-7"), false), ("#1", None, None, true)]
        );
    }
}
