//! Carrying out the rules (`run_due`).
//!
//! The journal of events (`event`) is written in the transaction of the change it tells of, so it
//! has every change that happened and none that did not. Each rule remembers the last event it
//! dealt with (`automation_rule.seen_event`) and goes on from there. Acting on an event, noting
//! that in the rule's log and moving `seen_event` past it are one transaction, which first claims
//! the event (`claim`): whoever comes second, another thread or the server started again after it
//! stopped half-way, finds it taken or not begun, never half-done.
//!
//! What a rule does is signed `ACTOR`, and no rule looks at an event so signed, so rules never set
//! each other off. Nor does any look at what comes from Jira: it is read in without these events
//! (`services::issues::import`).

mod delivery;

use std::panic::AssertUnwindSafe;

use hub_app::access::{project_access_by_id, visible_projects};
use hub_app::auth::acting_in;
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::{add_comment, patch_with_sets, require_user, update_issue, BulkSets};
use hub_app::services::notifications::notify;
use hub_app::services::org_deletion::WORKING_ORGS;
use hub_app::services::orgs::project_org;
use hub_app::services::project_modules::on_in_project;
use hub_app::services::search;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::{Id, IssuePatch};
use rusqlite::types::Value as Sql;
use rusqlite::{params_from_iter, Connection};
use serde_json::Value;

use crate::rules;
use crate::types::{AutomationAction, AutomationRule};
use crate::MODULE;

/// Who the issue's history and the journal name for what a rule does.
pub const ACTOR: &str = "Automation";
/// How many events of a rule are read at once.
const BATCH: usize = 100;
/// A rule that waits for something rare is moved on after this many events of others, so that it
/// does not look through all of them again each time.
const LAG: Id = 1000;
/// So many failures in a row switch the rule off.
const MAX_FAILURES: i64 = 5;

/// An event a rule may have to act on.
struct Happened {
    id: Id,
    issue_id: Id,
    payload: Value,
}

fn lost() -> ApiError {
    ApiError::forbidden("Whoever last saved this rule can no longer change issues in this project; save it again to run it with your access")
}

fn gave_up() -> ApiError {
    ApiError::conflict("It failed five times in a row")
}

/// `work`, with a panic in it made an error, so that one rule's trouble stays its own.
fn caught<T>(work: impl FnOnce() -> ApiResult<T>) -> ApiResult<T> {
    std::panic::catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(ApiError::internal("a rule panicked")))
}

fn newest_event(connection: &Connection) -> ApiResult<Id> {
    Ok(connection.query_row("SELECT coalesce(max(id), 0) FROM event", [], |row| row.get(0))?)
}

/// The rules (rows of `automation_rule`) that act now: switched on, in a project that has the
/// module on and is not archived, of an organization that is at work. The setting is asked
/// besides `App::module_enabled` because it changes in a transaction, and that only after it.
fn at_work() -> String {
    format!(
        "enabled = 1 AND NOT EXISTS (SELECT 1 FROM setting WHERE key = 'module:{MODULE}' AND value = 'false')
         AND project_id IN (SELECT p.id FROM project p WHERE p.archived = 0 AND p.org_id IN {WORKING_ORGS} AND {})",
        on_in_project(MODULE, "p.id")
    )
}

/// Has every rule act on the events it has not dealt with yet. What the worker does each time it
/// wakes; it may run in several threads at once.
pub fn run_due(app: &App) -> ApiResult<()> {
    run_until(app, &|| false)
}

/// `run_due`, given up between two issues once `stop` says so.
pub fn run_until(app: &App, stop: &dyn Fn() -> bool) -> ApiResult<()> {
    if !app.module_enabled(MODULE) {
        return Ok(());
    }

    // The newest event is read first: whatever comes later is for the next time.
    let newest = app.read(newest_event)?;
    let due: Vec<Id> = app.read(|connection| {
        query_all(connection, &format!("SELECT id FROM automation_rule WHERE seen_event < ?1 AND {} ORDER BY id", at_work()), [newest], |row| row.get(0))
    })?;

    for rule_id in due {
        // One rule that cannot go on leaves the others alone, and is tried again next time.
        if let Err(error) = caught(|| run_rule(app, rule_id, newest, stop)) {
            tracing::warn!("automation: rule {rule_id}: {}", error.for_log());
        }
    }

    delivery::flush(app, stop)
}

fn run_rule(app: &App, rule_id: Id, newest: Id, stop: &dyn Fn() -> bool) -> ApiResult<()> {
    loop {
        let (rule, seen, events) = app.read(|connection| {
            let rule = rules::load(connection, rule_id)?;
            let seen: Id = connection.query_row("SELECT seen_event FROM automation_rule WHERE id = ?1", [rule_id], |row| row.get(0))?;
            let events = events_between(connection, &rule, seen, newest)?;

            Ok((rule, seen, events))
        })?;
        let mut dealt_with = seen;

        for event in &events {
            if stop() {
                return move_on(app, rule_id, dealt_with);
            }

            if let Err(error) = deal_with(app, &rule, event) {
                move_on(app, rule_id, dealt_with)?;

                return Err(error);
            }

            dealt_with = event.id;
        }

        if events.is_empty() {
            return if newest - seen < LAG { Ok(()) } else { move_on(app, rule_id, newest) };
        }

        move_on(app, rule_id, dealt_with)?;

        if events.len() < BATCH {
            return Ok(());
        }
    }
}

