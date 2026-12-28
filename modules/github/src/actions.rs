//! What happens to issues because of their code: workflow rules ("pull request opened →
//! In Review") and commands written in commit messages.

use hub_app::access::project_access_by_id;
use hub_app::auth::acting_in;
use hub_app::db::query_one;
use hub_app::services::issues::{add_comment, add_worklog, status_by_name, update_issue};
use hub_app::{Actor, ApiResult, App};
use hub_core::dev::CodeHost;
use hub_core::smart_commits::SmartCommand;
use hub_core::{Id, IssuePatch};
use rusqlite::Connection;

use crate::ingest::{Action, CommitAuthor};
use crate::model::GithubTrigger;

/// Runs each action as its own change, in the name of `host`, where the code is. A failing action
/// (say, a strict workflow refusing a move) does not stop the others; what happened is returned as
/// notes for the delivery log.
pub fn run_actions(app: &App, host: CodeHost, actions: Vec<Action>) -> Vec<String> {
    run(app, host, actions.into_iter().map(|action| (None, action)))
}

/// When something happened that is learned of only later.
pub struct Moment {
    pub at: String,
    /// The host's own moves count among the later changes too, up to this moment: it is of something older
    /// than what made them.
    pub own_until: Option<String>,
}

/// As `run_actions`, for what is learned of later than it happened: a status changed since then stays.
pub fn run_late_actions(app: &App, host: CodeHost, actions: Vec<(Moment, Action)>) -> Vec<String> {
    run(app, host, actions.into_iter().map(|(moment, action)| (Some(moment), action)))
}

fn run(app: &App, host: CodeHost, actions: impl Iterator<Item = (Option<Moment>, Action)>) -> Vec<String> {
    let mut notes = Vec::new();

    for (moment, action) in actions {
        let outcome = match action {
            Action::Rule { issue_id, trigger, closes } => apply_rule(app, host, issue_id, trigger, closes, moment.as_ref()),
            Action::Smart { issue_id, command, author } => apply_smart(app, host, issue_id, &command, &author, moment.as_ref()).map(Some),
        };

        match outcome {
            Ok(Some(note)) => notes.push(note),
            Ok(None) => {}
            Err(error) => notes.push(format!("failed: {}", error.message)),
        }
    }

    notes
}

struct Standing {
    key: String,
    project_id: Id,
    status_id: Id,
    category: String,
    position: i64,
}

fn standing(connection: &Connection, issue_id: Id) -> ApiResult<Option<Standing>> {
    query_one(
        connection,
        "SELECT i.key, i.project_id, i.status_id, s.category, s.position FROM issue i JOIN status s ON s.id = i.status_id WHERE i.id = ?1",
        [issue_id],
        |row| Ok(Standing { key: row.get(0)?, project_id: row.get(1)?, status_id: row.get(2)?, category: row.get(3)?, position: row.get(4)? }),
    )
}

/// Whether an issue's status was changed after `moment`, or in the same millisecond: then the change stays too.
/// What the host's own events did does not count, as they come in one after another, nor what an automation
/// rule did, which may have answered to them.
fn moved_since(connection: &Connection, host: CodeHost, issue_id: Id, moment: Option<&Moment>) -> ApiResult<bool> {
    let Some(Moment { at, own_until }) = moment else { return Ok(false) };
    let later = query_one(
        connection,
        "SELECT 1 FROM change WHERE issue_id = ?1 AND field = 'status' AND created_at >= ?2
            AND (created_at < ?3 OR actor_label IS NULL OR (actor_label NOT IN (?4, 'Automation') AND actor_label NOT LIKE ?4 || ' · %'))
         LIMIT 1",
        (issue_id, at, own_until, host.label()),
        |_| Ok(()),
    )?;

    Ok(later.is_some())
}

