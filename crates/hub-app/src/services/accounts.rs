//! The instance's administrator suspends an account and restores it (TEAM-181).
//!
//! Nobody acts as a suspended account (`user.active = 0`). Its sessions are over, and its API tokens,
//! the apps it connected and its runners are refused, since every way in asks for an active account
//! (`auth`, `membership::CAN_SIGN_IN`). No link lets it back in: the ones to set a password and to
//! confirm its address go with the suspension, and an invitation, which stays the organization's that
//! sent it, works for nobody meanwhile (`invitations::find`). Nor does one it sent itself and was handed
//! the link of, on an instance without mail. What was asked for in its name waits: no
//! runner and no agent of the server takes its queued runs and test jobs, its scheduled tasks fail and
//! say so, an import from Jira or a push to Confluence it started stops (`refuse_work`), and nothing
//! is done with the GitHub account it linked (`App::user_token`). Its requests to join an organization
//! are withdrawn: an owner's yes would let it in. Restored, the person signs in again, the tokens, apps
//! and runners work again and what waited goes on; the sessions stay over.
//!
//! The administrator knows an account by its exact address: there is no list of accounts and no
//! search among them, and `suspend` takes the address, not a number that could be guessed. Of
//! somebody who owns an organization they see what the list of organizations shows them already
//! (`suspension::organizations`); of anybody else only that the account exists, since when, in how many
//! organizations it is, and which of the instance's terms it accepted and when (`InstanceAccount`). The
//! text of those terms, as it was then, is `terms_text`: they are the administrator's own.
//!
//! Every organization the person is one of the people of is told that the administrator of the
//! instance suspended them or restored them, in its log, on its People page and by its live events,
//! and not why: the reason is read by the administrators and mailed to the address of the account
//! alone (`outbox::ACCOUNT_SUSPENDED`). One they are a stranger to learns nothing: an
//! invitation it sends is answered as it is for any address, and a request to join it is gone as if the
//! person had withdrawn it.
//!
//! The administrator's own account is never suspended, nor another administrator's, so one who can
//! sign in always remains.
//!
//! A deleted account (`account_deletion`) is inactive too, and is none of these: it is neither found nor
//! listed here, nor restored. One deleted while it was suspended keeps its address from new accounts,
//! which would otherwise have been the way around the suspension: a keyed digest of it stays
//! (`user.barred_address`), good for nothing but telling whether an address is that one. Nobody
//! registers with it nor changes theirs to it, and is told that somebody uses it. An invitation to it
//! goes out as to any other, and the account it makes is suspended from the start (`pass_bar_on`),
//! which the address is mailed and whoever invited it is not told: restoring that one is how the
//! administrator opens the address again.

use hmac::{Hmac, Mac};
use hub_core::{AcceptedTerms, AccountDeletionOutcome, AccountSuspension, AuditKind, Id, InstanceAccount, OwnedOrganization};
use rusqlite::Connection;
use serde_json::json;
use sha2::Sha256;

use crate::app::{Actor, App, Tx};
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::users::clean_email;
use crate::services::{account_deletion, invitations, joining, orgs, outbox, signup, suspension};

/// The event that tells an organization that one of its people was suspended or restored, or deleted
/// their account: the pages load its people again, and the person's own live streams end with it.
pub const CHANGED: &str = "member.suspension";
/// Why an account made for an address kept from new accounts is suspended (`pass_bar_on`). The mail
/// about it says so in the person's language (`outbox`), as the administrator's page does.
pub(crate) const BARRED: &str = "An account with this address was deleted while it was suspended";

/// Whether the account of `user_id` is suspended.
pub fn is_suspended(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT active = 0 AND deleted_at IS NULL FROM user WHERE id = ?1", [user_id], |row| row.get(0))?.unwrap_or(false))
}

/// Refuses an owner what would let one of their people, `user_id`, back in while the account is
/// suspended.
pub fn refuse_if_suspended(connection: &Connection, user_id: Id) -> ApiResult<()> {
    if is_suspended(connection, user_id)? {
        return Err(ApiError::conflict("The administrator of this instance suspended this account"));
    }

    Ok(())
}

/// Refuses to go on with work that `user_id` started and that outlasts the request they started it
/// with, once their account is suspended or deleted.
pub fn refuse_work(connection: &Connection, user_id: Id) -> ApiResult<()> {
    if is_suspended(connection, user_id)? {
        return Err(ApiError::conflict("The administrator of this instance suspended the account of whoever started this"));
    }

    if account_deletion::is_deleted(connection, user_id)? {
        return Err(ApiError::conflict("The account of whoever started this has been deleted"));
    }

    Ok(())
}