/// The oldest events after `seen` that the rule's trigger could wait for, no rule's own among them.
fn events_between(connection: &Connection, rule: &AutomationRule, seen: Id, newest: Id) -> ApiResult<Vec<Happened>> {
    query_all(
        connection,
        "SELECT id, issue_id, payload FROM event
         WHERE project_id = ?1 AND id > ?2 AND id <= ?3 AND kind = ?4 AND issue_id IS NOT NULL AND NOT (actor_id IS NULL AND actor_label IS ?5)
         ORDER BY id LIMIT ?6",
        (rule.project_id, seen, newest, rule.trigger.event(), ACTOR, BATCH as i64),
        |row| Ok(Happened { id: row.get(0)?, issue_id: row.get(1)?, payload: serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default() }),
    )
}

/// Notes that the rule has dealt with every event up to `event_id`.
fn move_on(app: &App, rule_id: Id, event_id: Id) -> ApiResult<()> {
    app.db.write(|tx| {
        tx.execute(
            "UPDATE automation_rule SET seen_event = ?2 WHERE id = ?1 AND seen_event < ?2 AND ?2 <= (SELECT coalesce(max(id), 0) FROM event)",
            (rule_id, event_id),
        )?;

        Ok(())
    })
}

/// Acts on the event if the rule takes it. The issue is looked at without the writing connection
/// first, so that the many the rule does not take cost nobody a wait.
fn deal_with(app: &App, rule: &AutomationRule, event: &Happened) -> ApiResult<()> {
    if !rule.trigger.takes(&event.payload) {
        return Ok(());
    }

    let taken = caught(|| {
        app.read(|connection| match acting(connection, rule)? {
            Some(user) => takes(app, connection, &user, rule, event.issue_id),
            // `act` says so, and switches the rule off.
            None => Ok(true),
        })
    });

    match taken {
        Ok(false) => Ok(()),
        // What went wrong here goes wrong in `act` too, which notes it as a failed run.
        _ => act(app, rule.id, event),
    }
}

/// Whoever last saved the rule, acting in the project's organization with the rights they have
/// there now; `None` once they may not change its issues, or their account is gone.
fn acting(connection: &Connection, rule: &AutomationRule) -> ApiResult<Option<AuthUser>> {
    let Some(user) = acting_in(connection, rule.run_as_id, project_org(connection, rule.project_id)?)? else { return Ok(None) };
    let user = user.through(MODULE);

    match project_access_by_id(connection, &user, rule.project_id) {
        Ok(access) => Ok(access.can_edit().then_some(user)),
        Err(error) if error.status.is_server_error() => Err(error),
        Err(_) => Ok(None),
    }
}

/// Whether the issue, as it is now, is still in the rule's project and is what the condition asks for.
fn takes(app: &App, connection: &Connection, user: &AuthUser, rule: &AutomationRule, issue_id: Id) -> ApiResult<bool> {
    let condition = search::compile(app, connection, user, &rule.condition)
        .map_err(|error| ApiError::bad_request(format!("The condition cannot be understood at character {}: {}", error.position + 1, error.message)))?;
    let (visible, seen) = visible_projects(user, "i.project_id");
    let mut params = vec![Sql::Integer(issue_id), Sql::Integer(rule.project_id)];
    params.extend(seen);
    params.extend(condition.params);

    let found: Option<i64> = query_one(
        connection,
        &format!("SELECT 1 FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = ? AND i.project_id = ? AND {visible} AND ({})", condition.filter),
        params_from_iter(params),
        |row| row.get(0),
    )?;

    Ok(found.is_some())
}

/// Takes the event for this transaction, and answers the rule as it is now. `None` when the rule
/// has dealt with the event, does not act any more, or was changed since the event.
fn claim(tx: &Tx, rule_id: Id, event_id: Id) -> ApiResult<Option<AutomationRule>> {
    let claimed = tx.execute(&format!("UPDATE automation_rule SET seen_event = ?2 WHERE id = ?1 AND seen_event < ?2 AND {}", at_work()), (rule_id, event_id))?;

    if claimed == 0 {
        return Ok(None);
    }

    rules::load(tx, rule_id).map(Some)
}