/// Moves an issue as its project's rule for `trigger` says, unless that would undo progress:
/// a new branch only starts work that has not started, nothing reopens finished work, and
/// an issue is only finished by a merge once none of its pull requests is still open, on any host.
fn apply_rule(app: &App, host: CodeHost, issue_id: Id, trigger: GithubTrigger, closes: bool, moment: Option<&Moment>) -> ApiResult<Option<String>> {
    app.write(Actor::system(host.label()), |tx| {
        let Some(issue) = standing(tx, issue_id)? else { return Ok(None) };
        let ruled: Option<Id> =
            query_one(tx, "SELECT status_id FROM gh_rule WHERE project_id = ?1 AND trigger = ?2", (issue.project_id, trigger.as_str()), |row| {
                row.get(0)
            })?;
        let target = match ruled {
            Some(status_id) => Some(status_id),
            None if trigger == GithubTrigger::PrMerged && closes => query_one(
                tx,
                "SELECT id FROM status WHERE project_id = ?1 AND category = 'done' ORDER BY position, id LIMIT 1",
                [issue.project_id],
                |row| row.get(0),
            )?,
            None => None,
        };
        let Some(target) = target.filter(|target| *target != issue.status_id) else { return Ok(None) };
        let target_position: i64 = tx.query_row("SELECT position FROM status WHERE id = ?1", [target], |row| row.get(0))?;
        let forward = target_position > issue.position;

        let allowed = match trigger {
            GithubTrigger::BranchCreated => issue.category == "todo",
            GithubTrigger::PrOpened | GithubTrigger::PrApproved => issue.category != "done" && forward,
            GithubTrigger::ChangesRequested => issue.category != "done",
            GithubTrigger::PrMerged => {
                let open: i64 = tx.query_row(
                    "SELECT count(*) FROM gh_ref f JOIN gh_pr p ON p.id = f.ref_id WHERE f.kind = 'pr' AND f.issue_id = ?1 AND p.state = 'open'",
                    [issue_id],
                    |row| row.get(0),
                )?;

                open == 0 && issue.category != "done"
            }
        };

        if !allowed {
            return Ok(None);
        }

        if moved_since(tx, host, issue_id, moment)? {
            return Ok(Some(format!("{} stays ({}): its status was changed later", issue.key, trigger.as_str())));
        }

        update_issue(tx, issue_id, &IssuePatch { status_id: Some(target), ..Default::default() })?;

        Ok(Some(format!("{} moved ({})", issue.key, trigger.as_str())))
    })
}

/// The user behind a commit to an issue: by GitHub login first when the commit is there, then by
/// e-mail address, among the active members of the issue's organization. Somebody of another
/// company is nobody here, and so is a login of another host: it may be another person's on GitHub.
///
/// Anybody can write any address into a commit. On another host than GitHub it is therefore taken for a
/// person's only where they could make the change themselves: in a project they may edit.
fn actor_for(app: &App, host: CodeHost, issue_id: Id, author: &CommitAuthor) -> ApiResult<Actor> {
    let label = author.login.clone().or_else(|| author.name.clone()).unwrap_or_else(|| "unknown".to_string());
    let user: Option<Id> = app.read(|connection| {
        let member = "SELECT u.id FROM user u JOIN org_member m ON m.user_id = u.id AND m.active = 1
                      WHERE u.active = 1 AND m.org_id = (SELECT p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = ?2)";

        if let Some(login) = author.login.as_ref().filter(|_| host == CodeHost::Github) {
            let found = query_one(connection, &format!("{member} AND u.github_login = ?1"), (login, issue_id), |row| row.get(0))?;

            if found.is_some() {
                return Ok(found);
            }
        }

        let Some(email) = &author.email else { return Ok(None) };
        let found = query_one(connection, &format!("{member} AND u.email = ?1"), (email, issue_id), |row| row.get(0))?;

        match found {
            Some(id) if host != CodeHost::Github && !may_edit(connection, id, issue_id)? => Ok(None),
            found => Ok(found),
        }
    })?;

    Ok(match user {
        Some(id) => Actor::user_via(id, host.label()),
        None => Actor::system(format!("{host} · {label}", host = host.label())),
    })
}

fn may_edit(connection: &Connection, user_id: Id, issue_id: Id) -> ApiResult<bool> {
    let (project_id, org_id) =
        connection.query_row("SELECT p.id, p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = ?1", [issue_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let Some(user) = acting_in(connection, user_id, org_id)? else { return Ok(false) };

    Ok(project_access_by_id(connection, &user, project_id).is_ok_and(|access| access.can_edit()))
}

fn apply_smart(
    app: &App,
    host: CodeHost,
    issue_id: Id,
    command: &SmartCommand,
    author: &CommitAuthor,
    moment: Option<&Moment>,
) -> ApiResult<String> {
    let actor = actor_for(app, host, issue_id, author)?;

    app.write(actor, |tx| {
        let Some(issue) = standing(tx, issue_id)? else { return Ok("issue gone".to_string()) };

        match command {
            SmartCommand::Comment(body) => {
                add_comment(tx, issue_id, body)?;

                Ok(format!("{} commented", issue.key))
            }
            SmartCommand::Time(minutes) => {
                add_worklog(tx, issue_id, *minutes, None, "Logged from a commit")?;

                Ok(format!("{} logged {minutes}m", issue.key))
            }
            SmartCommand::Transition(name) => match status_by_name(tx, issue.project_id, name)? {
                Some(_) if moved_since(tx, host, issue_id, moment)? => Ok(format!("{} stays: its status was changed later", issue.key)),
                Some(status_id) => {
                    update_issue(tx, issue_id, &IssuePatch { status_id: Some(status_id), ..Default::default() })?;

                    Ok(format!("{} moved by commit", issue.key))
                }
                None => Ok(format!("{}: no status called \"{name}\"", issue.key)),
            },
        }
    })
}