/// What is kept of `email`, the address of a suspended account that is deleted: its digest under a key
/// derived from the instance's, so that a copy of the database alone does not tell whether an address
/// somebody guesses is it.
pub(crate) fn barred_digest(app: &App, email: &str) -> String {
    let keyed = |key: &[u8]| Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    let mut derive = keyed(&app.config.secret_key);
    derive.update(b"team-hub barred address");
    let mut digest = keyed(&derive.finalize().into_bytes());
    digest.update(email.trim().to_lowercase().as_bytes());

    hex::encode(digest.finalize().into_bytes())
}

/// Whether `email` is kept from new accounts: its account was deleted while it was suspended.
pub fn is_barred(app: &App, connection: &Connection, email: &str) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT 1 FROM user WHERE barred_address = ?1", [barred_digest(app, email)], |row| row.get::<_, i64>(0))?.is_some())
}

/// Suspends the account `user_id`, just made for an invitation to `email`, when that address is kept
/// from new accounts: from now on the account keeps it. The address is mailed why, in `language`, that
/// of the invitation: nobody can sign in to the account to say which they read.
pub(crate) fn pass_bar_on(tx: &Tx, email: &str, user_id: Id, language: &str) -> ApiResult<()> {
    let barred = tx.execute("UPDATE user SET barred_address = NULL WHERE barred_address = ?1", [barred_digest(tx.app(), email)])?;

    if barred > 0 {
        tx.execute(
            "UPDATE user SET active = 0, suspended_at = ?1, suspension_reason = ?2, language = ?3 WHERE id = ?4",
            (&tx.now, BARRED, language, user_id),
        )?;
        tell(tx, user_id)?;
    }

    Ok(())
}

/// Mails the person of `user_id` that their account was just suspended, and why. A queued mail has to be
/// about something, and the account may be in no organization: the first one, which is never deleted,
/// stands for the instance.
fn tell(tx: &Tx, user_id: Id) -> ApiResult<()> {
    outbox::queue_about_suspension(tx, user_id, orgs::FIRST_ORG, outbox::ACCOUNT_SUSPENDED)
}

/// The account `email` belongs to, if one has it.
pub fn find(app: &App, connection: &Connection, email: &str) -> ApiResult<Option<InstanceAccount>> {
    Ok(accounts(app, connection, "u.email = ?1", [clean_email(email)?])?.pop())
}

/// The suspended accounts, the last one suspended first.
pub fn suspended(app: &App, connection: &Connection) -> ApiResult<Vec<InstanceAccount>> {
    accounts(app, connection, "u.active = 0 ORDER BY u.suspended_at DESC, u.id", [])
}

