//! A person deletes their own account (TEAM-184).
//!
//! It goes at once, in one transaction, and nobody brings it back. `plan` says before what it does to
//! each of the person's organizations, and what refuses it for now: the last owner of an organization
//! with other people, the last owner of the instance's first organization, the last administrator of the
//! instance, and whatever holds the deletion of an organization that would go with the account
//! (`org_deletion::refuse_if_busy`). `delete` asks the same again, and that the person saw which
//! organizations go: an organization they are the only one able to sign in to is deleted with the
//! account, after the usual `org_deletion::GRACE_DAYS`, in which nobody is left to take that back.
//!
//! What was the person's own goes: what let them in (the password, sessions, API tokens, connected apps,
//! paired desktop apps, links), which terms they accepted, their keys, the GitHub account they linked, an access to Atlassian
//! an organization had from them, their mail and notifications, what they watched, their requests to
//! join, the filters nobody else saw, their runners. What they asked for and is not done yet is called
//! off (`Module::account_deleting`).
//!
//! What they did in the organizations stays, and names a deleted account. The row of `user` is emptied
//! rather than deleted, since issues, comments, files, tasks, runs and jobs point at it, and SQLite
//! would give its number, and with it whatever still carries the number, to somebody else. Its name is
//! `DELETED_NAME`, also where the name was copied into a text the application wrote: the history of who
//! an issue was assigned to, other people's notifications, a task's last failure, and what the modules
//! keep. Its address is one nobody can have (`DELETED_DOMAIN`).
//!
//! Copies that stay for a time: the audit logs of the organizations, which are only ever added to, for a
//! year (`retention::AUDIT_DAYS`); the transcripts of agent runs (`retention::AGENT_RUN_EVENT_DAYS`);
//! archives of the organizations' data, for a week; copies of the database (`services::backups`); mail
//! that went out. And for good the names of their runners on what those did, what people and agents
//! wrote, a name in a comment say, and what came from Jira, Confluence or GitHub.
//!
//! Somebody who cannot sign in, suspended or in no organization any more, asks the instance's
//! administrator, who does it for them (`delete_for`), and for nobody who can. The address of an account
//! deleted while it is suspended stays closed to new accounts (`accounts::is_barred`).

use chrono::Utc;
use hub_core::{AccountDeletion, AccountDeletionOrganization, AccountDeletionOutcome, Id, User};
use rusqlite::Connection;
use serde_json::json;

use crate::app::{Actor, App, Tx};
use crate::auth::Account;
use crate::client::ClientIp;
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::invitations::{self, compose, unreachable};
use crate::services::mail::{self, Message};
use crate::services::orgs::FIRST_ORG;
use crate::services::{accounts, atlassian, audit, joining, membership, org_deletion, orgs, outbox, users};

/// What a deleted account is called wherever something still names it. The pages say it in the
/// reader's language.
pub const DELETED_NAME: &str = "Deleted account";
/// Where a deleted account's address is: nobody reads mail there (RFC 2606), and no account is given an
/// address there (`users::clean_email`).
pub const DELETED_DOMAIN: &str = "deleted.invalid";

/// The organizations the account `?1` is in or has left. A copy of the name of a person whose account is
/// deleted is looked for in these alone when nothing but the name tells whose it is: somebody of the same
/// name elsewhere keeps theirs. A namesake in one of them does not, and a name the person had before they
/// changed it stays.
pub const THEIR_ORGS: &str = "SELECT org_id FROM org_member WHERE user_id = ?1 UNION SELECT org_id FROM org_former_member WHERE user_id = ?1";

/// The tables whose rows of a person (`user_id`) are theirs alone and go with the account. What a
/// module keeps is its own to delete (`Module::account_deleting`); `org_member` and what depends on it go
/// with `membership::remove`.
const OWN: [&str; 22] = [
    "session",
    "user_identity",
    "api_token",
    "runner_credential",
    "desktop_pairing",
    "oauth_grant",
    "oauth_request",
    "invitation",
    "password_link",
    "address_link",
    "signup_join_code",
    "terms_acceptance",
    "org_join_request",
    "atlassian_oauth_state",
    "sso_state",
    "sso_sign_in",
    "mail_preference",
    "mail_digest",
    "mail_outbox",
    "notification",
    "watcher",
    "project_member",
];

pub fn is_deleted(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT deleted_at IS NOT NULL FROM user WHERE id = ?1", [user_id], |row| row.get(0))?.unwrap_or(false))
}

