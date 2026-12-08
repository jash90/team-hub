use hub_core::text::mentioned_handles;
use hub_core::{Id, Notification};
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};

use crate::access;
use crate::app::Tx;
use crate::auth::AuthUser;
use crate::db::{now_iso, query_all, query_one};
use crate::error::ApiResult;
use crate::services::orgs;
use crate::services::outbox::{self, News};
use crate::services::users::resolve_user;

/// Tells `user_id` about something on an issue, unless they did it themselves or cannot see the
/// issue: a watcher let go from a private project, or a name mentioned by somebody inside it,
/// hears nothing of what is said there. What the agent says is told even when it reports with
/// the requester's own token, from their runner.
pub fn notify(tx: &Tx, user_id: Id, kind: &str, issue_id: Id, text: &str) -> ApiResult<()> {
    if kind != "agent" && tx.actor.user_id == Some(user_id) {
        return Ok(());
    }

    let project: Option<(Id, Id)> =
        query_one(tx, "SELECT p.id, p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = ?1", [issue_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let Some((project_id, org_id)) = project else { return Ok(()) };

    if !access::user_sees_project(tx, user_id, project_id)? {
        return Ok(());
    }

    tx.execute(
        "INSERT INTO notification (user_id, kind, issue_id, actor_id, text, created_at, org_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (user_id, kind, issue_id, tx.actor.user_id, text, &tx.now, org_id),
    )?;

    Ok(())
}

/// Tells `user_id` something about the organization `org_id` itself rather than about an issue
/// (somebody asks to join it, the answer to such a request), among their notifications there.
pub fn notify_in_org(tx: &Tx, user_id: Id, org_id: Id, kind: &str, text: &str) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO notification (user_id, kind, issue_id, actor_id, text, created_at, org_id) VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6)",
        (user_id, kind, tx.actor.user_id, text, &tx.now, org_id),
    )?;

    Ok(())
}

/// [`notify`], and a mail about it queued for those who want news of `kind` mailed at once.
pub fn notify_and_mail(tx: &Tx, user_id: Id, kind: &str, issue_id: Id, text: &str, news: News) -> ApiResult<()> {
    notify(tx, user_id, kind, issue_id, text)?;
    outbox::queue(tx, user_id, kind, issue_id, news)
}

/// Tells the issue's watchers, but those in `except`, and queues a grouped `watching` mail
/// for those who want one.
pub fn notify_watchers(tx: &Tx, kind: &str, issue_id: Id, text: &str, except: &[Id], news: News) -> ApiResult<()> {
    let watchers: Vec<Id> = query_all(tx, "SELECT user_id FROM watcher WHERE issue_id = ?1", [issue_id], |row| row.get(0))?;

    for user_id in watchers {
        if !except.contains(&user_id) {
            notify(tx, user_id, kind, issue_id, text)?;
            outbox::queue(tx, user_id, "watching", issue_id, news)?;
        }
    }

    Ok(())
}

/// Notifies the people `@mentioned` in `text`, mails them `news`, and returns who they are.
/// Those `before` already mentioned (the text as it was before an edit) were told then.
pub fn notify_mentions(tx: &Tx, issue_id: Id, text: &str, before: &str, notice: &str, news: News) -> ApiResult<Vec<Id>> {
    let mut told = Vec::new();
    let org_id = orgs::issue_org(tx, issue_id)?;

    for handle in mentioned_handles(before) {
        if let Some(user_id) = resolve_user(tx, org_id, &handle)? {
            told.push(user_id);
        }
    }

    let mut mentioned = Vec::new();

    for handle in mentioned_handles(text) {
        if let Some(user_id) = resolve_user(tx, org_id, &handle)? {
            if !mentioned.contains(&user_id) && !told.contains(&user_id) {
                notify_and_mail(tx, user_id, "mention", issue_id, notice, news)?;
                mentioned.push(user_id);
            }
        }
    }

    Ok(mentioned)
}

/// What `user` may still read of what they were told: one about an issue in a project they can
/// no longer see is kept back, together with its text, and so is who asked to join the
/// organization once they no longer own it.
fn still_visible(user: &AuthUser) -> (String, Vec<Value>) {
    let (visible, project_params) = access::visible_projects(user, "i.project_id");
    let mut params = vec![Value::Integer(user.org)];
    params.extend(project_params);
    let owners_only = if user.is_owner() { String::new() } else { format!(" AND n.kind != '{}'", outbox::JOIN_REQUEST) };

    (format!("(n.org_id = ? AND (n.issue_id IS NULL OR {visible}){owners_only})"), params)
}

pub fn list_notifications(connection: &Connection, user: &AuthUser, limit: i64) -> ApiResult<Vec<Notification>> {
    let (visible, mut params) = still_visible(user);
    params.insert(0, Value::Integer(user.id));
    params.push(Value::Integer(limit));

    query_all(
        connection,
        &format!(
            "SELECT n.id, n.kind, i.key, n.actor_id, n.text, n.created_at, n.read_at
             FROM notification n LEFT JOIN issue i ON i.id = n.issue_id
             WHERE n.user_id = ? AND {visible} ORDER BY n.id DESC LIMIT ?"
        ),
        params_from_iter(params),
        |row| {
            Ok(Notification {
                id: row.get(0)?,
                kind: row.get(1)?,
                issue_key: row.get(2)?,
                actor_id: row.get(3)?,
                text: row.get(4)?,
                created_at: row.get(5)?,
                read_at: row.get(6)?,
            })
        },
    )
}

pub fn unread_count(connection: &Connection, user: &AuthUser) -> ApiResult<i64> {
    let (visible, mut params) = still_visible(user);
    params.insert(0, Value::Integer(user.id));

    Ok(connection.query_row(
        &format!(
            "SELECT count(*) FROM notification n LEFT JOIN issue i ON i.id = n.issue_id WHERE n.user_id = ? AND n.read_at IS NULL AND {visible}"
        ),
        params_from_iter(params),
        |row| row.get(0),
    )?)
}

/// Marks one notification read, or all of the user's in the organization `org_id` when no id
/// is given: what is news in another organization stays news there.
pub fn mark_read(connection: &Connection, user_id: Id, org_id: Id, id: Option<Id>) -> ApiResult<()> {
    match id {
        Some(id) => connection.execute(
            "UPDATE notification SET read_at = ?1 WHERE user_id = ?2 AND org_id = ?3 AND id = ?4 AND read_at IS NULL",
            (now_iso(), user_id, org_id, id),
        )?,
        None => connection.execute(
            "UPDATE notification SET read_at = ?1 WHERE user_id = ?2 AND org_id = ?3 AND read_at IS NULL",
            (now_iso(), user_id, org_id),
        )?,
    };

    Ok(())
}
