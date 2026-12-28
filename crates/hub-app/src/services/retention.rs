//! How long what piles up is kept (TEAM-63), and the job that removes it once it is older.
//!
//! The periods are fixed: an organization cannot change them. Issue history (`change`) and the
//! journal of events (`event`), which the issue page and the activity show, are kept forever and
//! never touched here. What goes, per organization:
//!
//! - read notifications, 90 days after they were read; unread ones a year after they came;
//! - the entries of the audit log (`services::audit`), a year after they were written;
//! - the GitHub delivery log, after 30 days (the github module);
//! - the record of a GitHub App installation, 30 days after it was disconnected or uninstalled, or
//!   after GitHub last reported one nobody has connected (the github module);
//! - a CSV file uploaded from Jira, 7 days after the upload (the jira module);
//! - the transcript of finished agent runs, after 90 days (the agents module); the run itself,
//!   with its summary, stays;
//! - the recordings of test runs, after 30 days, from disk too (the e2e module); the run, its
//!   results, its screenshots and its other files stay;
//! - the log of the automation rules, 30 days after each run (the automation module);
//! - an archive of the organization's data that an owner asked for, 7 days after it was ready,
//!   from disk too, and a failed one 7 days after it was asked for (`services::exports`);
//! - a sign-in through an identity provider that came to nothing, once its 10 minutes are over, with the name
//!   and address the provider gave of somebody who never said yes (`services::sso`).
//!
//! What belongs to no organization: the log and the installations of GitHub that nobody has
//! connected, as above; accounts without a password that no organization has any more, in the next
//! round (`services::org_deletion`); and the copies of the database the server makes by itself, before a
//! start migrates it and every day, after 30 days at the latest (`services::backups`). Each holds
//! everything that was in the database, so data that went in any of these ways, or with its
//! organization, may still be in a copy for up to 30 days more. A copy somebody made with
//! `team-hub backup` stays until they delete it.
//!
//! Files removed here stop counting against the organization's storage quota (`services::storage`);
//! each round ends by counting every organization's usage again.
//!
//! The job runs on a thread of its own, at most once an hour. It deletes in small batches, each in
//! a transaction of its own, so it never holds the writing connection for long, and running it
//! again removes nothing more.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use hub_core::Id;
use rusqlite::Connection;

use crate::app::App;
use crate::db::query_all;
use crate::error::ApiResult;

/// Read notifications are kept this long after they were read.
pub const READ_NOTIFICATION_DAYS: i64 = 90;
/// Unread notifications are kept this long after they came.
pub const UNREAD_NOTIFICATION_DAYS: i64 = 365;
/// The log of deliveries from GitHub (`gh_delivery`).
pub const GITHUB_DELIVERY_DAYS: i64 = 30;
/// The record of a GitHub App installation nobody has connected (`gh_installation`), after it was
/// disconnected or uninstalled, or GitHub last reported it.
pub const GITHUB_INSTALLATION_DAYS: i64 = 30;
/// A CSV export uploaded from Jira (`jira_upload`), which waits there between its preview and its import.
pub const JIRA_UPLOAD_DAYS: i64 = 7;
/// What a finished agent run said and did, step by step (`agent_run_event`).
pub const AGENT_RUN_EVENT_DAYS: i64 = 90;
/// The recordings a test run uploaded (`e2e_artifact` of kind `video`, and the bytes on disk); an
/// exploration's stay as long as its run (TEAM-161).
pub const RECORDING_DAYS: i64 = 30;
/// What the rules of a project did, run by run (`automation_run`).
pub const AUTOMATION_RUN_DAYS: i64 = 30;
/// The entries of an organization's audit log (`org_audit`).
pub const AUDIT_DAYS: i64 = 365;

/// At most this many rows go in one transaction.
pub const BATCH: usize = 500;
/// How often the job looks for what is due.
pub const EVERY: Duration = Duration::from_secs(3600);
/// How long after start the first round waits, so that it does not add to the start itself.
const FIRST_AFTER: Duration = Duration::from_secs(60);

/// What one kind of data lost in a round: rows, and files on disk where it has any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub what: &'static str,
    pub rows: u64,
    pub files: u64,
}

impl Removed {
    pub fn rows(what: &'static str, rows: u64) -> Self {
        Self { what, rows, files: 0 }
    }
}

