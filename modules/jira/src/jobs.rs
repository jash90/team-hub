//! The `jira_job` table: one row per import, updated as the import goes, so its progress
//! survives the page that started it.

use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::{accounts, org_deletion};
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::json;

use crate::types::{JiraJob, JiraJobState, JiraJobStep, JiraReport};

const COLUMNS: &str = "id, kind, project_key, state, step, total, processed, error, started_by, created_at, finished_at, report";
pub const EVENT: &str = "jira.job";

/// What stands for a job where there is none.
pub const NO_JOB: Id = 0;

fn map_job(row: &rusqlite::Row) -> rusqlite::Result<JiraJob> {
    let state: String = row.get(3)?;
    let step: String = row.get(4)?;
    let report: String = row.get(11)?;

    Ok(JiraJob {
        id: row.get(0)?,
        kind: row.get(1)?,
        project_key: row.get(2)?,
        state: JiraJobState::parse(&state),
        step: JiraJobStep::parse(&step),
        total: row.get(5)?,
        processed: row.get(6)?,
        error: row.get(7)?,
        started_by: row.get(8)?,
        created_at: row.get(9)?,
        finished_at: row.get(10)?,
        report: serde_json::from_str(&report).unwrap_or_default(),
    })
}

pub fn get(connection: &Connection, id: Id) -> ApiResult<JiraJob> {
    query_one(connection, &format!("SELECT {COLUMNS} FROM jira_job WHERE id = ?1"), [id], map_job)?.ok_or_else(|| ApiError::not_found("Import"))
}

/// A job of organization `org_id`; one of another organization is no job at all.
pub fn get_in(connection: &Connection, org_id: Id, id: Id) -> ApiResult<JiraJob> {
    query_one(connection, &format!("SELECT {COLUMNS} FROM jira_job WHERE id = ?1 AND org_id = ?2"), [id, org_id], map_job)?
        .ok_or_else(|| ApiError::not_found("Import"))
}

pub fn list(connection: &Connection, org_id: Id, limit: i64) -> ApiResult<Vec<JiraJob>> {
    query_all(connection, &format!("SELECT {COLUMNS} FROM jira_job WHERE org_id = ?1 ORDER BY id DESC LIMIT ?2"), [org_id, limit], map_job)
}

/// Queues a job. One import of an organization runs at a time: two would wait for the same
/// writer anyway, and two of the same project would trip over each other. Another
/// organization's import neither holds it up nor is named to it.
pub fn create(tx: &Tx, kind: &str, project_key: &str, started_by: &AuthUser) -> ApiResult<JiraJob> {
    let busy: Option<String> = query_one(
        tx,
        "SELECT project_key FROM jira_job WHERE state IN ('queued', 'running') AND org_id = ?1 LIMIT 1",
        [started_by.org],
        |row| row.get(0),
    )?;

    if let Some(key) = busy {
        return Err(ApiError::conflict(format!("An import of {key} is still running; wait for it or cancel it")));
    }

    tx.execute(
        "INSERT INTO jira_job (kind, project_key, state, step, started_by, created_at, org_id) VALUES (?1, ?2, 'queued', 'waiting', ?3, ?4, ?5)",
        (kind, project_key, started_by.id, &tx.now, started_by.org),
    )?;

    let job = get(tx, tx.last_insert_rowid())?;
    announce(tx, &job)?;

    Ok(job)
}

/// Records the project here that job `id` imports into, once it is known.
pub fn attach(tx: &Tx, id: Id, project_id: Id) -> ApiResult<()> {
    if id != NO_JOB {
        tx.execute("UPDATE jira_job SET project_id = ?1 WHERE id = ?2", [project_id, id])?;
    }

    Ok(())
}

/// Tells the open pages that a job moved. Only administrators hear it: the import page is
/// theirs, and the project being imported may be one that not everybody will see.
fn announce(tx: &Tx, job: &JiraJob) -> ApiResult<()> {
    let org_id: Id = tx.query_row("SELECT org_id FROM jira_job WHERE id = ?1", [job.id], |row| row.get(0))?;

    tx.emit_to_owners(
        org_id,
        EVENT,
        json!({
            "jobId": job.id,
            "projectKey": job.project_key,
            "state": job.state,
            "step": job.step,
            "processed": job.processed,
            "total": job.total,
            "created": job.report.created,
            "updated": job.report.updated,
            "unchanged": job.report.unchanged,
        }),
    )
}