/// What deleting the account `user_id` does to each of its organizations, by name, and what refuses it.
pub fn plan(app: &App, connection: &Connection, user_id: Id) -> ApiResult<AccountDeletion> {
    let operator = format!("SELECT {} FROM user u WHERE u.id = ?1", membership::OPERATES);
    let operates: bool = connection.query_row(&operator, [user_id], |row| row.get(0))?;
    let mut reached = atlassian::connected_by(connection, user_id)?;
    reached.extend(atlassian::tokens_of(connection, user_id)?.into_iter().filter(|(_, _, token)| *token).map(|(org_id, _, _)| org_id));
    // Somebody suspended counts among the others: restored, they would find their work gone.
    let found: Vec<(Id, String, bool, Option<String>, bool)> = query_all(
        connection,
        &format!(
            "SELECT o.id, o.name, m.role = 'owner' AND m.active = 1, o.delete_after,
                    EXISTS (SELECT 1 FROM org_member w JOIN user u ON u.id = w.user_id
                            WHERE w.org_id = o.id AND w.user_id != ?1 AND w.active = 1 AND {})
             FROM org_member m JOIN organization o ON o.id = m.org_id WHERE m.user_id = ?1 ORDER BY o.name COLLATE NOCASE, o.id",
            membership::CLAIMED
        ),
        [user_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    )?;
    let ends_atlassian_elsewhere = reached.iter().any(|org_id| found.iter().all(|(id, ..)| id != org_id));
    let organizations = found
        .into_iter()
        .map(|(id, name, owner, delete_after, others)| {
            let last = owner && delete_after.is_none() && orgs::other_owners(connection, id, user_id)? == 0;
            let reason = if !last {
                None
            } else if id == FIRST_ORG {
                Some("The first organization of this instance is never deleted: make somebody else its owner first".to_string())
            } else if others {
                Some("Other people are in this organization: make one of them its owner first, or delete the organization".to_string())
            } else {
                match org_deletion::refuse_if_busy(app, connection, id) {
                    Ok(()) => None,
                    Err(refused) if refused.status == axum::http::StatusCode::CONFLICT => Some(refused.message),
                    Err(error) => return Err(error),
                }
            };
            let outcome = match (&reason, last) {
                (Some(_), _) => AccountDeletionOutcome::Refused,
                (None, true) => AccountDeletionOutcome::Deleted,
                (None, false) => AccountDeletionOutcome::Leaves,
            };

            Ok(AccountDeletionOrganization { id, name, outcome, reason, delete_after, ends_atlassian: reached.contains(&id) })
        })
        .collect::<ApiResult<Vec<_>>>()?;

    Ok(AccountDeletion { organizations, last_operator: operates && membership::other_operators(connection, user_id)? == 0, ends_atlassian_elsewhere })
}

/// The plan of `user_id`, unless something in it refuses the deletion, or the organizations that go
/// with the account are not `confirmed`, the ones the plan showed: another person may have left one
/// since, and it goes only once whoever deletes the account has read that.
fn check(app: &App, connection: &Connection, user_id: Id, confirmed: &[Id], by_operator: bool) -> ApiResult<AccountDeletion> {
    if is_deleted(connection, user_id)? {
        return Err(ApiError::not_found("Account"));
    }

    if by_operator && invitations::can_sign_in(connection, user_id)? == Some(true) {
        return Err(ApiError::conflict("This person can sign in: only they delete their account"));
    }

    let plan = plan(app, connection, user_id)?;

    if plan.last_operator {
        return Err(ApiError::conflict("This is the last administrator of this instance"));
    }

    if let Some(reason) = plan.organizations.iter().find_map(|organization| organization.reason.clone()) {
        return Err(ApiError::conflict(reason));
    }

    let going = |id: &Id| plan.organizations.iter().any(|organization| organization.id == *id && organization.outcome == AccountDeletionOutcome::Deleted);

    if !confirmed.iter().all(going) || plan.organizations.iter().any(|organization| going(&organization.id) && !confirmed.contains(&organization.id)) {
        return Err(ApiError::conflict("What goes with the account has changed since you looked; read it again"));
    }

    Ok(plan)
}

/// The plan of the signed-in `caller`, for the dialog to show before the password is asked for.
pub fn own_plan(app: &App, connection: &Connection, caller: &Account) -> ApiResult<AccountDeletion> {
    in_person(caller)?;

    plan(app, connection, caller.id())
}

fn in_person(caller: &Account) -> ApiResult<()> {
    if caller.via_token() {
        return Err(ApiError::forbidden("An account is deleted in the browser, signed in, not with an API token"));
    }

    // It goes from every organization the person is in.
    caller.refuse_confined()
}

/// The signed-in `caller` deletes their account, with their `password`, and with it the organizations
/// `confirmed`. A wrong password counts as a try at signing in.
pub fn delete_own(app: &App, caller: &Account, password: &str, confirmed: &[Id], client: &ClientIp) -> ApiResult<()> {
    in_person(caller)?;
    let user_id = caller.id();
    users::confirm_password(app, user_id, password, client)?;
    delete(app, caller.actor(), user_id, confirmed, false)?;
    tracing::info!("user {user_id} deleted their account");

    Ok(())
}

/// The instance's administrator deletes the account whose address is `email` for its person, who cannot
/// sign in to do it (the caller checks who asks). The organizations are told what they are told when the
/// administrator suspends somebody: not which account did it.
pub fn delete_for(app: &App, email: &str, confirmed: &[Id]) -> ApiResult<()> {
    let email = users::clean_email(email)?;
    let found: Option<Id> = app.read(|connection| query_one(connection, "SELECT id FROM user WHERE email = ?1", [&email], |row| row.get(0)))?;
    let user_id = found.ok_or_else(|| ApiError::not_found("Account"))?;

    delete(app, Actor::system(audit::INSTANCE), user_id, confirmed, true)?;
    tracing::info!("the administrator deleted account {user_id}");

    Ok(())
}

fn delete(app: &App, actor: Actor, user_id: Id, confirmed: &[Id], by_operator: bool) -> ApiResult<()> {
    let connected = app.read(|connection| {
        check(app, connection, user_id, confirmed, by_operator)?;

        atlassian::connected_by(connection, user_id)
    })?;
    // As an owner who disconnects does (`Module::atlassian_disconnecting`): what the modules registered
    // at Atlassian goes while the access still works, and each holds its own work off until it is gone.
    let held: Vec<Box<dyn std::any::Any>> =
        connected.iter().flat_map(|org_id| app.modules.iter().filter_map(move |module| module.atlassian_disconnecting(app, *org_id))).collect();

    let (letter, after) = app.write(actor, |tx| {
        let plan = check(app, tx, user_id, confirmed, by_operator)?;
        let person = users::get_user(tx, user_id)?;
        let letter = farewell(app, tx, &person)?;
        let tokens = atlassian::tokens_of(tx, user_id)?;
        // First, so that whatever is written about the person from here on names a deleted account.
        empty(tx, &person)?;

        for organization in plan.organizations.iter().filter(|organization| organization.outcome == AccountDeletionOutcome::Deleted) {
            org_deletion::set_off(tx, organization.id, user_id, Utc::now())?;
        }

        for org_id in atlassian::connected_by(tx, user_id)? {
            atlassian::disconnect(tx, &tx.actor, org_id)?;
        }

        for (org_id, product, token) in tokens {
            atlassian::forget_token(tx, &tx.actor, org_id, &product, token)?;
        }

        let mut after = Vec::new();

        for module in &app.modules {
            after.extend(module.account_deleting(tx, &person)?);
        }

        forget_name(tx, user_id)?;
        forget_own(tx, user_id)?;

        for organization in &plan.organizations {
            membership::remove(tx, organization.id, user_id)?;
        }

        // Those they left before too: the pages of both name a deleted account from now on.
        let orgs: Vec<Id> = query_all(tx, "SELECT org_id FROM org_former_member WHERE user_id = ?1 ORDER BY org_id", [user_id], |row| row.get(0))?;

        for org_id in orgs {
            tx.emit_in(org_id, accounts::CHANGED, None, json!({ "userId": user_id, "deleted": true }))?;
        }

        Ok((letter, after))
    })?;
    drop(held);

    for work in after {
        work(app);
    }

    if let Some(letter) = letter {
        if let Err(error) = mail::send(app, &letter) {
            tracing::warn!("the mail about a deleted account did not go out: {}", error.for_log());
        }
    }

    Ok(())
}

/// Empties the row of `person`: it names nobody, lets nobody in and has no address anybody could take.
/// The address of an account that is suspended leaves its digest (`accounts::is_barred`).
fn empty(tx: &Tx, person: &User) -> ApiResult<()> {
    let barred = accounts::is_suspended(tx, person.id)?.then(|| accounts::barred_digest(tx.app(), &person.email));
    tx.execute(
        "UPDATE user SET name = ?2, email = ?3, password_hash = NULL, role = 'member', active = 0, email_proven = 0, github_login = NULL, language = '',
                suspended_at = NULL, suspension_reason = NULL, deleted_at = ?4, barred_address = ?5
         WHERE id = ?1",
        (person.id, DELETED_NAME, format!("deleted-{}@{DELETED_DOMAIN}", person.id), &tx.now, barred),
    )?;

    Ok(())
}

/// Deletes what is the person's own, in every organization and in none.
fn forget_own(tx: &Tx, user_id: Id) -> ApiResult<()> {
    // The owners whom a request waits for read that it was withdrawn.
    joining::withdraw_all(tx, user_id)?;

    for table in OWN {
        tx.execute(&format!("DELETE FROM {table} WHERE user_id = ?1"), [user_id])?;
    }

    // Deletion anonymizes the account in place, so foreign key actions do not run.
    tx.execute("DELETE FROM restricted_reader WHERE user_id = ?1", [user_id])?;
    tx.execute("DELETE FROM restricted_issue WHERE owner_id = ?1", [user_id])?;
    tx.execute("UPDATE issue_triage SET decided_by = NULL WHERE decided_by = ?1", [user_id])?;
    tx.execute("UPDATE initiative_update SET owner_id = NULL, reminded = 1 WHERE owner_id = ?1", [user_id])?;

    // A credential of somebody else's that they let take agent runs, which no longer does.
    tx.execute("UPDATE runner_credential SET agent_runs_by = NULL WHERE agent_runs_by = ?1", [user_id])?;
    tx.execute("DELETE FROM filter WHERE owner_id = ?1 AND shared = 0", [user_id])?;
    // With the colon after the number: `user:1` begins the keys of user 12 as well.
    tx.execute("DELETE FROM secret WHERE name GLOB ?1", [format!("user:{user_id}:*")])?;

    Ok(())
}

/// Puts `DELETED_NAME` where the core copied the person's name into a text: found by the ids beside it
/// and by the words the application wrote around it, so that a name they had before goes too.
fn forget_name(tx: &Tx, user_id: Id) -> ApiResult<()> {
    for (name, reference) in [("old_value", "old_ref"), ("new_value", "new_ref")] {
        tx.execute(
            &format!("UPDATE change SET {name} = ?2 WHERE field IN ('assignee', 'reporter') AND {reference} = ?1"),
            (user_id.to_string(), DELETED_NAME),
        )?;
    }

    let renamed = |table: &str, column: &str, condition: &str| {
        format!("UPDATE {table} SET {column} = ?2 || substr({column}, instr({column}, ?3)) WHERE {condition} AND instr({column}, ?3) > 1")
    };

    for (kind, words) in [("mention", " mentioned you in "), ("comment", " commented on "), (outbox::JOIN_REQUEST, " asks to join the organization")] {
        let theirs = "actor_id = ?1 AND kind = ?4 AND text NOT LIKE 'You were mentioned in %'";
        tx.execute(&renamed("notification", "text", theirs), (user_id, DELETED_NAME, words, kind))?;
    }

    // What `schedule::running` says of whoever a task runs as.
    for words in [" has been deactivated, and the task runs", " can no longer see this project, and the task runs"] {
        tx.execute(&renamed("scheduled_task", "last_error", "run_as = ?1"), (user_id, DELETED_NAME, words))?;
    }

    Ok(())
}

/// The mail that tells the address of `person` that the account is gone, in the person's language; none
/// while the instance sends no mail, or where nobody would read it.
fn farewell(app: &App, connection: &Connection, person: &User) -> ApiResult<Option<Message>> {
    if !mail::ready(connection)? || unreachable(&person.email) {
        return Ok(None);
    }

    let language: String = connection.query_row("SELECT language FROM user WHERE id = ?1", [person.id], |row| row.get(0))?;
    let start = app.config.base_url.trim_end_matches('/');

    Ok(Some(if language == "pl" {
        compose(
            &person.email,
            "Twoje konto w TeamHub zostało usunięte".to_string(),
            "Cześć!".to_string(),
            vec![
                "Konto TeamHub z tym adresem zostało usunięte. Nikt się już na nie nie zaloguje i nie da się go przywrócić.".to_string(),
                "Zadania, komentarze i pliki w organizacjach, które zostają, są tam nadal i mają podpis „Usunięte konto”.".to_string(),
            ],
            "Przejdź do TeamHub",
            "Jeśli to nie była Twoja decyzja, napisz do osoby, która prowadzi ten TeamHub.".to_string(),
            start,
        )
    } else {
        compose(
            &person.email,
            "Your TeamHub account is deleted".to_string(),
            "Hello,".to_string(),
            vec![
                "The TeamHub account with this address has been deleted. Nobody can sign in to it any more, and it cannot be brought back.".to_string(),
                "Issues, comments and files in organizations that stay are still there, signed \u{201c}Deleted account\u{201d}.".to_string(),
            ],
            "Go to TeamHub",
            "If this was not your decision, write to whoever runs this TeamHub.".to_string(),
            start,
        )
    }))
}
