//! Whether a project's changes go to Jira, and what is noted on the way there.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hub_app::db::{query_all, query_one};
use hub_app::services::audit::{self, Target};
use hub_app::{ApiError, ApiResult, App, AuthUser, Event, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::import::{body_digest, LABEL};
use crate::placement;
use crate::push;
use crate::synced::{snapshot, Synced};

/// What a text of somebody else begins with in Jira, where one account writes for everybody.
const VIA: &str = "** via TeamHub:";

static EXCLUSIVE: Mutex<()> = Mutex::new(());

/// Held while a project's issues are read from Jira and written, so that an import does not read
/// half of what is being sent.
pub fn exclusive() -> MutexGuard<'static, ()> {
    EXCLUSIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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

/// Refuses to let organization `org_id` be deleted while one of its imports waits or runs, or to
/// let it be asked for while the changes of one of its projects go to Jira (TEAM-63). Sending that
/// is left on where the module is switched off, for the instance or the project, sends nothing, and
/// its owners cannot reach it to switch it off; the deletion switches it off itself
/// (`org_deleting`), so once asked for it does not wait for that either.
pub fn org_let_go(app: &App, connection: &Connection, org_id: Id) -> ApiResult<()> {
    let sending: Option<i64> = if app.module_enabled("jira") {
        query_one(
            connection,
            &format!(
                "SELECT 1 FROM jira_project j JOIN project p ON p.id = j.project_id JOIN organization o ON o.id = p.org_id
                 WHERE j.write_back = 1 AND p.org_id = ?1 AND o.delete_after IS NULL AND {} LIMIT 1",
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

/// Of `jira_project j` joined to `project p`: the projects the worker sends and pulls, those whose
/// changes go to Jira and that have not switched the module off. Not those of an organization that
/// is to be deleted (TEAM-63), which nothing changes, from Jira either: neither the worker nor a
/// delivery of Jira's webhooks touches them.
const PULLED: &str = "j.write_back = 1 AND p.id NOT IN (SELECT project_id FROM project_module_off WHERE module_id = 'jira')
    AND p.org_id IN (SELECT id FROM organization WHERE delete_after IS NULL)";

/// The projects whose changes go to Jira: id, key here, and the same in Jira.
pub fn projects(app: &App, connection: &Connection) -> ApiResult<Vec<(Id, String, String)>> {
    if !app.module_enabled("jira") {
        return Ok(Vec::new());
    }

    query_all(
        connection,
        &format!("SELECT p.id, p.key, j.remote_key FROM jira_project j JOIN project p ON p.id = j.project_id WHERE {PULLED} ORDER BY p.id"),
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

/// The same projects of organization `org_id`, as a delivery of Jira's webhooks matches them: id,
/// key in Jira, the address of the site they were imported from, and the board of Jira's they
/// follow. Whether the module is on at all is the caller's to ask.
pub fn pulled_in(connection: &Connection, org_id: Id) -> ApiResult<Vec<(Id, String, String, Option<String>)>> {
    query_all(
        connection,
        &format!(
            "SELECT p.id, j.remote_key, j.base_url, j.remote_board FROM jira_project j JOIN project p ON p.id = j.project_id
             WHERE p.org_id = ?1 AND {PULLED} ORDER BY p.id"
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
/// How often it looks by itself: for what could not be sent, and for what changed in Jira.
const LOOK: Duration = Duration::from_secs(60);
const PULL: Duration = Duration::from_secs(5 * 60);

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

/// The projects the last round of which failed.
fn failing(connection: &Connection) -> ApiResult<Vec<Id>> {
    query_all(connection, "SELECT project_id FROM jira_project WHERE write_back = 1 AND write_back_error IS NOT NULL", [], |row| row.get(0))
}

/// Of the projects `all`, those the next round reads from Jira: the ones a delivery of Jira's
/// webhooks named (`wanted`), and the others once `PULL` went by since they were read last
/// (`pulled`), or `LOOK` for those whose last round failed.
fn due(all: &[Id], failing: &[Id], wanted: &[Id], pulled: &HashMap<Id, Instant>) -> Vec<Id> {
    all.iter()
        .copied()
        .filter(|id| wanted.contains(id) || pulled.get(id).is_none_or(|at| at.elapsed() > if failing.contains(id) { LOOK } else { PULL }))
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

    match app.read(|connection| Ok((projects(app, connection)?, failing(connection)?))) {
        Ok((all, failing)) => due(&all.into_iter().map(|(id, _, _)| id).collect::<Vec<_>>(), &failing, &wanted, pulled),
        Err(_) => Vec::new(),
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
            if opened.elapsed() > PULL {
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
    tx.execute("DELETE FROM jira_deleted WHERE project_id = ?1", [project_id])?;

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

        // All read just now: only the named one is read again.
        assert_eq!(due(&[1, 2, 3], &[], &[2], &pulled), vec![2]);
        assert_eq!(due(&[1, 2, 3], &[], &[], &pulled), Vec::<Id>::new());
        // Named, but no longer pulled (its sending was switched off meanwhile): not read.
        assert_eq!(due(&[1, 3], &[], &[2], &pulled), Vec::<Id>::new());
        // Never read yet: read anyway.
        assert_eq!(due(&[1, 4], &[], &[], &pulled), vec![4]);
    }
}
