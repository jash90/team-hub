//! Joining an organization with its code (TEAM-62). An owner shares the organization's code, or
//! the link `/join#<code>`; somebody signed in asks to join with it, and any active owner says
//! yes or no. Asking gives nothing: the person becomes a member only once an owner says yes.
//!
//! The answer to asking is the same whatever the code turns out to be (wrong, one that was
//! replaced, the organization's the person is in already, one they asked with before), so that
//! trying codes tells nobody which organizations exist. What does tell is limited: the tries of
//! one account and of one address within an hour, and how many requests one person has waiting.

use std::time::Duration;

use axum::http::StatusCode;
use hub_core::{AuditKind, Id, JoinRequest, OrgRole, OwnJoinRequest};
use rusqlite::Connection;
use serde_json::json;

use crate::app::{Actor, Tx};
use crate::auth::{self, Account, AuthUser};
use crate::client::{ClientIp, Limiter};
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::sso::required;
use crate::services::{accounts, invitations, notifications, orgs, outbox, signup};

/// How many requests one person may have waiting at a time, in all organizations together.
pub const MAX_WAITING: i64 = 5;
/// Tries of one account, and of one address, within `WINDOW`.
const TRIES_PER_ACCOUNT: u32 = 10;
const TRIES_PER_ADDRESS: u32 = 30;
const WINDOW: Duration = Duration::from_secs(3600);
const LIMITED_KEYS: usize = 10_000;
/// No code is longer; a longer text is nobody's code and needs no more of the memory.
const LONGEST_CODE: usize = 64;
/// How long an organization's owners hear nothing more from somebody they turned down.
const AFTER_REFUSAL_DAYS: i64 = 7;
/// How long an owner who was mailed about somebody's request there is not mailed again about
/// their next one: asking and withdrawing over and over must not fill the owners' mailboxes.
const MAILED_AGAIN_AFTER_HOURS: i64 = 24;

/// The event that tells an organization's owners its requests changed.
pub const CHANGED: &str = "org.join_requests";

/// What `notification.kind` and the mail queue call news about requests.
pub const ASKED: &str = outbox::JOIN_REQUEST;
pub const ANSWERED: &str = outbox::JOIN_ANSWER;

/// The tries at joining, counted per account and per address. Each application has its own.
pub struct JoinLimits {
    account: Limiter,
    address: Limiter,
}

impl Default for JoinLimits {
    fn default() -> Self {
        Self { account: Limiter::new(TRIES_PER_ACCOUNT, WINDOW, LIMITED_KEYS), address: Limiter::new(TRIES_PER_ADDRESS, WINDOW, LIMITED_KEYS) }
    }
}

impl JoinLimits {
    /// Counts a try of `user_id` from `client`, whatever its code; an error once there have been
    /// too many within the hour from this account, or from this address when it is the caller's
    /// own (behind a proxy without a named header everybody shares one, and is counted per account
    /// alone). A try the account's limit refuses is not counted against the address.
    pub fn count(&self, user_id: Id, client: &ClientIp) -> ApiResult<()> {
        let allowed = self.account.hit(&user_id.to_string()) && client.own().is_none_or(|address| self.address.hit(&address.to_string()));

        if !allowed {
            return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", "Too many attempts to join; try again in an hour"));
        }

        Ok(())
    }
}

/// Requests to join are made and withdrawn by the person in their browser: a token that leaked
/// must not knock on other organizations' doors in their name, nor a session confined to one
/// organization (`AuthUser::confined`).
pub fn in_person(caller: &Account) -> ApiResult<()> {
    if caller.via_token() {
        return Err(ApiError::forbidden("Requests to join are made in the browser, signed in, not with an API token"));
    }

    caller.refuse_confined()
}

/// The code out of what the person typed or pasted: the code itself, or a link that ends in
/// `#<code>`.
pub fn clean_code(typed: &str) -> String {
    let typed = typed.trim();
    let code = typed.rsplit_once('#').map_or(typed, |(_, after)| after);

    code.trim().to_lowercase().chars().take(LONGEST_CODE).collect()
}

