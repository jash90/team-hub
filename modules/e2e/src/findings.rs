//! Findings of an exploration filed as issues (TEAM-28, `docs/e2e-jobs.md` → "Exploring the app"):
//! each issue made from a finding is remembered with it (`e2e_finding_issue`), so the report shows
//! the issue instead of "Create issue", also after a reload, and filing all the findings at once
//! skips those that already have one.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};

use hub_app::access::{project_access_by_id, visible_projects};
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::create_issue;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{Id, IssuePatch, NewIssue, StatusCategory};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::model::run_by_id;
use crate::types::{E2eFileFindings, E2eFindingFailure, E2eFindingIssue, E2eFindingIssues};

/// The most findings one request files.
pub const MAX_FINDINGS: usize = 200;

/// The key a finding of `run.explore` is known by: its `id`, else `#` and its `index` (else its
/// place in the list). None for what the report does not list as a finding: anything but an object
/// of kind `issue` or `warning` (`findingOf` of the web app reads it the same way, `findingKey`).
pub fn finding_key(finding: &Value, position: usize) -> Option<String> {
    let kind = finding.get("kind").and_then(Value::as_str);

    if !finding.is_object() || !matches!(kind, Some("issue" | "warning")) {
        return None;
    }

    if let Some(id) = finding.get("id").and_then(Value::as_str).filter(|id| !id.trim().is_empty()) {
        return Some(id.to_string());
    }

    let index = finding.get("index").and_then(Value::as_u64).map(|index| index as usize).unwrap_or(position);

    Some(format!("#{index}"))
}

/// The keys of the findings a record of an exploration lists.
pub fn finding_keys(explore: &Value) -> Vec<String> {
    match explore.get("findings") {
        Some(Value::Array(findings)) => findings.iter().enumerate().filter_map(|(position, finding)| finding_key(finding, position)).collect(),
        _ => Vec::new(),
    }
}

/// The issues findings of the run were filed as, limited to those `viewer` may see: an issue may
/// have moved to another project since. A deleted issue took its row with it.
pub fn finding_issues(connection: &Connection, viewer: &AuthUser, run_id: Id) -> ApiResult<Vec<E2eFindingIssue>> {
    let (visible, mut params) = visible_projects(viewer, "i.project_id");
    params.insert(0, rusqlite::types::Value::Integer(run_id));

    query_all(
        connection,
        &format!(
            "SELECT f.finding_key, i.key, i.summary, s.name, s.category
             FROM e2e_finding_issue f JOIN issue i ON i.id = f.issue_id JOIN status s ON s.id = i.status_id
             WHERE f.run_id = ? AND {visible}
             ORDER BY f.created_at, f.rowid"
        ),
        rusqlite::params_from_iter(params),
        |row| {
            let category: String = row.get(4)?;

            Ok(E2eFindingIssue {
                finding: row.get(0)?,
                key: row.get(1)?,
                summary: row.get(2)?,
                status: row.get(3)?,
                category: StatusCategory::parse(&category).unwrap_or(StatusCategory::Todo),
            })
        },
    )
}

/// The project of the run, as (id, key), for a caller who may edit it; a run of a project the
/// caller does not see is not found.
fn editable_run(connection: &Connection, user: &AuthUser, run_id: Id) -> ApiResult<(Id, String)> {
    let (_, project_id) = run_by_id(connection, run_id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    let access = project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Run"))?;
    access.require_edit()?;

    Ok((project_id, access.key))
}

/// The findings being filed right now, per database, as (run, finding key). In a project whose
/// keys another system gives out, `write_creating` creates the issue there before the link is
/// written here, so two requests filing one finding at once would both create it there; one
/// waits for the other instead, and then finds the link.
static FILING: LazyLock<(Mutex<HashSet<(PathBuf, Id, String)>>, Condvar)> = LazyLock::new(|| (Mutex::new(HashSet::new()), Condvar::new()));

/// A finding's turn to be filed; the next request for it waits until this is dropped.
struct Turn {
    key: (PathBuf, Id, String),
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (filing, freed) = &*FILING;

        filing.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
        freed.notify_all();
    }
}

fn turn(app: &App, run_id: Id, finding: &str) -> Turn {
    let key = (app.config.database_path(), run_id, finding.to_string());
    let (filing, freed) = &*FILING;
    let mut taken = filing.lock().unwrap_or_else(PoisonError::into_inner);

    while taken.contains(&key) {
        taken = freed.wait(taken).unwrap_or_else(PoisonError::into_inner);
    }

    taken.insert(key.clone());

    Turn { key }
}