/// Records where a running job is, and announces it.
pub fn progress(tx: &Tx, id: Id, step: JiraJobStep, total: Option<i64>, processed: i64, report: &JiraReport) -> ApiResult<()> {
    // Issues read for a push are read without a job.
    if id == NO_JOB {
        return Ok(());
    }

    tx.execute(
        "UPDATE jira_job SET state = 'running', step = ?1, total = ?2, processed = ?3, created = ?4, updated = ?5, unchanged = ?6,
                skipped = ?7, failed = ?8, report = ?9
         WHERE id = ?10 AND state IN ('queued', 'running')",
        rusqlite::params![
            step.as_str(),
            total,
            processed,
            report.created,
            report.updated,
            report.unchanged,
            report.skipped.len() as i64,
            report.failed.len() as i64,
            serde_json::to_string(report)?,
            id
        ],
    )?;

    announce(tx, &get(tx, id)?)
}

/// Ends a job: done, failed with a reason, or cancelled.
pub fn finish(app: &App, id: Id, state: JiraJobState, error: Option<&str>) -> ApiResult<()> {
    app.write(hub_app::Actor::system("Jira"), |tx| finish_in(tx, id, state, error))?;
    // An import may have tied a project to Jira: its webhooks cover it now rather than in a minute.
    crate::registration::wake();

    Ok(())
}

/// Ends a job within a transaction that does more, so that whoever sees it end sees the rest too.
pub fn finish_in(tx: &Tx, id: Id, state: JiraJobState, error: Option<&str>) -> ApiResult<()> {
    tx.execute(
        "UPDATE jira_job SET state = ?1, step = 'finished', error = ?2, finished_at = ?3 WHERE id = ?4 AND state IN ('queued', 'running')",
        (state.as_str(), error, &tx.now, id),
    )?;

    announce(tx, &get(tx, id)?)
}

/// Whether job `id` of organization `org_id` was asked to stop. An error once the organization's data
/// can only be read (`org_deletion::is_frozen`: suspended while the job ran, say), which ends the job
/// as failed and says why; a read without a job (`NO_JOB`), which nobody can cancel, stops so too. An
/// error as well once the account of whoever started the job is suspended: it works in their name.
pub fn cancel_requested(connection: &Connection, org_id: Id, id: Id) -> ApiResult<bool> {
    org_deletion::refuse_if_frozen(connection, org_id)?;

    if id == NO_JOB {
        return Ok(false);
    }

    let Some((cancel, started_by)) =
        query_one(connection, "SELECT cancel, started_by FROM jira_job WHERE id = ?1", [id], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<Id>>(1)?)))?
    else {
        return Ok(true);
    };

    if let Some(user_id) = started_by {
        accounts::refuse_work(connection, user_id)?;
    }

    Ok(cancel)
}

/// Asks a job of organization `org_id` to stop after the page of issues it is on. What it has
/// imported stays.
pub fn request_cancel(connection: &Connection, org_id: Id, id: Id) -> ApiResult<()> {
    let changed =
        connection.execute("UPDATE jira_job SET cancel = 1 WHERE id = ?1 AND org_id = ?2 AND state IN ('queued', 'running')", [id, org_id])?;

    if changed == 0 {
        get_in(connection, org_id, id)?;

        return Err(ApiError::conflict("That import has already finished"));
    }

    Ok(())
}

/// Jobs that were running when the server stopped did not finish, and nothing will finish
/// them. Importing again continues where they left off.
pub fn fail_interrupted(connection: &Connection) -> ApiResult<usize> {
    Ok(connection.execute(
        "UPDATE jira_job SET state = 'failed', step = 'finished', finished_at = ?1,
                error = 'The server stopped while this import was running. Run it again: what was already imported is kept.'
         WHERE state IN ('queued', 'running')",
        [now_iso()],
    )?)
}