/// The code of `org_id`, for its owners to share.
pub fn join_code(connection: &Connection, org_id: Id) -> ApiResult<String> {
    query_one(connection, "SELECT join_code FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?.ok_or_else(|| ApiError::not_found("Organization"))
}

/// Gives `org_id` a new code: the old one, and every link with it, stops working. Requests
/// already made with it stay, for the owners to answer.
pub fn new_join_code(connection: &Connection, actor: &Actor, org_id: Id) -> ApiResult<String> {
    let code = auth::random_token()?[..32].to_string();
    connection.execute("UPDATE organization SET join_code = ?1 WHERE id = ?2", (&code, org_id))?;
    // That the code changed, never the code.
    audit::record(connection, actor, org_id, AuditKind::JoinCodeRenewed, Target::new("organization", Some(org_id), ""), json!({}))?;

    Ok(code)
}

/// The signed-in `caller` asks to join the organization whose code is `code`. Nothing tells them
/// whether there is such an organization: a wrong code, one replaced since, the code of an
/// organization they are one of the people of (switched off there or not), one they have a request
/// waiting in already, or one that turned them down less than `AFTER_REFUSAL_DAYS` ago, all end
/// here without a word, as a request that went out does. Only what is the caller's own is said:
/// too many requests of theirs waiting, which is asked before the code is looked at.
///
/// A request tells every active owner of the organization: a notification there, and a mail,
/// unless that owner was sent a mail about this person's request there less than
/// `MAILED_AGAIN_AFTER_HOURS` ago.
///
/// While the instance sends mail, the caller asks only once their address is confirmed
/// (`signup::require_confirmed`, TEAM-64), which is also asked before the code is: a newcomer in no
/// organization, and a member as well, who may have founded one and then changed their address to
/// somebody else's.
pub fn ask(tx: &Tx, caller: &Account, code: &str) -> ApiResult<()> {
    in_person(caller)?;
    // It may have been suspended or deleted since the request came in: nobody would be let in.
    accounts::refuse_work(tx, caller.id())?;
    signup::require_confirmed(tx, caller.id())?;

    let waiting: i64 = tx.query_row("SELECT count(*) FROM org_join_request WHERE user_id = ?1 AND decision IS NULL", [caller.id()], |row| row.get(0))?;

    if waiting >= MAX_WAITING {
        return Err(ApiError::conflict("You have 5 requests to join waiting already; withdraw one first"));
    }

    let code = clean_code(code);

    if code.is_empty() {
        return Ok(());
    }

    let Some(org_id) = query_one::<Id>(tx, "SELECT id FROM organization WHERE join_code = ?1", [&code], |row| row.get(0))? else {
        return Ok(());
    };

    // An organization that is to be deleted takes nobody in (TEAM-63); asking it does nothing, as
    // asking with a wrong code does.
    if orgs::is_member(tx, org_id, caller.id())? || super::org_deletion::is_frozen(tx, org_id)? {
        return Ok(());
    }

    let ago = |since: chrono::Duration| (chrono::Utc::now() - since).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let held: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM org_join_request WHERE org_id = ?1 AND user_id = ?2
                          AND (decision IS NULL OR (decision = 'rejected' AND decided_at > ?3)))",
        (org_id, caller.id(), ago(chrono::Duration::days(AFTER_REFUSAL_DAYS))),
        |row| row.get(0),
    )?;

    if held {
        return Ok(());
    }

    tx.execute(
        "INSERT INTO org_join_request (org_id, user_id, created_at, asked_from) VALUES (?1, ?2, ?3, ?4)",
        (org_id, caller.id(), &tx.now, caller.org()),
    )?;
    let request_id = tx.last_insert_rowid();
    let owners: Vec<Id> = query_all(
        tx,
        "SELECT user_id FROM org_member WHERE org_id = ?1 AND role = 'owner' AND active = 1 ORDER BY user_id",
        [org_id],
        |row| row.get(0),
    )?;

    let mailed_since = ago(chrono::Duration::hours(MAILED_AGAIN_AFTER_HOURS));

    for owner in owners {
        notifications::notify_in_org(tx, owner, org_id, ASKED, &format!("{} asks to join the organization", caller.name()))?;

        let mailed_lately: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM mail_outbox m JOIN org_join_request r ON r.id = m.request_id
                             WHERE m.user_id = ?1 AND m.kind = ?2 AND r.org_id = ?3 AND r.user_id = ?4 AND m.sent_at > ?5)",
            (owner, ASKED, org_id, caller.id(), &mailed_since),
            |row| row.get(0),
        )?;

        if !mailed_lately {
            outbox::queue_about_request(tx, owner, ASKED, request_id)?;
        }
    }

    tx.emit_to_owners(org_id, CHANGED, json!({}))
}

