//! A person's place in one organization (TEAM-62): whether they are active in it, leaving it and
//! being removed from it. Each touches that organization alone; the account, and what the person
//! has in their other organizations, stay as they are.
//!
//! An organization keeps an active owner who can sign in, and the instance keeps an administrator
//! who can: neither the last of one nor the last of the other leaves, is switched off or removed.

use hub_core::Id;
use rusqlite::Connection;

use crate::app::Tx;
use crate::auth::AuthUser;
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};
use crate::services::{invitations, orgs, users};

/// Whether the person `u` can sign in: an active account with a password, and an active
/// membership in some organization for a session to act in.
pub const CAN_SIGN_IN: &str =
    "u.active = 1 AND u.password_hash IS NOT NULL AND EXISTS (SELECT 1 FROM org_member a WHERE a.user_id = u.id AND a.active = 1)";

/// How many administrators of the instance there are besides `user_id` who can sign in.
pub fn other_operators(connection: &Connection, user_id: Id) -> ApiResult<i64> {
    let sql = format!("SELECT count(*) FROM user u WHERE u.id != ?1 AND u.role = 'admin' AND {CAN_SIGN_IN}");

    Ok(connection.query_row(&sql, [user_id], |row| row.get(0))?)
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
/// to another organization they are active in, or ends when there is none. Their sessions in
/// other organizations stay as they are.
///
/// A moved session gets a new CSRF token: a page still open on the organization it left would
/// otherwise send its writes, by keys such as `WEB-5`, to the same keys of the other one. Its
/// writes are refused until it loads again (`auth`: "reload the page"), and the web reloads the
/// whole page once its bootstrap brings another token.
pub fn move_sessions(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    match active_elsewhere(connection, org_id, user_id)? {
        Some(other) => connection.execute(
            "UPDATE session SET org_id = ?1, csrf = lower(hex(randomblob(32))) WHERE user_id = ?2 AND org_id = ?3",
            (other, user_id, org_id),
        )?,
        None => connection.execute("DELETE FROM session WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?,
    };

    Ok(())
}

/// Switches `user_id` off or on in `org_id`. Off, they stay one of its people, to be found and
/// switched on again, but sign in to it no longer; what they hold elsewhere stays.
pub fn set_active(connection: &Connection, org_id: Id, user_id: Id, active: bool) -> ApiResult<()> {
    if !active {
        may_depart(connection, org_id, user_id)?;
    }

    connection.execute("UPDATE org_member SET active = ?1 WHERE org_id = ?2 AND user_id = ?3", (active, org_id, user_id))?;

    if !active {
        move_sessions(connection, org_id, user_id)?;
        invitations::forget_on_departure(connection, user_id)?;
    }

    Ok(())
}

/// Takes `user_id` out of `org_id`: they leave, or an owner removes them. The account stays,
/// and so does what they did: issues still name them as assignee or reporter, as a former
/// member. What let them act in the organization goes with the membership, in it alone: their
/// places in its projects, its API tokens, their sessions there (moved to another organization
/// they are active in, as `move_sessions` does), desktop apps they paired in it, the issues of
/// it they watched and their notifications from it, a pending invitation, and what the modules
/// keep of theirs there (`Module::member_removed`: their runners).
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
    tx.execute("DELETE FROM desktop_pairing WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
    tx.execute("DELETE FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;
    tx.execute(
        "INSERT INTO org_former_member (org_id, user_id, left_at) VALUES (?1, ?2, ?3) ON CONFLICT (org_id, user_id) DO UPDATE SET left_at = ?3",
        (org_id, user_id, &tx.now),
    )?;
    move_sessions(tx, org_id, user_id)?;
    invitations::forget_on_departure(tx, user_id)?;

    Ok(())
}

/// `caller` takes somebody who left their organization, or was removed from it, back in with
/// `role`, found by the address of their account; None when no former member of it has that
/// address. Only the membership is written: the account's name, password and role on the instance
/// stay the person's, and what went with the membership (projects, tokens, runners) does not come
/// back. An administrator of the instance is the instance administrator's to take back, as
/// switching one on is.
///
/// A `password` the owner typed is refused for an account that has none: it would not be set (the
/// account may be another organization's too, which is why such a person is not invited from here
/// either), so the person would be back without being able to sign in while the owner believes
/// otherwise. For an account with a password it is left unused, since that one is the person's.
pub fn take_back(connection: &Connection, caller: &AuthUser, email: &str, password: Option<&str>, role: orgs::OrgRole) -> ApiResult<Option<Id>> {
    let email = users::clean_email(email)?;
    let found: Option<(Id, bool, bool)> = query_one(
        connection,
        "SELECT u.id, u.role = 'admin', u.password_hash IS NOT NULL FROM user u JOIN org_former_member f ON f.user_id = u.id AND f.org_id = ?1
         WHERE u.email = ?2 AND u.id NOT IN (SELECT user_id FROM org_member WHERE org_id = ?1)",
        (caller.org, &email),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let Some((user_id, operator, has_password)) = found else { return Ok(None) };

    if operator && !caller.is_operator() {
        return Err(ApiError::forbidden("Only the administrator of this instance can do that"));
    }

    if !has_password && password.is_some_and(|typed| !typed.is_empty()) {
        return Err(ApiError::conflict("This person comes back with their own account, which has no password yet; leave the password blank and they set one through an invitation"));
    }

    orgs::add_member(connection, caller.org, user_id, role)?;

    Ok(Some(user_id))
}
