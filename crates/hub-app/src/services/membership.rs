//! A person's place in one organization (TEAM-62): whether they are active in it, leaving it and
//! being removed from it. Each touches that organization alone; the account, and what the person
//! has in their other organizations, stay as they are.
//!
//! An organization keeps an active owner who can sign in, and the instance keeps an administrator
//! who can: neither the last of one nor the last of the other leaves, is switched off or removed.
//!
//! Somebody who left, or was removed, comes back the way anybody with an account joins: an owner
//! invites their address and they accept (`invitations::invite_address`). Nobody is put back into
//! an organization without saying yes.

use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde_json::json;

use crate::app::Tx;
use crate::auth::{self, Account};
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};
use crate::services::audit::Target;
use crate::services::sso::required;
use crate::services::{invitations, limits, oauth, orgs};

/// The text of [`CLAIMED`], for the constants built on it.
macro_rules! claimed {
    () => {
        "(u.password_hash IS NOT NULL OR EXISTS (SELECT 1 FROM user_identity c WHERE c.user_id = u.id))"
    };
}
pub(crate) use claimed;

/// Whether somebody has claimed the account `u` (TEAM-220): it has a password, or an identity its
/// owner signs in with at an organization's identity provider (`user_identity`), whether or not
/// anybody can sign in that way now. A link handed over never gives such an account away, no
/// invitation moves its address, and it is never dropped as an account nobody came for. What only a
/// password gives (signing in with it, running the instance, being a newcomer) asks for the password.
pub const CLAIMED: &str = claimed!();

/// Whether the person `u` can sign in: an active account somebody has claimed (`CLAIMED`), and an
/// active membership in some organization for a session to act in.
pub const CAN_SIGN_IN: &str =
    concat!("u.active = 1 AND ", claimed!(), " AND EXISTS (SELECT 1 FROM org_member a WHERE a.user_id = u.id AND a.active = 1)");

/// Whether the person `u` administers the instance and can sign in to do it: with a password, since
/// a session from an organization's identity provider never acts for an administrator (`auth`).
pub const OPERATES: &str = "u.role = 'admin' AND u.active = 1 AND u.password_hash IS NOT NULL
    AND EXISTS (SELECT 1 FROM org_member a WHERE a.user_id = u.id AND a.active = 1)";

/// Whether the person `u` is a newcomer (TEAM-64): an active account with a password that has
/// never been one of any organization's people. Its session acts in no organization (`auth`)
/// until it founds one or an owner lets it in. Somebody switched off in an organization, or who
/// left one or was removed, is none: they sign in nowhere, as before.
pub const NEWCOMER: &str = "u.active = 1 AND u.password_hash IS NOT NULL
    AND NOT EXISTS (SELECT 1 FROM org_member a WHERE a.user_id = u.id)
    AND NOT EXISTS (SELECT 1 FROM org_former_member f WHERE f.user_id = u.id)";

/// Whether `user_id` is a newcomer (`NEWCOMER`).
pub fn is_newcomer(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    let found = query_one(connection, &format!("SELECT {NEWCOMER} FROM user u WHERE u.id = ?1"), [user_id], |row| row.get(0))?;

    Ok(found.unwrap_or(false))
}

/// Refuses a newcomer what a session in no organization does only for somebody who is, or was, in one
/// (`auth::create_account_session`): they go into their first by founding it, or by the link of an invitation or an
/// owner's yes.
pub fn refuse_newcomer(connection: &Connection, caller: &Account) -> ApiResult<()> {
    if caller.org().is_none() && is_newcomer(connection, caller.id())? {
        return Err(auth::no_organization());
    }

    Ok(())
}

/// How many administrators of the instance there are besides `user_id` who can sign in (`OPERATES`).
pub fn other_operators(connection: &Connection, user_id: Id) -> ApiResult<i64> {
    let sql = format!("SELECT count(*) FROM user u WHERE u.id != ?1 AND {OPERATES}");

    Ok(connection.query_row(&sql, [user_id], |row| row.get(0))?)
}