/// The accounts `u` that `condition` picks, as the administrator sees them; never a deleted one.
fn accounts(app: &App, connection: &Connection, condition: &str, params: impl rusqlite::Params) -> ApiResult<Vec<InstanceAccount>> {
    let sql = format!(
        "SELECT u.id, u.email, u.name, u.created_at, (SELECT count(*) FROM org_member m WHERE m.user_id = u.id), u.role = 'admin', u.active, u.suspended_at, u.suspension_reason,
                EXISTS (SELECT 1 FROM mail_suppression s WHERE s.email = u.email)
         FROM user u WHERE u.deleted_at IS NULL AND {condition}"
    );
    let found = query_all(connection, &sql, params, |row| {
        let active: bool = row.get(6)?;
        let suspension = AccountSuspension {
            suspended_at: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
            reason: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
        };

        Ok(InstanceAccount {
            id: row.get(0)?,
            email: row.get(1)?,
            name: row.get(2)?,
            created_at: row.get(3)?,
            organizations: row.get(4)?,
            owned: Vec::new(),
            terms: Vec::new(),
            operator: row.get(5)?,
            mail_stopped: row.get(9)?,
            suspension: (!active).then_some(suspension),
            deletion: None,
        })
    })?;

    found
        .into_iter()
        .map(|account| {
            // The owners that the list of organizations names, the suspended ones among them.
            let owned = query_all(
                connection,
                "SELECT o.id, o.name FROM org_member m JOIN organization o ON o.id = m.org_id
                 WHERE m.user_id = ?1 AND m.role = 'owner' AND m.active = 1 ORDER BY o.name COLLATE NOCASE, o.id",
                [account.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let owned = owned
                .into_iter()
                .map(|(id, name)| Ok(OwnedOrganization { id, name, sole_owner: orgs::other_owners(connection, id, account.id)? == 0 }))
                .collect::<ApiResult<Vec<_>>>()?;

            let terms = query_all(
                connection,
                "SELECT version, accepted_at FROM terms_acceptance WHERE user_id = ?1 ORDER BY accepted_at DESC, version",
                [account.id],
                |row| Ok(AcceptedTerms { version: row.get(0)?, accepted_at: row.get(1)? }),
            )?;

            // Whom the administrator may delete, and with them only what they own: which others they
            // are in stays unknown.
            let deletion = if invitations::can_sign_in(connection, account.id)? == Some(true) {
                None
            } else {
                let mut plan = account_deletion::plan(app, connection, account.id)?;
                let (shown, others): (Vec<_>, Vec<_>) = plan
                    .organizations
                    .into_iter()
                    .partition(|found| found.outcome != AccountDeletionOutcome::Leaves || owned.iter().any(|organization| organization.id == found.id));
                plan.organizations = shown;
                plan.ends_atlassian_elsewhere |= others.iter().any(|found| found.ends_atlassian);

                Some(plan)
            };

            Ok(InstanceAccount { name: account.name.filter(|_| !owned.is_empty()), owned, terms, deletion, ..account })
        })
        .collect()
}

/// The page of a version of the terms that somebody accepted, as it was then, in English (`en`) or
/// Polish (`pl`).
pub fn terms_text(connection: &Connection, version: &str, language: &str) -> ApiResult<Vec<u8>> {
    let text = match language {
        "en" => "english",
        "pl" => "polish",
        _ => return Err(ApiError::not_found("Page")),
    };

    query_one(connection, &format!("SELECT {text} FROM terms_text WHERE version = ?1"), [version], |row| row.get(0))?.ok_or_else(|| ApiError::not_found("Page"))
}

/// Suspends the account whose address is `email` for `reason`, which the administrators read and the
/// person is mailed, nobody else. The administrator's alone (the caller checks), `actor` being their
/// account.
pub fn suspend(app: &App, actor: &Actor, email: &str, reason: &str) -> ApiResult<()> {
    let reason = suspension::clean_reason(reason)?;
    let email = clean_email(email)?;

    // Written as the instance: the events go to the person's organizations, which are not told which
    // account did it.
    let user_id = app.write(Actor::system(audit::INSTANCE), |tx| {
        let found: Option<(Id, bool)> = query_one(tx, "SELECT id, role = 'admin' FROM user WHERE email = ?1", [&email], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let (user_id, operator) = found.ok_or_else(|| ApiError::not_found("Account"))?;

        if actor.user_id == Some(user_id) {
            return Err(ApiError::conflict("You cannot suspend your own account"));
        }

        if operator {
            return Err(ApiError::conflict("An administrator of this instance is not suspended; take that role away first"));
        }

        change(tx, actor, user_id, Some(reason))?;

        Ok(user_id)
    })?;
    tracing::info!("the administrator suspended account {user_id}");

    Ok(())
}

/// Lifts the suspension of the account `user_id`. The administrator's alone (the caller checks).
pub fn restore(app: &App, actor: &Actor, user_id: Id) -> ApiResult<()> {
    app.write(Actor::system(audit::INSTANCE), |tx| change(tx, actor, user_id, None))?;
    tracing::info!("the administrator restored account {user_id}");

    Ok(())
}

/// Suspends `user_id` for `reason`, or restores them without one. Refused when it is so already.
fn change(tx: &Tx, actor: &Actor, user_id: Id, reason: Option<&str>) -> ApiResult<()> {
    let suspended_at = reason.map(|_| tx.now.as_str());
    let changed = tx.execute(
        "UPDATE user SET active = ?1, suspended_at = ?2, suspension_reason = ?3 WHERE id = ?4 AND active != ?1 AND deleted_at IS NULL",
        (reason.is_none(), suspended_at, reason, user_id),
    )?;
    let (kind, already) = match reason {
        Some(_) => (AuditKind::MemberSuspended, "The account is suspended already"),
        None => (AuditKind::MemberRestored, "The account is not suspended"),
    };

    if changed == 0 {
        return Err(ApiError::conflict(already));
    }

    // On restoring too: a session that was being opened as the suspension came would come to life.
    tx.execute("DELETE FROM session WHERE user_id = ?1", [user_id])?;
    invitations::forget_password_link(tx, user_id)?;
    signup::forget_address_link(tx, user_id)?;

    if reason.is_some() {
        joining::withdraw_all(tx, user_id)?;
        tell(tx, user_id)?;
    }

    let orgs: Vec<Id> = query_all(tx, "SELECT org_id FROM org_member WHERE user_id = ?1 ORDER BY org_id", [user_id], |row| row.get(0))?;

    for org_id in orgs {
        audit::record(tx, &audit::as_operator(tx, actor, org_id)?, org_id, kind, Target::user(tx, user_id)?, json!({}))?;
        tx.emit_in(org_id, CHANGED, None, json!({ "userId": user_id, "suspended": reason.is_some() }))?;
    }

    Ok(())
}
