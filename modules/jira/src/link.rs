//! What ties a project here to its project in Jira once an import is done (TEAM-65). An import in
//! mode `copy` lets go of the tie, so that nothing is read from Jira or sent there again; one in
//! mode `sync` switches sending changes to Jira on, in the name of whoever asked for it. An owner
//! can also let go of the tie of a project imported earlier (`POST /projects/{key}/release`).
//!
//! A copy keeps the tie while an issue has not come through whole: only an import from Jira
//! reads such an issue again, and only while the project is tied to it.
//!
//! An import without a mode leaves the tie as it always did: projects imported before this stay
//! tied, and nothing here lets go of them by itself.
//!
//! Both are written to the audit log of the organization (TEAM-63) in the transaction that does
//! them, as a `SettingsChanged` entry of its Jira settings in the project, on behalf of whoever
//! asked: sending switched on as when an owner switches it on by hand, and letting go with the
//! project in Jira it was tied to. Nothing is written when either is refused.

use hub_app::db::query_one;
use hub_app::services::audit;
use hub_app::{auth, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use serde_json::{json, Value};

use crate::client;
use crate::import::{self, Options, Request, Source};
use crate::jobs;
use crate::types::{JiraImportMode, JiraJobState};
use crate::write_back;

/// Why a copy ends without letting go: what is missing can come only from Jira.
const INCOMPLETE: &str =
    "Not every issue came through whole, so the project stays tied to Jira: import it again to bring the rest, or let go of Jira in the Jira settings";

/// What sits on a project's issues, for the statements below.
const ISSUES: &str = "SELECT id FROM issue WHERE project_id = ?1";

/// Deletes everything that ties project `project_id` and its issues to Jira. The issues, comments,
/// sprints and the rest stay as they are, as the project's own. Whoever calls this has made sure
/// that nothing is being sent or imported (`write_back::let_go`). It cannot be undone, so the
/// audit log says who let go, and of which project in Jira, on behalf of whoever `tx` acts for.
pub fn release(tx: &Tx, project_id: Id) -> ApiResult<()> {
    let tied: Option<(Id, String, String)> = query_one(
        tx,
        "SELECT p.org_id, p.key, j.remote_key FROM jira_project j JOIN project p ON p.id = j.project_id WHERE j.project_id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;

    if let Some((org_id, key, remote_key)) = tied {
        let changes = json!({ "jiraProject": audit::change(remote_key, Value::Null) });

        tx.audit(org_id, AuditKind::SettingsChanged, write_back::audit_target(&key), json!({ "changes": changes }))?;
    }

    // What was here before changes went to Jira, and the things only here: nothing to remember.
    for kind in ["comment", "worklog", "attachment"] {
        tx.execute(
            &format!(
                "DELETE FROM jira_local WHERE kind = '{kind}'
                   AND local_id IN (SELECT t.id FROM {kind} t JOIN issue i ON i.id = t.issue_id WHERE i.project_id = ?1)"
            ),
            [project_id],
        )?;
    }

    for kind in ["version", "component", "sprint"] {
        tx.execute(&format!("DELETE FROM jira_local WHERE kind = '{kind}' AND local_id IN (SELECT id FROM {kind} WHERE project_id = ?1)"), [project_id])?;
    }

    tx.execute(
        "DELETE FROM jira_local WHERE kind = 'link'
           AND local_id IN (SELECT l.id FROM issue_link l JOIN issue i ON i.id IN (l.source_id, l.target_id) WHERE i.project_id = ?1)",
        [project_id],
    )?;
    tx.execute(&format!("DELETE FROM jira_local WHERE kind = 'issue' AND local_id IN ({ISSUES})"), [project_id])?;

    for table in ["jira_item", "jira_dirty", "jira_conflict", "jira_pushed_change", "jira_problem"] {
        tx.execute(&format!("DELETE FROM {table} WHERE issue_id IN ({ISSUES})"), [project_id])?;
    }

    tx.execute(&format!("DELETE FROM jira_link WHERE source_id IN ({ISSUES}) OR target_id IN ({ISSUES})"), [project_id])?;
    tx.execute(&format!("DELETE FROM jira_issue WHERE issue_id IN ({ISSUES})"), [project_id])?;

    for table in ["jira_sprint", "jira_version", "jira_component", "jira_pending", "jira_problem", "jira_creation", "jira_deleted", "jira_project"] {
        tx.execute(&format!("DELETE FROM {table} WHERE project_id = ?1"), [project_id])?;
    }

    Ok(())
}

/// Ends import job `job_id`, which is done, the way `mode` asked, in one transaction: whoever sees
/// the job done sees the tie let go of, or sending switched on. Kept in sync, the whole project is
/// then read once more, as when sending is switched on by hand: that read says what both sides
/// agree on. A copy that left an issue behind is refused, and so is a requester who no longer
/// owns the organization. An error leaves the job to be ended as failed, with the tie as the import left it.
/// A cancel asked for while the import ended the job as cancelled, with neither; and so is it refused
/// in an organization whose data can only be read by now.
pub fn finish(app: &App, job_id: Id, requester: &AuthUser, mode: JiraImportMode) -> ApiResult<()> {
    // Sending is not switched on halfway through what the worker is sending.
    let exclusive = (mode == JiraImportMode::Sync).then(write_back::exclusive);
    // Nor is the tie let go of while the worker reads the project from Jira.
    let written: Option<Id> =
        app.read(|connection| query_one(connection, "SELECT project_id FROM jira_job WHERE id = ?1", [job_id], |row| row.get::<_, Option<Id>>(0)))?.flatten();
    let letting_go = written.filter(|_| mode == JiraImportMode::Copy).map(write_back::letting_go);
    let next = app.write(requester.actor(), |tx| {
        if jobs::cancel_requested(tx, requester.org, job_id)? {
            jobs::finish_in(tx, job_id, JiraJobState::Cancelled, None)?;

            return Ok(None);
        }

        // The import may have run for hours: whoever asked for it must still own the organization.
        let requester = auth::refreshed(tx.app(), tx, requester)?
            .filter(AuthUser::is_owner)
            .ok_or_else(|| ApiError::conflict("Whoever started the import no longer owns the organization"))?;
        let project_id: Id = query_one(tx, "SELECT project_id FROM jira_job WHERE id = ?1", [job_id], |row| row.get::<_, Option<Id>>(0))?
            .flatten()
            .ok_or_else(|| ApiError::internal("the import did not say which project it wrote"))?;

        match mode {
            JiraImportMode::Copy => {
                if write_back::is_on(tx, project_id)? {
                    return Err(ApiError::conflict("Changes in this project go to Jira; switch that off first"));
                }

                // The list of what waits to be read again goes with the tie, and an issue that
                // failed without a key is not on it: only the mark the import left brings it back.
                let waiting: i64 = query_one(tx, "SELECT count(*) FROM jira_pending WHERE project_id = ?1", [project_id], |row| row.get(0))?.unwrap_or_default();

                if waiting > 0 || !jobs::get(tx, job_id)?.report.failed.is_empty() {
                    return Err(ApiError::conflict(INCOMPLETE));
                }

                release(tx, project_id)?;
                jobs::finish_in(tx, job_id, JiraJobState::Done, None)?;

                Ok(None)
            }
            JiraImportMode::Sync => {
                jobs::finish_in(tx, job_id, JiraJobState::Done, None)?;

                // Already on: the import has just merged both sides.
                if write_back::is_on(tx, project_id)? {
                    return Ok(None);
                }

                let remote_key: String = query_one(tx, "SELECT remote_key FROM jira_project WHERE project_id = ?1", [project_id], |row| row.get(0))?
                    .ok_or_else(|| ApiError::conflict("Import the project from Jira first"))?;

                // Not switched on toward another site than the one the project came from, as
                // switching it on by hand is not: the connection may have moved while it was read.
                let site = client::reach(tx, &app.config.secret_key, requester.org)?.site();

                write_back::same_site(&write_back::came_from(tx, project_id)?, &site)?;

                // In the audit log as when an owner switches it on by hand, in the requester's name.
                let before = write_back::audited_state(tx, project_id)?;
                write_back::switch_on(tx, project_id, &requester)?;
                write_back::audit_switch(tx, project_id, &before)?;

                let job = jobs::create(tx, "api", &remote_key, &requester)?;
                jobs::attach(tx, job.id, project_id)?;

                let options = Options { into_existing: true, overwrite_local: false, full: true };

                Ok(Some(Request { job_id: job.id, admin: requester, project_key: remote_key, options, mapping: None }))
            }
        }
    })?;

    drop(exclusive);
    drop(letting_go);

    if let Some(request) = next {
        let next_id = request.job_id;

        if let Err(error) = import::spawn(app, request, Source::Api) {
            tracing::error!(job = next_id, "could not start reading a project kept in sync with Jira: {}", error.message);
            jobs::finish(app, next_id, JiraJobState::Failed, Some(&error.message))?;
        }
    }

    Ok(())
}