/// Refuses to delete `org_id` (TEAM-63) when that would leave the instance without an
/// administrator who can sign in: one of its people is one, and no administrator can sign in
/// through another organization that is not to be deleted itself. Deleting it takes every
/// membership in it at once, so this is `may_depart`'s check for all of its people.
pub fn may_go(connection: &Connection, org_id: Id) -> ApiResult<()> {
    let operator = "u.role = 'admin' AND u.active = 1 AND u.password_hash IS NOT NULL";
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM org_member m JOIN user u ON u.id = m.user_id WHERE m.org_id = ?1 AND m.active = 1 AND {operator}),
                EXISTS (SELECT 1 FROM org_member m JOIN user u ON u.id = m.user_id JOIN organization o ON o.id = m.org_id
                        WHERE m.org_id != ?1 AND m.active = 1 AND o.delete_after IS NULL AND {operator})"
    );
    let (here, elsewhere): (bool, bool) = connection.query_row(&sql, [org_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    if here && !elsewhere {
        return Err(ApiError::conflict("The last administrator of this instance belongs to this organization alone"));
    }

    Ok(())
}

/// Another organization `user_id` is active in than `org_id`, the first of them.
fn active_elsewhere(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<Option<Id>> {
    query_one(
        connection,
        "SELECT org_id FROM org_member WHERE user_id = ?1 AND org_id != ?2 AND active = 1 ORDER BY org_id LIMIT 1",
        (user_id, org_id),
        |row| row.get(0),
    )
}

/// Refuses to let `user_id` stop being active in `org_id` (switched off, leaving, removed) when
/// that would leave the organization without an active owner who can sign in, or the instance
/// without an administrator who can.
pub fn may_depart(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    let found: Option<(String, bool, bool)> = query_one(
        connection,
        "SELECT m.role, m.active = 1 AND u.active = 1, u.role = 'admin' FROM org_member m JOIN user u ON u.id = m.user_id WHERE m.org_id = ?1 AND m.user_id = ?2",
        (org_id, user_id),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let Some((role, active, operator)) = found else { return Err(ApiError::not_found("User")) };

    // Somebody already switched off here counts for neither.
    if !active {
        return Ok(());
    }

    if role == "owner" && orgs::other_owners(connection, org_id, user_id)? == 0 {
        return Err(ApiError::conflict("This is the last owner of the organization"));
    }

    if operator && active_elsewhere(connection, org_id, user_id)?.is_none() && other_operators(connection, user_id)? == 0 {
        return Err(ApiError::conflict("This is the last administrator of this instance"));
    }

    Ok(())
}

/// The sessions of `user_id` acting in `org_id`, which they are no longer active in: each moves
/// to another organization they are active in and their password lets them into (`sso::required`), or ends when
/// there is none. Their sessions in other organizations stay as they are. One confined to `org_id`
/// (`auth::AuthUser::confined`) ends.
///
/// A moved session gets a new CSRF token: a page still open on the organization it left would
/// otherwise send its writes, by keys such as `WEB-5`, to the same keys of the other one. Its
/// writes are refused until it loads again (`auth`: "reload the page"), and the web reloads the
/// whole page once its bootstrap brings another token.
pub fn move_sessions(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    tx.execute("DELETE FROM session WHERE user_id = ?1 AND sso_org_id = ?2", (user_id, org_id))?;

    let Some(other) = required::open_org(tx.app(), tx, user_id)? else {
        tx.execute("DELETE FROM session WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;

        return Ok(());
    };
    let moved = tx.execute(
        "UPDATE session SET org_id = ?1, csrf = lower(hex(randomblob(32))) WHERE user_id = ?2 AND org_id = ?3",
        (other, user_id, org_id),
    )?;

    if moved > 0 {
        required::note(tx.app(), tx, other, user_id)?;
    }

    Ok(())
}

/// Switches `user_id` off or on in `org_id`. Off, they stay one of its people, to be found and
/// switched on again, but sign in to it no longer; what they hold elsewhere stays. Nobody is switched
/// on in an organization that has as many people as it may.
pub fn set_active(tx: &Tx, org_id: Id, user_id: Id, active: bool) -> ApiResult<()> {
    if active {
        limits::refuse_if_people_full(tx, org_id, Some(user_id))?;
    } else {
        may_depart(tx, org_id, user_id)?;
    }

    tx.execute("UPDATE org_member SET active = ?1 WHERE org_id = ?2 AND user_id = ?3", (active, org_id, user_id))?;

    if !active {
        move_sessions(tx, org_id, user_id)?;
        invitations::forget_on_departure(tx, org_id, user_id)?;
    }

    Ok(())
}

/// Takes `user_id` out of `org_id`: they leave, or an owner removes them. The account stays,
/// and so does what they did: issues still name them as assignee or reporter, as a former
/// member. What let them act in the organization goes with the membership, in it alone: their
/// places in its projects, its API tokens, the credentials they made there for shared runners, their
/// sessions there (moved to another organization
/// they are active in, as `move_sessions` does), desktop apps they paired in it, the issues of
/// it they watched and their notifications from it, its pending invitation, the invitations whose
/// link they were handed there, and what the modules keep of theirs there (`Module::member_removed`:
/// their runners).
pub fn remove(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    may_depart(tx, org_id, user_id)?;

    for module in &tx.app().modules {
        module.member_removed(tx, org_id, user_id)?;
    }

    tx.execute("DELETE FROM project_member WHERE user_id = ?1 AND project_id IN (SELECT id FROM project WHERE org_id = ?2)", (user_id, org_id))?;
    tx.execute(
        "DELETE FROM watcher WHERE user_id = ?1 AND issue_id IN (SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = ?2)",
        (user_id, org_id),
    )?;
    tx.execute("DELETE FROM notification WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
    tx.execute("DELETE FROM api_token WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
    tx.execute("DELETE FROM runner_credential WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
    tx.execute("DELETE FROM desktop_pairing WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
    oauth::forget(tx, user_id, Some(org_id))?;
    tx.execute("DELETE FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;
    tx.execute(
        "INSERT INTO org_former_member (org_id, user_id, left_at) VALUES (?1, ?2, ?3) ON CONFLICT (org_id, user_id) DO UPDATE SET left_at = ?3",
        (org_id, user_id, &tx.now),
    )?;
    move_sessions(tx, org_id, user_id)?;
    invitations::forget_on_departure(tx, org_id, user_id)?;

    // What went with the membership is part of it, not entries of its own.
    let kind = if tx.actor.user_id == Some(user_id) { AuditKind::MemberLeft } else { AuditKind::MemberRemoved };
    tx.audit(org_id, kind, Target::user(tx, user_id)?, json!({}))?;

    Ok(())
}
