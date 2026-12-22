//! Whether a project's changes go to Jira, and what is noted on the way there.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hub_app::db::{query_all, query_one};
use hub_app::services::audit::{self, Target};
use hub_app::services::org_deletion::{self, WORKING_ORGS};
use hub_app::services::orgs::project_org;
use hub_app::{ApiError, ApiResult, App, AuthUser, Event, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::import::{body_digest, LABEL};
use crate::placement;
use crate::push;
use crate::registration::{self, Live};
use crate::synced::{snapshot, Synced};
use crate::types::JiraFreshness;

/// What a text of somebody else begins with in Jira, where one account writes for everybody.
const VIA: &str = "** via TeamHub:";

static EXCLUSIVE: Mutex<()> = Mutex::new(());

/// Held while a project's issues are read from Jira and written, so that an import does not read
/// half of what is being sent.
pub fn exclusive() -> MutexGuard<'static, ()> {
    EXCLUSIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

static READING: (Mutex<Vec<Id>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());

/// Held while a project that only reads Jira is read by the worker (TEAM-57): letting go of its
/// tie waits until it is dropped, so that the read does not tie the project to Jira again.
pub struct Reading(Id);

impl Drop for Reading {
    fn drop(&mut self) {
        let mut reading = READING.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        // This read only: another of the same id (of another application in this process, as in
        // tests) is still under way.
        if let Some(index) = reading.iter().position(|id| *id == self.0) {
            reading.remove(index);
        }

        drop(reading);
        READING.1.notify_all();
    }
}

/// Starts reading project `project_id`, unless `still_tied`, asked while nothing can let go of it,
/// says it was let go of meanwhile (or its changes go to Jira now).
pub fn start_reading(project_id: Id, still_tied: impl FnOnce() -> ApiResult<bool>) -> ApiResult<Option<Reading>> {
    let mut reading = READING.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    if !still_tied()? {
        return Ok(None);
    }

    reading.push(project_id);

    Ok(Some(Reading(project_id)))
}

/// Waits until project `project_id` is not being read, and keeps every read from starting until
/// what is answered is dropped: held while the tie of the project is let go of.
pub fn letting_go(project_id: Id) -> MutexGuard<'static, Vec<Id>> {
    let reading = READING.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    READING.1.wait_while(reading, |reading| reading.contains(&project_id)).unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits until project `project_id` is not being read by the worker, and holds nothing after: an
/// import waits so, its job queued already, which keeps a later read from starting (`push::pull_only`).
pub fn read_done(project_id: Id) {
    drop(letting_go(project_id));
}

/// Refuses to send a project's changes to another Jira site than the one it was imported from
/// (`came_from`, its stored address): connected to Atlassian with another site, or given another
/// address, the organization would otherwise write into the wrong Jira. A project with no address
/// stored (from a CSV file) has nothing to compare.
pub fn same_site(came_from: &str, site: &str) -> ApiResult<()> {
    let came_from = came_from.trim().trim_end_matches('/');

    if came_from.is_empty() || crate::client::origin(came_from) == crate::client::origin(site) {
        return Ok(());
    }

    Err(ApiError::conflict(format!(
        "This project came from {came_from}, and the organization's Jira is now {site}; its changes are not sent to another site. Connect the organization to {came_from} again, or switch sending off"
    )))
}

/// The address of the site a project was imported from; empty when none is known.
pub fn came_from(connection: &Connection, project_id: Id) -> ApiResult<String> {
    let base_url: Option<String> = query_one(connection, "SELECT base_url FROM jira_project WHERE project_id = ?1", [project_id], |row| row.get(0))?;

    Ok(base_url.unwrap_or_default())
}

pub fn is_on(connection: &Connection, project_id: Id) -> ApiResult<bool> {
    let on: Option<bool> = query_one(connection, "SELECT write_back FROM jira_project WHERE project_id = ?1", [project_id], |row| row.get(0))?;

    Ok(on.unwrap_or(false))
}

/// Refuses to go on for a project whose organization's data can only be read by now
/// (`org_deletion::is_frozen`): asked before each thing sent to Jira (`push::refuse_if_over`), and as what
/// was read from Jira is written here, since Jira takes a while to answer. What Jira took already is written down all the same.
pub fn refuse_if_frozen(connection: &Connection, project_id: Id) -> ApiResult<()> {
    org_deletion::refuse_if_frozen(connection, project_org(connection, project_id)?)
}

/// Refuses to let organization `org_id` be deleted while one of its imports waits or runs, or to
/// let it be asked for while the changes of one of its projects go to Jira (TEAM-63). Sending that
/// is left on where the module is switched off, for the instance or the project, sends nothing, and
/// its owners cannot reach it to switch it off; nor can the owners of an organization the instance's
/// administrator suspended (TEAM-178), which sends nothing either. The deletion switches it off itself
/// (`org_deleting`), so once asked for it does not wait for that either.
pub fn org_let_go(app: &App, connection: &Connection, org_id: Id) -> ApiResult<()> {
    let sending: Option<i64> = if app.module_enabled("jira") {
        query_one(
            connection,
            &format!(
                "SELECT 1 FROM jira_project j JOIN project p ON p.id = j.project_id
                 WHERE j.write_back = 1 AND p.org_id = ?1 AND p.org_id IN {WORKING_ORGS} AND {} LIMIT 1",
                hub_app::services::project_modules::on_in_project("jira", "p.id")
            ),
            [org_id],
            |row| row.get(0),
        )?
    } else {
        None
    };

    if sending.is_some() {
        return Err(ApiError::conflict("Changes in a project of this organization go to Jira; switch that off first"));
    }

    let importing: Option<i64> =
        query_one(connection, "SELECT 1 FROM jira_job WHERE state IN ('queued', 'running') AND org_id = ?1 LIMIT 1", [org_id], |row| row.get(0))?;

    if importing.is_some() {
        return Err(ApiError::conflict("A Jira import of this organization is running; wait until it is done or cancel it"));
    }

    Ok(())
}

/// Refuses to let a project be deleted that an import of its organization or the worker is busy
/// with, or will be.
pub fn let_go(tx: &Tx, project_id: Id) -> ApiResult<()> {
    if is_on(tx, project_id)? {
        return Err(ApiError::conflict("Changes in this project go to Jira; switch that off first"));
    }

    // A job that has not found its project yet knows it only by Jira's key.
    let importing: Option<i64> = query_one(
        tx,
        "SELECT 1 FROM jira_job WHERE state IN ('queued', 'running') AND org_id = (SELECT org_id FROM project WHERE id = ?1)
            AND (project_id = ?1
                OR project_id IS NULL AND (project_key = (SELECT key FROM project WHERE id = ?1) COLLATE NOCASE
                    OR project_key = (SELECT remote_key FROM jira_project WHERE project_id = ?1) COLLATE NOCASE))",
        [project_id],
        |row| row.get(0),
    )?;

    if importing.is_some() {
        return Err(ApiError::conflict("This project is being imported from Jira; wait until that is done or cancel it"));
    }

    Ok(())
}

/// Of `jira_project j` joined to `project p`: the projects tied to Jira that are kept in step with
/// it, those that have not switched the module off. Not those of an organization that is to be
/// deleted (TEAM-63) or suspended (TEAM-178), which nothing changes, from Jira either: neither the
/// worker nor a delivery of Jira's webhooks touches them. A project let go of (`link::release`) has no row at all.
/// The module switched off for the project's whole organization by the instance's administrator
/// counts too (`project_modules::on_in_project`).
fn tied() -> String {
    format!("{} AND p.org_id IN {WORKING_ORGS}", hub_app::services::project_modules::on_in_project("jira", "p.id"))
}

/// The projects whose changes go to Jira: id, key here, and the same in Jira.
pub fn projects(app: &App, connection: &Connection) -> ApiResult<Vec<(Id, String, String)>> {
    if !app.module_enabled("jira") {
        return Ok(Vec::new());
    }

    query_all(
        connection,
        &format!("SELECT p.id, p.key, j.remote_key FROM jira_project j JOIN project p ON p.id = j.project_id WHERE j.write_back = 1 AND {tied} ORDER BY p.id", tied = tied()),
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

/// The tied projects whose changes do not go to Jira, which the worker only reads from there
/// (TEAM-57): id, key here, and the same in Jira.
pub fn read_only(app: &App, connection: &Connection) -> ApiResult<Vec<(Id, String, String)>> {
    if !app.module_enabled("jira") {
        return Ok(Vec::new());
    }

    query_all(
        connection,
        &format!("SELECT p.id, p.key, j.remote_key FROM jira_project j JOIN project p ON p.id = j.project_id WHERE j.write_back = 0 AND {tied} ORDER BY p.id", tied = tied()),
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

/// The tied projects of organization `org_id`, as a delivery of Jira's webhooks matches them,
/// whether their changes go to Jira or not: id, key in Jira, the address of the site they were
/// imported from, and the board of Jira's they follow. Whether the module is on at all is the
/// caller's to ask.
pub fn tied_in(connection: &Connection, org_id: Id) -> ApiResult<Vec<(Id, String, String, Option<String>)>> {
    query_all(
        connection,
        &format!(
            "SELECT p.id, j.remote_key, j.base_url, j.remote_board FROM jira_project j JOIN project p ON p.id = j.project_id
             WHERE p.org_id = ?1 AND {tied} ORDER BY p.id",
            tied = tied()
        ),
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
}

/// The projects a delivery of Jira's webhooks asked to be pulled since the last call, taken: a
/// delivery that comes while they are being pulled asks again, for the round after.
pub fn wanted(app: &App) -> ApiResult<Vec<Id>> {
    let asked: Vec<Id> = app.read(|connection| query_all(connection, "SELECT project_id FROM jira_project WHERE pull_wanted = 1", [], |row| row.get(0)))?;

    if asked.is_empty() {
        return Ok(asked);
    }

    app.db.write(|tx| {
        let mut taken = Vec::new();

        for project_id in asked {
            if tx.execute("UPDATE jira_project SET pull_wanted = 0 WHERE project_id = ?1 AND pull_wanted = 1", [project_id])? > 0 {
                taken.push(project_id);
            }
        }

        Ok(taken)
    })
}

/// Notes that an issue may have something for Jira.
pub fn mark(connection: &Connection, issue_id: Id, rank: bool) -> ApiResult<()> {
    connection.execute(
        "INSERT INTO jira_dirty (issue_id, since, rank) SELECT id, ?2, ?3 FROM issue WHERE id = ?1
         ON CONFLICT (issue_id) DO UPDATE SET serial = serial + 1, rank = max(rank, ?3), tried_at = NULL",
        (issue_id, hub_app::db::now_iso(), rank),
    )?;

    Ok(())
}

/// Notes that an issue was moved between the board and the backlog.
pub fn mark_placed(connection: &Connection, issue_id: Id) -> ApiResult<()> {
    mark(connection, issue_id, false)?;
    connection.execute("UPDATE jira_dirty SET placed = 1 WHERE issue_id = ?1", [issue_id])?;

    Ok(())
}

/// Says what Jira would not take of an issue, or of the project's own (`subject` names it).
pub fn note_problem(tx: &Tx, project_id: Id, issue_id: Option<Id>, subject: &str, reason: &str) -> ApiResult<()> {
    tx.execute(
        "DELETE FROM jira_problem WHERE project_id = ?1 AND issue_id IS ?2 AND subject = ?3 AND reason != ?4",
        (project_id, issue_id, subject, reason),
    )?;
    tx.execute(
        "INSERT INTO jira_problem (project_id, issue_id, subject, reason, since) SELECT ?1, ?2, ?3, ?4, ?5
         WHERE NOT EXISTS (SELECT 1 FROM jira_problem WHERE project_id = ?1 AND issue_id IS ?2 AND subject = ?3)",
        (project_id, issue_id, subject, reason, &tx.now),
    )?;

    Ok(())
}

pub fn clear_problem(tx: &Tx, project_id: Id, issue_id: Option<Id>, subject: &str) -> ApiResult<()> {
    tx.execute("DELETE FROM jira_problem WHERE project_id = ?1 AND issue_id IS ?2 AND subject = ?3", (project_id, issue_id, subject))?;

    Ok(())
}

/// A text as it goes to Jira under another account than its author's.
pub fn signed(author: &str, text: &str) -> String {
    let name: String = author.chars().filter(|character| !matches!(character, '*' | '_' | '`' | '[' | ']' | '<' | '>' | '\\' | '\n' | '@')).collect();

    format!("**{}{VIA}\n\n{text}", name.trim())
}

/// A text of Jira's without the line `signed` put above it.
pub fn unsigned(text: &str) -> String {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));

    if first.starts_with("**") && first.trim_end().ends_with(VIA) {
        rest.trim_start_matches('\n').to_string()
    } else {
        text.to_string()
    }
}

/// How long the worker waits after a change, so that what is changed together goes together.
const SETTLE: Duration = Duration::from_secs(2);
/// How often it looks by itself: for what could not be sent, and for what changed in Jira. A
/// project whose last round failed is read again this often.
const LOOK: Duration = Duration::from_secs(60);
/// How often a tied project is read from Jira while nothing says what changed there: Jira Server
/// and Data Center, Jira Cloud with an API token, and webhooks that are not registered, failed,
/// do not cover the project or fell silent.
pub const PULL: Duration = Duration::from_secs(5 * 60);
/// How often a project the organization's working webhooks cover is read besides what they say
/// (TEAM-57): for a delivery lost on the way, and for what Jira sends no event for (the order of
/// the issues, the board and the backlog, which follow Jira's only while changes go there).
pub const SAFETY_PULL: Duration = Duration::from_secs(60 * 60);
/// How long what a session knows of a project's configuration is used.
const SESSION_KEPT: Duration = Duration::from_secs(5 * 60);

static WOKEN: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Tells the worker that there may be something to send.
pub fn wake() {
    *WOKEN.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
    WOKEN.1.notify_all();
}

/// Waits to be woken, or for as long as `LOOK`.
fn wait() {
    let woken = WOKEN.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut woken, _) = WOKEN.1.wait_timeout_while(woken, LOOK, |woken| !*woken).unwrap_or_else(|poisoned| poisoned.into_inner());

    *woken = false;
}

/// How a tied project is kept in step with Jira: by the organization's working webhooks, when they
/// cover it (`live`); never by itself when it only reads Jira and came from a file or from another
/// site than the organization's Jira now (`site`), whose project of that key is another one; on a
/// timer otherwise. A project whose changes go to Jira is read even from another site: that round
/// fails, and says why (`same_site`).
fn freshness(sends: bool, remote_key: &str, base_url: &str, site: &str, live: Option<&Live>) -> JiraFreshness {
    let base_url = base_url.trim().trim_end_matches('/');

    if live.is_some_and(|live| live.covers(remote_key, base_url)) {
        JiraFreshness::Webhooks
    } else if !sends && (base_url.is_empty() || site.is_empty() || crate::client::origin(base_url) != crate::client::origin(site)) {
        JiraFreshness::Never
    } else {
        JiraFreshness::Polling
    }
}

/// How often a tied project is read from Jira by itself: every `LOOK` while its last round failed,
/// once an hour while working webhooks cover it, every `PULL` otherwise, and never when it is not
/// read at all (not even when a webhook names it).
fn every(freshness: JiraFreshness, failing: bool) -> Option<Duration> {
    match freshness {
        JiraFreshness::Never => None,
        _ if failing => Some(LOOK),
        JiraFreshness::Webhooks => Some(SAFETY_PULL),
        JiraFreshness::Polling => Some(PULL),
    }
}

/// A tied project, as the worker decides when to read it.
struct Kept {
    id: Id,
    freshness: JiraFreshness,
    /// Its last round failed.
    failing: bool,
}

/// The tied projects the worker keeps in step with Jira, of organization `org_id` (of every one:
/// `None`), and how, at `now`. None while the module is switched off for the instance.
fn kept(app: &App, connection: &Connection, org_id: Option<Id>, now: DateTime<Utc>) -> ApiResult<Vec<Kept>> {
    if !app.module_enabled("jira") {
        return Ok(Vec::new());
    }

    let tied: Vec<(Id, Id, String, String, bool, bool)> = query_all(
        connection,
        &format!(
            "SELECT p.id, p.org_id, j.remote_key, j.base_url, j.write_back, j.write_back_error IS NOT NULL FROM jira_project j JOIN project p ON p.id = j.project_id
             WHERE {tied} AND (?1 IS NULL OR p.org_id = ?1) ORDER BY p.id",
            tied = tied()
        ),
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
    )?;
    let mut orgs: HashMap<Id, (String, Option<Live>)> = HashMap::new();
    let mut kept = Vec::with_capacity(tied.len());

    for (id, org, remote_key, base_url, sends, failing) in tied {
        if !orgs.contains_key(&org) {
            // What cannot be read of one organization does not hold up the others: its projects
            // stay on the timer.
            let site = crate::client::reach(connection, &app.config.secret_key, org).map(|reach| reach.site()).unwrap_or_else(|error| {
                tracing::error!("could not read how organization {org} reaches Jira: {}", error.message);
                String::new()
            });
            let live = registration::live(app, connection, org, now).unwrap_or_else(|error| {
                tracing::error!("could not read whether Jira's webhooks of organization {org} work: {}", error.message);
                None
            });

            orgs.insert(org, (site, live));
        }

        let (site, live) = &orgs[&org];

        kept.push(Kept { id, freshness: freshness(sends, &remote_key, &base_url, site, live.as_ref()), failing });
    }

    Ok(kept)
}

/// How each tied project of organization `org_id` is kept in step with Jira now, for its settings.
pub fn freshness_in(app: &App, connection: &Connection, org_id: Id) -> ApiResult<HashMap<Id, JiraFreshness>> {
    Ok(kept(app, connection, Some(org_id), Utc::now())?.into_iter().map(|kept| (kept.id, kept.freshness)).collect())
}

/// Of the tied projects `kept`, each with how often it is read by itself (`every`), those the next
/// round reads from Jira at `now`: the ones a delivery of Jira's webhooks named (`wanted`), and the
/// others once that long went by since they were read last (`pulled`). One that is never read is
/// not read when named either.
fn due(kept: &[(Id, Option<Duration>)], wanted: &[Id], pulled: &HashMap<Id, Instant>, now: Instant) -> Vec<Id> {
    kept.iter()
        .filter(|(id, every)| {
            every.is_some_and(|every| wanted.contains(id) || pulled.get(id).is_none_or(|at| now.saturating_duration_since(*at) > every))
        })
        .map(|(id, _)| *id)
        .collect()
}

/// The projects the worker's round reads from Jira now, when it last read each at `pulled`. The
/// marks of deliveries are taken first, so that a delivery during the pull asks again for the next
/// round.
pub fn due_now(app: &App, pulled: &HashMap<Id, Instant>) -> Vec<Id> {
    let wanted = wanted(app).unwrap_or_else(|error| {
        tracing::error!("could not read which Jira projects their webhooks named: {}", error.message);
        Vec::new()
    });

    match app.read(|connection| kept(app, connection, None, Utc::now())) {
        Ok(kept) => {
            let every: Vec<(Id, Option<Duration>)> = kept.iter().map(|kept| (kept.id, every(kept.freshness, kept.failing))).collect();

            due(&every, &wanted, pulled, Instant::now())
        }
        Err(error) => {
            tracing::error!("could not read which Jira projects to read: {}", error.message);
            Vec::new()
        }
    }
}

/// Starts the thread that keeps the projects in step with Jira.
pub fn start(app: &App) {
    // Nothing is being created any more; what was, the next import brings.
    if let Err(error) = app.db.write(|tx| Ok(tx.execute("DELETE FROM jira_creation", [])?)) {
        tracing::error!("could not give up interrupted creations in Jira: {}", error.message);
    }

    let app = app.clone();
    let started = std::thread::Builder::new().name("jira-write-back".to_string()).spawn(move || {
        let mut sessions = HashMap::new();
        let mut pulled: HashMap<Id, Instant> = HashMap::new();
        let mut opened = Instant::now();

        loop {
            wait();
            std::thread::sleep(SETTLE);

            // What a session knows of the project's configuration does not keep.
            if opened.elapsed() > SESSION_KEPT {
                sessions.clear();
                opened = Instant::now();
            }

            let due = due_now(&app, &pulled);
            let round = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| push::round(&app, &mut sessions, &|id| due.contains(&id))));

            for id in due {
                pulled.insert(id, Instant::now());
            }

            match round {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::error!("changes were not sent to Jira: {}", error.message),
                Err(_) => {
                    tracing::error!("sending changes to Jira stopped unexpectedly");
                    sessions.clear();
                }
            }
        }
    });

    if let Err(error) = started {
        tracing::error!("changes will not be sent to Jira: {error}");
    }
}

/// An event of a project whose changes go to Jira.
pub fn heard(app: &App, event: &Event) -> ApiResult<()> {
    let Some(project_id) = event.project_id else { return Ok(()) };

    // What an import or a push itself did.
    if event.actor_label.as_deref() == Some(LABEL) || !app.read(|connection| is_on(connection, project_id))? {
        return Ok(());
    }

    app.db.write(|tx| {
        match event.issue_id {
            Some(issue_id) if event.kind == "issue.placed" => mark_placed(tx, issue_id)?,
            Some(issue_id) => mark(tx, issue_id, event.kind == "issue.ranked")?,
            // Something about the project itself: what was refused of it may go now.
            None => {
                tx.execute("DELETE FROM jira_problem WHERE project_id = ?1 AND issue_id IS NULL", [project_id])?;
            }
        }

        Ok(())
    })?;
    wake();

    Ok(())
}

/// Switches sending a project's changes to Jira on. What is only here stays here, and what was
/// edited here before is for a person to decide, once it is compared with Jira.
pub fn switch_on(tx: &Tx, project_id: Id, user: &AuthUser) -> ApiResult<()> {
    let was_on = is_on(tx, project_id)?;
    let changed = tx.execute(
        "UPDATE jira_project SET write_back = 1, write_back_by = ?2, write_back_error = NULL WHERE project_id = ?1",
        (project_id, user.id),
    )?;

    if changed == 0 {
        return Err(ApiError::conflict("Import the project from Jira first"));
    }

    // Somebody else answers for it from here on; what waits to be sent goes on waiting.
    if was_on {
        wake();

        return Ok(());
    }

    // Where nothing is known to be agreed, an edit is one nobody said to send.
    tx.execute("UPDATE jira_issue SET synced = NULL WHERE issue_id IN (SELECT id FROM issue WHERE project_id = ?1)", [project_id])?;
    tx.execute(
        "INSERT OR IGNORE INTO jira_local (kind, local_id)
         SELECT 'issue', id FROM issue WHERE project_id = ?1 AND id NOT IN (SELECT issue_id FROM jira_issue)",
        [project_id],
    )?;

    for kind in ["comment", "worklog", "attachment"] {
        tx.execute(
            &format!(
                "INSERT OR IGNORE INTO jira_local (kind, local_id) SELECT '{kind}', t.id FROM {kind} t JOIN issue i ON i.id = t.issue_id
                 WHERE i.project_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM jira_item j WHERE j.issue_id = i.id AND j.kind = '{kind}' AND j.local_id = t.id)"
            ),
            [project_id],
        )?;
    }

    // Until the first read of an issue says which of its links Jira has.
    tx.execute(
        "INSERT OR IGNORE INTO jira_local (kind, local_id) SELECT 'link', l.id FROM issue_link l JOIN issue i ON i.id IN (l.source_id, l.target_id)
         WHERE i.project_id = ?1",
        [project_id],
    )?;

    // Nor what was changed here of the others: each side is taken as it is first found, and a
    // difference is for a person.
    tx.execute("DELETE FROM jira_link WHERE source_id IN (SELECT id FROM issue WHERE project_id = ?1)", [project_id])?;
    tx.execute("UPDATE jira_sprint SET snapshot = NULL WHERE project_id = ?1", [project_id])?;

    for table in ["jira_version", "jira_component"] {
        tx.execute(&format!("UPDATE {table} SET snapshot = '{{}}' WHERE project_id = ?1"), [project_id])?;
    }

    let comments: Vec<(Id, String, String, String)> = query_all(
        tx,
        "SELECT t.issue_id, t.remote_id, t.body_digest, c.body FROM jira_item t JOIN comment c ON c.id = t.local_id AND c.issue_id = t.issue_id
         JOIN issue i ON i.id = t.issue_id WHERE i.project_id = ?1 AND t.kind = 'comment' AND t.body_digest IS NOT NULL",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;

    for (issue_id, remote_id, digest, body) in comments {
        if body_digest(&body) != digest {
            // As if it was edited in Jira as well.
            tx.execute(
                "UPDATE jira_item SET remote_updated = '' WHERE issue_id = ?1 AND kind = 'comment' AND remote_id = ?2",
                (issue_id, &remote_id),
            )?;
        }
    }

    for (kind, table) in [("version", "jira_version"), ("component", "jira_component"), ("sprint", "jira_sprint")] {
        tx.execute(
            &format!(
                "INSERT OR IGNORE INTO jira_local (kind, local_id) SELECT '{kind}', id FROM {kind}
                 WHERE project_id = ?1 AND id NOT IN (SELECT {kind}_id FROM {table})"
            ),
            [project_id],
        )?;
    }

    Ok(())
}

pub fn switch_off(tx: &Tx, project_id: Id) -> ApiResult<()> {
    tx.execute("UPDATE jira_project SET write_back = 0, write_back_error = NULL WHERE project_id = ?1", [project_id])?;
    // Moves made meanwhile are not sent later: what Jira says then counts.
    placement::forget(tx, project_id)?;

    for table in ["jira_dirty", "jira_conflict", "jira_problem"] {
        tx.execute(&format!("DELETE FROM {table} WHERE issue_id IN (SELECT id FROM issue WHERE project_id = ?1)"), [project_id])?;
    }

    tx.execute("DELETE FROM jira_problem WHERE project_id = ?1", [project_id])?;
    tx.execute("DELETE FROM jira_creation WHERE project_id = ?1", [project_id])?;
    // An issue or a sprint deleted here stays deleted: the project is still read from Jira
    // (TEAM-57). Its versions and components are no longer paired with Jira's, and are made again
    // by name: switched on again, they are not taken for deleted.
    tx.execute("DELETE FROM jira_deleted WHERE project_id = ?1 AND (remote_key LIKE 'version:%' OR remote_key LIKE 'component:%')", [project_id])?;

    Ok(())
}

/// What the audit log of a project's organization (TEAM-63) names a switch of its sending, and
/// letting go of its tie, after: the organization's Jira settings, in that project.
pub(crate) fn audit_target(key: &str) -> Target {
    Target { project: Some(key.to_string()), ..Target::new("settings", None, "jira") }
}

/// Whether a project's changes go to Jira, and who they are sent for, as the audit log names it.
pub(crate) fn audited_state(connection: &Connection, project_id: Id) -> ApiResult<Value> {
    audit::row(
        connection,
        "SELECT json_object('writeBack', json(CASE WHEN j.write_back THEN 'true' ELSE 'false' END), 'writeBackBy', u.name)
         FROM jira_project j LEFT JOIN user u ON u.id = j.write_back_by WHERE j.project_id = ?1",
        project_id,
    )
}

/// Writes a switch of a project's sending, from `before` (`audited_state`) to what it is now, to
/// the audit log of its organization, on behalf of whoever `tx` acts for, when it changed whether
/// changes go to Jira or who they are sent for: an owner's switch by hand, and an import kept in
/// sync that switches it on in the name of whoever asked for it.
pub(crate) fn audit_switch(tx: &Tx, project_id: Id, before: &Value) -> ApiResult<()> {
    let changes = audit::differences(before, &audited_state(tx, project_id)?);

    if changes.is_empty() {
        return Ok(());
    }

    let (org_id, key): (Id, String) = query_one(tx, "SELECT org_id, key FROM project WHERE id = ?1", [project_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .ok_or_else(|| ApiError::not_found("Project"))?;

    tx.audit(org_id, AuditKind::SettingsChanged, audit_target(&key), json!({ "changes": changes }))
}

/// What a person decided of a field both sides changed: the value here is sent, or Jira's is
/// taken.
pub fn decide(tx: &Tx, issue_id: Id, field: &str, keep_here: bool) -> ApiResult<()> {
    let remote: String = query_one(tx, "SELECT remote FROM jira_conflict WHERE issue_id = ?1 AND field = ?2", (issue_id, field), |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Conflict"))?;
    let remote: Value = serde_json::from_str(&remote)?;

    if let Some(comment_id) = field.strip_prefix("comment:").and_then(|id| id.parse::<Id>().ok()) {
        if keep_here {
            // Jira's later text is known now, and the one here goes over it.
            tx.execute(
                "UPDATE jira_item SET remote_updated = ?1 WHERE issue_id = ?2 AND kind = 'comment' AND local_id = ?3",
                (remote["updated"].as_str(), issue_id, comment_id),
            )?;
        } else {
            let text = remote["text"].as_str().unwrap_or_default();

            tx.execute("UPDATE comment SET body = ?1, updated_at = ?2 WHERE id = ?3", (text, &tx.now, comment_id))?;
            tx.execute(
                "UPDATE jira_item SET remote_updated = ?1, body_digest = ?2 WHERE issue_id = ?3 AND kind = 'comment' AND local_id = ?4",
                (remote["updated"].as_str(), body_digest(text), issue_id, comment_id),
            )?;
            hub_app::services::issues::reindex_issue(tx, issue_id)?;
        }
    } else {
        let mut synced = Synced::load(tx, issue_id)?.unwrap_or_default();

        if keep_here {
            // Only changed here: it goes to Jira.
            synced.local.insert(field.to_string(), remote.clone());
            synced.remote.insert(field.to_string(), remote);
        } else {
            // Only changed in Jira: the next read brings it.
            let here = snapshot(tx, issue_id)?.remove(field).unwrap_or(Value::Null);

            synced.local.insert(field.to_string(), here);
            synced.remote.insert(field.to_string(), json!({ "unknown": true }));
        }

        synced.store(tx, issue_id)?;
        // To be read even where there is nothing to send.
        tx.execute("UPDATE jira_issue SET remote_updated = NULL WHERE issue_id = ?1", [issue_id])?;
    }

    tx.execute("DELETE FROM jira_conflict WHERE issue_id = ?1 AND field = ?2", (issue_id, field))?;
    mark(tx, issue_id, false)?;

    Ok(())
}

/// Lets what Jira would not take, in a project of organization `org_id`, be sent once more.
pub fn try_again(tx: &Tx, org_id: Id, problem_id: Id) -> ApiResult<()> {
    let (issue_id, subject): (Option<Id>, String) = query_one(
        tx,
        "SELECT b.issue_id, b.subject FROM jira_problem b JOIN project p ON p.id = b.project_id WHERE b.id = ?1 AND p.org_id = ?2",
        [problem_id, org_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?
    .ok_or_else(|| ApiError::not_found("Problem"))?;

    tx.execute("DELETE FROM jira_problem WHERE id = ?1", [problem_id])?;

    match issue_id {
        Some(issue_id) if subject == "board" => placement::try_again(tx, issue_id),
        Some(issue_id) => mark(tx, issue_id, subject == "rank"),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_comes_back_as_it_went_out() {
        for text in ["Looks good", "- one\n- two", "**bold** start\n\nmore", ""] {
            assert_eq!(unsigned(&signed("Anna *Nowak*", text)), text);
        }

        assert_eq!(unsigned("**bold** via TeamHub: not a line of its own"), "**bold** via TeamHub: not a line of its own");
        assert!(signed("Anna *Nowak*", "x").starts_with("**Anna Nowak** via TeamHub:\n\n"));
    }

    #[test]
    fn a_project_a_webhook_named_is_read_at_the_next_round_and_only_that_one() {
        let now = Instant::now();
        let pulled: HashMap<Id, Instant> = [(1, now), (2, now), (3, now)].into_iter().collect();
        let polled = |ids: &[Id]| ids.iter().map(|id| (*id, Some(PULL))).collect::<Vec<_>>();

        // All read just now: only the named one is read again.
        assert_eq!(due(&polled(&[1, 2, 3]), &[2], &pulled, now), vec![2]);
        assert_eq!(due(&polled(&[1, 2, 3]), &[], &pulled, now), Vec::<Id>::new());
        // Named, but no longer tied (let go of meanwhile, or switched off): not read.
        assert_eq!(due(&polled(&[1, 3]), &[2], &pulled, now), Vec::<Id>::new());
        // Never read yet: read anyway.
        assert_eq!(due(&polled(&[1, 4]), &[], &pulled, now), vec![4]);
        // Named, but never read by itself (it came from a file): not read either.
        assert_eq!(due(&[(2, None), (5, None)], &[2], &pulled, now), Vec::<Id>::new());
    }

    #[test]
    fn working_webhooks_make_the_timer_hourly_and_anything_else_keeps_five_minutes() {
        let now = Instant::now();
        let ten_minutes_ago = now - Duration::from_secs(10 * 60);
        let two_hours_ago = now - Duration::from_secs(2 * 60 * 60);
        let pulled: HashMap<Id, Instant> = [(1, ten_minutes_ago), (2, ten_minutes_ago), (3, two_hours_ago), (4, ten_minutes_ago)].into_iter().collect();
        let kept = [
            (1, every(JiraFreshness::Webhooks, false)),
            (2, every(JiraFreshness::Polling, false)),
            (3, every(JiraFreshness::Webhooks, false)),
            (4, every(JiraFreshness::Never, false)),
        ];

        // Read ten minutes ago: due on the 5-minute timer, not while webhooks work; an hour later
        // the safety check reads it all the same.
        assert_eq!(due(&kept, &[], &pulled, now), vec![2, 3]);
        assert_eq!(every(JiraFreshness::Webhooks, false), Some(Duration::from_secs(60 * 60)));
        assert_eq!(every(JiraFreshness::Polling, false), Some(Duration::from_secs(5 * 60)));
        // A failing project is tried again after a minute, webhooks or not.
        assert_eq!(every(JiraFreshness::Webhooks, true), Some(LOOK));
        assert_eq!(every(JiraFreshness::Never, true), None);
    }

    #[test]
    fn letting_go_of_a_tie_waits_for_the_read_of_that_project_and_a_read_of_a_project_let_go_of_does_not_start() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        // Ids no other test uses: what is being read is one list for the whole process.
        assert!(start_reading(9_000_001, || Ok(false)).unwrap().is_none());

        let reading = start_reading(9_000_002, || Ok(true)).unwrap().expect("a read");
        let let_go = Arc::new(AtomicBool::new(false));
        let waiting = {
            let let_go = let_go.clone();

            std::thread::spawn(move || {
                let _held = letting_go(9_000_002);
                let_go.store(true, Ordering::SeqCst);
            })
        };

        // Another project is let go of at once.
        drop(letting_go(9_000_003));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!let_go.load(Ordering::SeqCst), "let go of while it was being read");

        drop(reading);
        waiting.join().unwrap();
        assert!(let_go.load(Ordering::SeqCst));

        // Whether it is still tied is asked only once nothing is letting go of it.
        let held = letting_go(9_000_004);
        let asked = Arc::new(AtomicBool::new(false));
        let starting = {
            let asked = asked.clone();

            std::thread::spawn(move || {
                start_reading(9_000_004, || {
                    asked.store(true, Ordering::SeqCst);
                    Ok(true)
                })
                .unwrap()
                .is_some()
            })
        };

        std::thread::sleep(Duration::from_millis(200));
        assert!(!asked.load(Ordering::SeqCst), "asked while it was being let go of");

        drop(held);
        assert!(starting.join().unwrap());
        assert!(asked.load(Ordering::SeqCst));
    }

    #[test]
    fn only_a_project_that_reads_jira_from_a_file_or_another_site_is_never_read() {
        const SITE: &str = "https://acme.atlassian.net";

        assert_eq!(freshness(false, "WEB", SITE, SITE, None), JiraFreshness::Polling);
        assert_eq!(freshness(true, "WEB", SITE, SITE, None), JiraFreshness::Polling);
        assert_eq!(freshness(false, "WEB", "", SITE, None), JiraFreshness::Never);
        assert_eq!(freshness(false, "WEB", "https://elsewhere.atlassian.net/", SITE, None), JiraFreshness::Never);
        // Sending to another site fails, and says so: it stays on the timer.
        assert_eq!(freshness(true, "WEB", "https://elsewhere.atlassian.net", SITE, None), JiraFreshness::Polling);
        // Jira Server or Data Center: its address is the site.
        assert_eq!(freshness(false, "WEB", "https://jira.example.com/", "https://jira.example.com", None), JiraFreshness::Polling);
    }
}