/// Files findings of the run's exploration as issues of its project, each linked to its finding
/// in the transaction that makes it: a finding never gets an issue it is not linked to, and one
/// that fails leaves the others made. A finding that already has an issue gets no other, also
/// when two requests file it at once (`turn`).
pub fn file_findings(app: &App, user: &AuthUser, run_id: Id, request: &E2eFileFindings) -> ApiResult<E2eFindingIssues> {
    let (project_id, project_key, known) = app.read(|connection| {
        let (project_id, project_key) = editable_run(connection, user, run_id)?;
        let explore: Option<String> = query_one(connection, "SELECT explore FROM e2e_run WHERE id = ?1", [run_id], |row| row.get(0))?.flatten();
        let known = explore.and_then(|text| serde_json::from_str::<Value>(&text).ok()).map(|record| finding_keys(&record)).unwrap_or_default();

        Ok((project_id, project_key, known))
    })?;

    if known.is_empty() {
        return Err(ApiError::bad_request("This run has no findings to file"));
    }

    if request.findings.is_empty() {
        return Err(ApiError::bad_request("Pick at least one finding to file"));
    }

    if request.findings.len() > MAX_FINDINGS {
        return Err(ApiError::bad_request(format!("At most {MAX_FINDINGS} findings can be filed at once")));
    }

    for draft in &request.findings {
        if !known.contains(&draft.finding) {
            return Err(ApiError::bad_request(format!("This run has no finding {}", draft.finding)));
        }

        if draft.summary.trim().is_empty() {
            return Err(ApiError::bad_request("Every finding needs a summary"));
        }
    }

    if let Some(type_id) = request.type_id {
        let level: Option<String> =
            app.read(|connection| query_one(connection, "SELECT level FROM issue_type WHERE id = ?1 AND project_id = ?2", (type_id, project_id), |row| row.get(0)))?;

        match level.as_deref() {
            None => return Err(ApiError::bad_request("That issue type does not belong to this project")),
            Some("standard") => {}
            Some(_) => return Err(ApiError::bad_request("A finding is filed as an issue of a standard type, not an epic or a subtask")),
        }
    }

    let mut outcome = E2eFindingIssues::default();
    let mut asked: HashSet<&str> = HashSet::new();
    let mut created: Vec<String> = Vec::new();

    for draft in &request.findings {
        if !asked.insert(draft.finding.as_str()) {
            outcome.skipped.push(draft.finding.clone());

            continue;
        }

        let _turn = turn(app, run_id, &draft.finding);
        // Run twice in a project whose keys another system gives out: all of it in the transaction.
        let filed = app.write_creating(user.actor(), |tx| {
            editable_run(tx, user, run_id)?;

            let linked: Option<Id> = query_one(
                tx,
                "SELECT f.issue_id FROM e2e_finding_issue f JOIN issue i ON i.id = f.issue_id WHERE f.run_id = ?1 AND f.finding_key = ?2",
                (run_id, &draft.finding),
                |row| row.get(0),
            )?;

            if linked.is_some() {
                return Ok(false);
            }

            let fields = IssuePatch { summary: Some(draft.summary.clone()), description: Some(draft.description.clone()), type_id: request.type_id, ..Default::default() };
            let issue_id = create_issue(tx, user.org, &NewIssue { project_key: project_key.clone(), fields })?;

            tx.execute(
                "INSERT INTO e2e_finding_issue (run_id, finding_key, issue_id, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (run_id, finding_key) DO UPDATE SET issue_id = excluded.issue_id, created_by = excluded.created_by, created_at = excluded.created_at",
                (run_id, &draft.finding, issue_id, tx.actor.user_id, &tx.now),
            )?;
            // The run's page shows the issue in place of the button, wherever it is open.
            tx.emit("e2e.run", Some(project_id), None, json!({ "runId": run_id, "finding": draft.finding }))?;

            Ok(true)
        });

        match filed {
            Ok(true) => created.push(draft.finding.clone()),
            Ok(false) => outcome.skipped.push(draft.finding.clone()),
            Err(error) => outcome.failed.push(E2eFindingFailure { finding: draft.finding.clone(), error: error.message }),
        }
    }

    let issues = app.read(|connection| finding_issues(connection, user, run_id))?;
    outcome.created = created.iter().filter_map(|finding| issues.iter().find(|issue| &issue.finding == finding).cloned()).collect();

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finding_is_known_by_its_id_else_by_its_index_and_only_an_issue_or_a_warning_is_one() {
        let record = json!({ "findings": [
            { "id": "f-1", "index": 0, "kind": "issue" },
            { "index": 4, "kind": "warning" },
            { "id": "  ", "kind": "issue" },
            { "id": "f-9", "kind": "note" },
            "not a finding",
            { "id": "f-5", "index": 5, "kind": "warning" },
        ] });

        assert_eq!(finding_keys(&record), vec!["f-1", "#4", "#2", "f-5"]);
        assert_eq!(finding_keys(&json!({ "findings": "none" })), Vec::<String>::new());
        assert_eq!(finding_keys(&json!({})), Vec::<String>::new());
    }
}