/// One transaction: the event claimed, the issue changed, the run noted. When anything in it goes
/// wrong the issue stays as it was, and another transaction notes the failure instead.
fn act(app: &App, rule_id: Id, event: &Happened) -> ApiResult<()> {
    let outcome = caught(|| {
        app.write(Actor::system(ACTOR), |tx| {
            let Some(rule) = claim(tx, rule_id, event.id)? else { return Ok(()) };
            let user = acting(tx, &rule)?.ok_or_else(lost)?;

            // The issue may have changed since it was looked at.
            if !takes(app, tx, &user, &rule, event.issue_id)? {
                return Ok(());
            }

            perform(tx, &rule, event.issue_id)?;
            note(tx, &rule, event, None)?;
            if rule.actions.contains(&AutomationAction::Webhook) {
                delivery::enqueue(tx, &rule, event)?;
            }
            tx.execute("UPDATE automation_rule SET failures = 0 WHERE id = ?1 AND failures > 0", [rule.id])?;

            Ok(())
        })
    });

    let Err(error) = outcome else { return Ok(()) };
    let error = if error.status.is_server_error() {
        tracing::error!("automation: rule {rule_id}, event {}: {}", event.id, error.for_log());

        ApiError::conflict("The server could not finish this run")
    } else {
        error
    };

    app.write(Actor::system(ACTOR), |tx| fail(tx, rule_id, event, &error))
}

/// Does everything the rule does: the fields in one change of the issue, then the comment.
fn perform(tx: &Tx, rule: &AutomationRule, issue_id: Id) -> ApiResult<()> {
    let mut patch = IssuePatch::default();
    let mut sets = BulkSets::default();
    let mut comment = None;

    for action in &rule.actions {
        match action {
            AutomationAction::SetStatus { status_id } => patch.status_id = Some(*status_id),
            AutomationAction::Assign { user_id } => patch.assignee_id = Some(Some(*user_id)),
            AutomationAction::AssignReporter => {
                let reporter: Option<Id> = tx.query_row("SELECT reporter_id FROM issue WHERE id = ?1", [issue_id], |row| row.get(0))?;
                patch.assignee_id = match reporter.map(|reporter| require_user(tx, reporter, rule.project_id).map(|()| reporter)) {
                    Some(Ok(reporter)) => Some(Some(reporter)),
                    Some(Err(error)) if error.status.is_server_error() => return Err(error),
                    // Somebody who left is like nobody: no change of the rule could mend that.
                    _ => None,
                };
            }
            AutomationAction::Unassign => patch.assignee_id = Some(None),
            AutomationAction::SetPriority { priority } => patch.priority = Some(*priority),
            AutomationAction::AddLabels { labels } => sets.add_labels.clone_from(labels),
            AutomationAction::RemoveLabels { labels } => sets.remove_labels.clone_from(labels),
            AutomationAction::AddComment { body } => comment = Some(body),
            AutomationAction::Webhook => {}
        }
    }

    update_issue(tx, issue_id, &patch_with_sets(tx, issue_id, &patch, &sets)?)?;

    if let Some(body) = comment {
        add_comment(tx, issue_id, body)?;
    }

    Ok(())
}

/// Writes the run to the rule's log: done, or failed because of `error`.
fn note(tx: &Tx, rule: &AutomationRule, event: &Happened, error: Option<&ApiError>) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO automation_run (rule_id, issue_id, event_id, at, state, message) VALUES (?1, (SELECT id FROM issue WHERE id = ?2), ?3, ?4, ?5, ?6)",
        (rule.id, event.issue_id, event.id, &tx.now, if error.is_some() { "failed" } else { "done" }, error.map(|error| &error.message)),
    )?;

    Ok(())
}

/// Notes a failed run, and switches the rule off when it has no rights left to act with or has
/// failed too often.
fn fail(tx: &Tx, rule_id: Id, event: &Happened, error: &ApiError) -> ApiResult<()> {
    let Some(rule) = claim(tx, rule_id, event.id)? else { return Ok(()) };

    note(tx, &rule, event, Some(error))?;
    tx.execute("UPDATE automation_rule SET failures = failures + 1 WHERE id = ?1", [rule.id])?;

    if acting(tx, &rule)?.is_none() {
        switch_off(tx, &rule, event.issue_id, &lost())
    } else if rule.failures + 1 >= MAX_FAILURES {
        switch_off(tx, &rule, event.issue_id, &gave_up())
    } else {
        Ok(())
    }
}

/// Switches the rule off and tells the project's administrators, with the issue it stopped at.
fn switch_off(tx: &Tx, rule: &AutomationRule, issue_id: Id, reason: &ApiError) -> ApiResult<()> {
    tx.execute("UPDATE automation_rule SET enabled = 0, off_reason = ?2 WHERE id = ?1", (rule.id, &reason.message))?;

    let administrators: Vec<Id> = query_all(
        tx,
        "SELECT u.id FROM project p JOIN org_member m ON m.org_id = p.org_id AND m.active = 1 JOIN user u ON u.id = m.user_id AND u.active = 1
         WHERE p.id = ?1 AND (m.role = 'owner' OR u.id = p.lead_id
             OR EXISTS (SELECT 1 FROM project_member pm WHERE pm.project_id = p.id AND pm.user_id = u.id AND pm.role = 'admin'))
         ORDER BY u.id",
        [rule.project_id],
        |row| row.get(0),
    )?;

    for user_id in administrators {
        notify(tx, user_id, "automation", issue_id, &format!("The automation rule \"{}\" was switched off: {}", rule.name, reason.message))?;
    }

    Ok(())
}