/// The requests waiting in `org_id`, oldest first, for its owners to answer.
pub fn waiting(connection: &Connection, org_id: Id) -> ApiResult<Vec<JoinRequest>> {
    query_all(
        connection,
        "SELECT r.id, r.user_id, u.name, u.email, r.created_at FROM org_join_request r JOIN user u ON u.id = r.user_id
         WHERE r.org_id = ?1 AND r.decision IS NULL ORDER BY r.created_at, r.id",
        [org_id],
        |row| Ok(JoinRequest { id: row.get(0)?, user_id: row.get(1)?, name: row.get(2)?, email: row.get(3)?, created_at: row.get(4)? }),
    )
}

/// The requests of `user_id` still waiting, oldest first.
pub fn own(connection: &Connection, user_id: Id) -> ApiResult<Vec<OwnJoinRequest>> {
    query_all(
        connection,
        "SELECT r.id, o.name, r.created_at FROM org_join_request r JOIN organization o ON o.id = r.org_id
         WHERE r.user_id = ?1 AND r.decision IS NULL ORDER BY r.created_at, r.id",
        [user_id],
        |row| Ok(OwnJoinRequest { id: row.get(0)?, organization: row.get(1)?, created_at: row.get(2)? }),
    )
}

/// The requests of `user_id` an owner declined in the last `AFTER_REFUSAL_DAYS`, while asking that
/// organization again is held: a newcomer in no organization, who has no notifications, sees them
/// in the lobby.
pub fn declined(connection: &Connection, user_id: Id) -> ApiResult<Vec<OwnJoinRequest>> {
    let since = (chrono::Utc::now() - chrono::Duration::days(AFTER_REFUSAL_DAYS)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    query_all(
        connection,
        "SELECT r.id, o.name, r.created_at FROM org_join_request r JOIN organization o ON o.id = r.org_id
         WHERE r.user_id = ?1 AND r.decision = 'rejected' AND r.decided_at > ?2 ORDER BY r.decided_at DESC, r.id",
        (user_id, since),
        |row| Ok(OwnJoinRequest { id: row.get(0)?, organization: row.get(1)?, created_at: row.get(2)? }),
    )
}

fn no_request() -> ApiError {
    ApiError::not_found("Join request")
}

/// An owner of the caller's organization answers one of its waiting requests. A request of
/// another organization is refused as a missing one: ids are counted across all of them.
///
/// `approve` is the role the owner gives with yes (`OrgRole::Member` unless they chose otherwise),
/// None for no. The role is the owner's choice at this moment, never the code's: a link that leaked
/// must not let anybody in as an owner.
///
/// Yes makes the person one of this organization's people with that role, and nothing else
/// changes: their sessions, their tokens and what they have in their other organizations stay where
/// they were. Somebody who left or was removed has no membership left, so they come back with the
/// role chosen now, not the one they had; somebody who became one of the people here meanwhile (an
/// invitation) stays as they are, role and all. Either way, the person hears the answer.
pub fn decide(tx: &Tx, caller: &AuthUser, request_id: Id, approve: Option<OrgRole>) -> ApiResult<()> {
    caller.require_owner()?;
    let org_id = caller.org;
    let found: Option<(Id, Option<Id>)> = query_one(
        tx,
        "SELECT user_id, asked_from FROM org_join_request WHERE id = ?1 AND org_id = ?2 AND decision IS NULL",
        (request_id, org_id),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some((user_id, asked_from)) = found else { return Err(no_request()) };
    // Chosen before the person joins: an organization they could not yet act in is no place to
    // tell them they may.
    let told_in = told_in(tx, user_id, asked_from)?;

    tx.execute(
        "UPDATE org_join_request SET decision = ?1, decided_by = ?2, decided_at = ?3 WHERE id = ?4",
        (if approve.is_some() { "approved" } else { "rejected" }, caller.id, &tx.now, request_id),
    )?;

    if let Some(role) = approve {
        // A former member's record stays, as when one comes back through an invitation: the pages
        // show nobody who is a member as a former one (`users::former_members`).
        orgs::add_member(tx, org_id, user_id, role)?;
        // Somebody waiting in no organization finds themselves in this one, if a password lets them in.
        if orgs::adopt_newcomer_sessions(tx, user_id, org_id)? {
            required::note(tx.app(), tx, org_id, user_id)?;
        }
        // An invitation into this organization has nothing left to offer but its projects.
        invitations::use_up(tx, org_id, user_id)?;
    }

    let (decided, details) = match approve {
        // The role they have now: the one chosen, unless they were one of the people here already.
        Some(_) => {
            let role: String = tx.query_row("SELECT role FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id), |row| row.get(0))?;
            (AuditKind::JoinRequestApproved, json!({ "request": request_id, "role": role }))
        }
        None => (AuditKind::JoinRequestRejected, json!({ "request": request_id })),
    };
    tx.audit(org_id, decided, Target::user(tx, user_id)?, details)?;

    let organization: String = tx.query_row("SELECT name FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?;
    let text = if approve.is_some() {
        format!("Your request to join {organization} was accepted")
    } else {
        format!("Your request to join {organization} was declined")
    };

    if let Some(told_in) = told_in {
        notifications::notify_in_org(tx, user_id, told_in, ANSWERED, &text)?;
    }

    outbox::queue_about_request(tx, user_id, ANSWERED, request_id)?;

    tx.emit_to_owners(org_id, CHANGED, json!({}))
}

/// Where the person who asked hears the answer: the organization they asked from, while they are
/// still active in it, otherwise the first one they are active in and their password lets them into. Not the
/// one they asked to join: one that said no is not theirs to look at, and one that said yes they reach only once they
/// switch to it. Nor one that lets them in only with a company account (`sso::required`): who else they asked is not
/// for whoever runs its provider to read. They hear it where they asked, in no organization, and by mail.
fn told_in(tx: &Tx, user_id: Id, asked_from: Option<Id>) -> ApiResult<Option<Id>> {
    if let Some(org_id) = asked_from {
        let active: Option<i64> =
            query_one(tx, "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2 AND active = 1", (org_id, user_id), |row| row.get(0))?;

        if active.is_some() {
            return Ok(Some(org_id));
        }
    }

    required::open_org(tx.app(), tx, user_id)
}

/// The signed-in `caller` withdraws one of their requests that still waits. It stays on record as
/// withdrawn, the mail about it that has not gone out yet does not go, and what the owners were
/// told of it and have not read yet is taken back: it is news of nothing.
pub fn withdraw(tx: &Tx, caller: &Account, request_id: Id) -> ApiResult<()> {
    in_person(caller)?;
    let org_id: Option<Id> = query_one(
        tx,
        "SELECT org_id FROM org_join_request WHERE id = ?1 AND user_id = ?2 AND decision IS NULL",
        (request_id, caller.id()),
        |row| row.get(0),
    )?;
    let Some(org_id) = org_id else { return Err(no_request()) };

    close_as_withdrawn(tx, caller.id(), request_id, org_id)
}

/// Withdraws every request of `user_id` that still waits: their address has changed, and the
/// owners were shown the old one, which may be all that made them say yes. Asking again shows the
/// new one, confirmed first while the instance sends mail (`ask`). Also once their account is
/// suspended (`accounts`): nobody is let in as it, and the owners read what they would had the person
/// withdrawn it.
pub fn withdraw_all(tx: &Tx, user_id: Id) -> ApiResult<()> {
    let waiting: Vec<(Id, Id)> =
        query_all(tx, "SELECT id, org_id FROM org_join_request WHERE user_id = ?1 AND decision IS NULL", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    for (request_id, org_id) in waiting {
        close_as_withdrawn(tx, user_id, request_id, org_id)?;
    }

    Ok(())
}

fn close_as_withdrawn(tx: &Tx, user_id: Id, request_id: Id, org_id: Id) -> ApiResult<()> {
    tx.execute(
        "UPDATE org_join_request SET decision = 'withdrawn', decided_by = ?1, decided_at = ?2 WHERE id = ?3",
        (user_id, &tx.now, request_id),
    )?;
    // Only one request of a person waits in an organization at a time: the owners' unread news of
    // this person asking there is of this request.
    tx.execute(
        "DELETE FROM notification WHERE org_id = ?1 AND kind = ?2 AND actor_id = ?3 AND read_at IS NULL",
        (org_id, ASKED, user_id),
    )?;

    tx.emit_to_owners_as(&Actor::user(user_id), org_id, CHANGED, json!({}))
}

/// Closes the request of `user_id` waiting in `org_id`, if any, once they have become one of its
/// people another way (an invitation they accepted): there is nothing left to answer. As when the
/// person withdraws it, what the owners were told of it and have not read yet is taken back, and
/// their list of requests is told it changed.
pub fn joined_otherwise(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    let closed = tx.execute(
        "UPDATE org_join_request SET decision = 'joined', decided_at = ?3 WHERE org_id = ?1 AND user_id = ?2 AND decision IS NULL",
        (org_id, user_id, &tx.now),
    )?;

    if closed == 0 {
        return Ok(());
    }

    tx.execute(
        "DELETE FROM notification WHERE org_id = ?1 AND kind = ?2 AND actor_id = ?3 AND read_at IS NULL",
        (org_id, ASKED, user_id),
    )?;

    tx.emit_to_owners(org_id, CHANGED, json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn from(ip: &str) -> ClientIp {
        ClientIp { ip: Some(ip.parse::<IpAddr>().unwrap()), trusted: true }
    }

    #[test]
    fn the_code_comes_out_of_a_link_or_as_it_was_typed() {
        assert_eq!(clean_code("  ABCdef12 "), "abcdef12");
        assert_eq!(clean_code("https://hub.example/join#ABCdef12"), "abcdef12");
        assert_eq!(clean_code("/join# abc "), "abc");
        assert_eq!(clean_code(""), "");
        assert_eq!(clean_code(&"x".repeat(500)).len(), LONGEST_CODE);
    }

    #[test]
    fn an_account_gets_its_tries_and_no_more() {
        let limits = JoinLimits::default();
        let shared = ClientIp::default();

        assert!((0..TRIES_PER_ACCOUNT).all(|_| limits.count(1, &shared).is_ok()));
        let refused = limits.count(1, &shared).unwrap_err();
        assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
        // Another account behind the same shared proxy is counted on its own.
        assert!(limits.count(2, &shared).is_ok());
    }

    #[test]
    fn an_address_gets_its_tries_across_accounts() {
        let limits = JoinLimits::default();
        let address = from("203.0.113.9");
        let mut account = 0;

        for _ in 0..TRIES_PER_ADDRESS {
            account += 1;
            assert!(limits.count(account, &address).is_ok());
        }

        // A fresh account from the same address is refused; from another address it is not.
        assert!(limits.count(account + 1, &address).is_err());
        assert!(limits.count(account + 2, &from("198.51.100.7")).is_ok());
    }

    #[test]
    fn a_try_the_account_refuses_does_not_use_up_the_address() {
        let limits = JoinLimits::default();
        let address = from("203.0.113.9");

        for _ in 0..TRIES_PER_ACCOUNT + 20 {
            let _ = limits.count(1, &address);
        }

        // The address counted the account's ten allowed tries, not the refused ones.
        assert!((0..TRIES_PER_ADDRESS - TRIES_PER_ACCOUNT).all(|n| limits.count(100 + Id::from(n), &address).is_ok()));
    }
}