/// The moment `days` before `now`, written as the application writes its times, so that it
/// compares with them as text.
pub fn cutoff(now: DateTime<Utc>, days: i64) -> String {
    (now - chrono::Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Runs `batch` in a transaction of its own, again and again, until it deletes fewer than
/// [`BATCH`] rows. `batch` deletes at most `BATCH` rows and says how many it deleted. Answers
/// the total.
pub fn in_batches(app: &App, mut batch: impl FnMut(&Connection) -> ApiResult<usize>) -> ApiResult<u64> {
    let mut total = 0;

    loop {
        let deleted = app.db.write(|tx| batch(tx))?;
        total += deleted as u64;

        if deleted < BATCH {
            return Ok(total);
        }

        // Whoever waits for the writing connection gets it before the next batch.
        std::thread::yield_now();
    }
}

/// Removes what of organization `org_id` is past its period: the core's own rows, then each
/// module's, switched off or not. `None` is for rows that belong to no organization (a GitHub
/// delivery for an installation nobody has claimed). Nothing of another organization is touched.
pub fn clean_org(app: &App, org_id: Option<Id>, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
    let mut removed = Vec::new();

    if let Some(org_id) = org_id {
        removed.extend(notifications(app, org_id, now)?);
        removed.push(audit_log(app, org_id, now)?);
        removed.extend(super::exports::clean_up(app, org_id, now)?);
        removed.push(super::sso::clean_up(app, org_id, now)?);
    }

    for module in &app.modules {
        removed.extend(module.clean_up(app, org_id, now)?);
    }

    removed.retain(|entry| entry.rows > 0 || entry.files > 0);

    Ok(removed)
}

/// One round for every organization, and for what belongs to none. An organization that fails
/// is logged and the others still get their turn. Answers what each lost.
pub fn clean(app: &App, now: DateTime<Utc>) -> ApiResult<Vec<(Option<Id>, Vec<Removed>)>> {
    let orgs: Vec<Id> = app.read(|connection| query_all(connection, "SELECT id FROM organization ORDER BY id", [], |row| row.get(0)))?;
    let mut report = Vec::new();

    for org_id in orgs.into_iter().map(Some).chain([None]) {
        match clean_org(app, org_id, now) {
            Ok(removed) => {
                if !removed.is_empty() {
                    log(org_id, &removed);
                }

                report.push((org_id, removed));
            }
            Err(error) => {
                tracing::warn!("retention: organization {}: {}", label(org_id), error.message);
            }
        }
    }

    if let Err(error) = super::backups::clean_up(&app.config, now) {
        tracing::warn!("retention: copies of the database: {}", error.message);
    }

    // What went no longer counts against the quotas: the triggers took it off as the rows went.
    // Counting again from the rows puts right a total that went wrong some other way.
    match super::storage::recount(app) {
        Ok(wrong) if !wrong.is_empty() => tracing::warn!("storage: the usage of organizations {wrong:?} was counted again"),
        Ok(_) => {}
        Err(error) => tracing::warn!("storage: could not count usage again: {}", error.message),
    }

    Ok(report)
}

fn label(org_id: Option<Id>) -> String {
    org_id.map_or_else(|| "none".to_string(), |id| id.to_string())
}

fn log(org_id: Option<Id>, removed: &[Removed]) {
    let parts: Vec<String> = removed
        .iter()
        .map(|entry| if entry.files > 0 { format!("{} {} ({} files)", entry.rows, entry.what, entry.files) } else { format!("{} {}", entry.rows, entry.what) })
        .collect();

    tracing::info!("retention: organization {}: removed {}", label(org_id), parts.join(", "));
}

/// Read notifications read long ago, and unread ones that came longer ago still.
fn notifications(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
    let read_before = cutoff(now, READ_NOTIFICATION_DAYS);
    let read = in_batches(app, |tx| {
        Ok(tx.execute(
            "DELETE FROM notification WHERE id IN (
                 SELECT id FROM notification WHERE org_id = ?1 AND read_at IS NOT NULL AND read_at < ?2 ORDER BY id LIMIT ?3)",
            (org_id, &read_before, BATCH as i64),
        )?)
    })?;

    let came_before = cutoff(now, UNREAD_NOTIFICATION_DAYS);
    let unread = in_batches(app, |tx| {
        Ok(tx.execute(
            "DELETE FROM notification WHERE id IN (
                 SELECT id FROM notification WHERE org_id = ?1 AND read_at IS NULL AND created_at < ?2 ORDER BY id LIMIT ?3)",
            (org_id, &came_before, BATCH as i64),
        )?)
    })?;

    Ok(vec![Removed::rows("read notifications", read), Removed::rows("unread notifications", unread)])
}

/// The entries of the audit log written longer ago than a year.
fn audit_log(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<Removed> {
    let before = cutoff(now, AUDIT_DAYS);
    let rows = in_batches(app, |tx| {
        Ok(tx.execute(
            "DELETE FROM org_audit WHERE id IN (SELECT id FROM org_audit WHERE org_id = ?1 AND at < ?2 ORDER BY id LIMIT ?3)",
            (org_id, &before, BATCH as i64),
        )?)
    })?;

    Ok(Removed::rows("audit log entries", rows))
}

/// The job: a round now and then, on the clock given, on a thread of its own.
pub struct Janitor {
    app: App,
    clock: Box<dyn Fn() -> DateTime<Utc> + Send>,
}

impl Janitor {
    pub fn new(app: &App, clock: impl Fn() -> DateTime<Utc> + Send + 'static) -> Self {
        Self { app: app.clone(), clock: Box::new(clock) }
    }

    pub fn start(self) {
        let spawned = std::thread::Builder::new().name("retention".to_string()).spawn(move || {
            std::thread::sleep(FIRST_AFTER);

            loop {
                // Organizations whose owners asked to delete them, once the week is over (TEAM-63).
                if let Err(error) = super::org_deletion::run_due(&self.app, (self.clock)()) {
                    tracing::warn!("deleting organizations: {}", error.message);
                }

                if let Err(error) = clean(&self.app, (self.clock)()) {
                    tracing::warn!("retention: {}", error.message);
                }

                // After both, so that what they removed is not in the copy.
                if let Err(error) = super::backups::run_due(&self.app.config, &self.app.db, (self.clock)()) {
                    tracing::warn!("no daily copy of the database was made: {}", error.message);
                }

                std::thread::sleep(EVERY);
            }
        });

        if let Err(error) = spawned {
            tracing::error!("could not start the cleanup of old data: {error}");
        }
    }
}
