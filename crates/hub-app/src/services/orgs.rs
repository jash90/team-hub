//! Organizations: a company and the people in it (TEAM-54). For now there is one, number 1,
//! and everybody belongs to it; the plan in TEAM-52 cuts them off from each other step by step.

use hub_core::{AuditKind, Id, MyOrganization, Organization};
use rusqlite::Connection;
use serde_json::json;

use crate::app::{App, Tx};
use crate::auth::{self, Account, AuthUser};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{change, Target};
use crate::services::limits;
use crate::services::membership::{self, CLAIMED};
use crate::services::personal_keys;
use crate::services::sso::required;

/// The organization everything belonged to before there were organizations. Code that does not
/// know a better one yet names it, so that the later steps of TEAM-52 can find every such place.
pub const FIRST_ORG: Id = 1;

// What somebody is in an organization; the instance's administrator (the operator) is
// something else, and owns no organization for being it.
pub use hub_core::OrgRole;

/// The longest name an organization may have.
const LONGEST_NAME: usize = 80;

/// The event that tells an organization's people its name changed.
pub const RENAMED: &str = "org.renamed";

/// Where an issue of `org_id` is read, as a link that leaves the application (a mail, an agent's
/// answer) or crosses organizations: issue keys are unique only within an organization, so the
/// link names it, and a browser acting in another one switches to it first.
pub fn issue_path(key: &str, org_id: Id) -> String {
    format!("/issue/{key}?org={org_id}")
}

/// The same with the instance's address in front: `base` as configured, with or without the
/// slash at its end.
pub fn issue_url(base: &str, key: &str, org_id: Id) -> String {
    format!("{}{}", base.trim_end_matches('/'), issue_path(key, org_id))
}

/// The organization `org_id`, as its people see it, with the deletion its owners asked for while
/// it waits (TEAM-63) and its suspension while it lasts (TEAM-178).
pub fn organization(connection: &Connection, org_id: Id) -> ApiResult<Organization> {
    let organization = query_one(connection, "SELECT id, name FROM organization WHERE id = ?1", [org_id], |row| {
        Ok(Organization { id: row.get(0)?, name: row.get(1)?, deletion: None, suspension: None })
    })?
    .ok_or_else(|| ApiError::not_found("Organization"))?;

    Ok(Organization {
        deletion: crate::services::org_deletion::pending(connection, org_id)?,
        suspension: crate::services::suspension::of(connection, org_id)?,
        ..organization
    })
}

/// The organizations `caller` is an active member of, with their role in each, by name; the one they
/// act in alone when they are confined to it (`AuthUser::confined`).
pub fn memberships(connection: &Connection, caller: &AuthUser) -> ApiResult<Vec<MyOrganization>> {
    query_all(
        connection,
        "SELECT o.id, o.name, m.role, o.delete_after, o.suspended_at IS NOT NULL FROM org_member m JOIN organization o ON o.id = m.org_id
         WHERE m.user_id = ?1 AND m.active = 1 AND (?2 IS NULL OR o.id = ?2) ORDER BY o.name COLLATE NOCASE, o.id",
        (caller.id, caller.only_org()),
        |row| {
            let role: String = row.get(2)?;

            Ok(MyOrganization {
                id: row.get(0)?,
                name: row.get(1)?,
                role: OrgRole::parse(&role).unwrap_or(OrgRole::Member),
                delete_after: row.get(3)?,
                suspended: row.get(4)?,
            })
        },
    )
}

/// Gives `org_id` a new name: trimmed, 1 to `LONGEST_NAME` characters. Its owners alone do this
/// (the caller checks); everybody in it hears of it.
pub fn rename(tx: &Tx, org_id: Id, name: &str) -> ApiResult<Organization> {
    let name = clean_name(name)?;
    let before = organization(tx, org_id)?.name;

    tx.execute("UPDATE organization SET name = ?1 WHERE id = ?2", (name, org_id))?;
    tx.emit_in(org_id, RENAMED, None, json!({ "name": name }))?;

    if before != name {
        tx.audit(org_id, AuditKind::OrgRenamed, Target::new("organization", Some(org_id), name), json!({ "name": change(before, name) }))?;
    }

    organization(tx, org_id)
}

/// The name whoever sets the instance up gives its first organization, in the place of the one every
/// instance starts with: nobody was there to hear of another, so no event and no entry in the audit
/// log tells of it, unlike [`rename`].
pub fn name_first(connection: &Connection, name: &str) -> ApiResult<()> {
    connection.execute("UPDATE organization SET name = ?1 WHERE id = ?2", (clean_name(name)?, FIRST_ORG))?;

    Ok(())
}

/// An organization's name as typed: trimmed, 1 to `LONGEST_NAME` characters.
pub fn clean_name(name: &str) -> ApiResult<&str> {
    let name = name.trim();

    if name.is_empty() || name.chars().count() > LONGEST_NAME {
        return Err(ApiError::bad_request("The organization needs a name of 1 to 80 characters"));
    }

    Ok(name)
}

/// The sessions of `user_id` that act in no organization (`auth::Newcomer`) act in `org_id`
/// from now on, which the person has just become an active member of: the page they wait on finds
/// them there when it loads again. A session in no organization holds nothing of any, so it keeps
/// its CSRF token. None of them is confined (`AuthUser::confined`): one that was ends with its organization.
/// Where a password does not let them in (`sso::required`) they stay as they are. Whether any moved.
pub fn adopt_newcomer_sessions(tx: &Tx, user_id: Id, org_id: Id) -> ApiResult<bool> {
    if required::refusal(tx.app(), tx, user_id, Some(org_id))?.is_some() {
        return Ok(false);
    }

    Ok(tx.execute("UPDATE session SET org_id = ?1 WHERE user_id = ?2 AND org_id IS NULL AND sso_org_id IS NULL", (org_id, user_id))? > 0)
}

/// Moves the browser session `session_token` of `user_id` to `org_id` under a new CSRF token, and
/// answers that token: a page still open on the organization it acted in would otherwise send its
/// writes there. Nothing else of the person moves: their other sessions and their API tokens stay
/// where they were. `None` when there is no such session (an API token has none), or when it is
/// confined to another organization (`AuthUser::confined`; whoever moves one refuses it first). Whether
/// their password lets them in there (`sso::required`) is asked before as well.
pub fn move_session(app: &App, connection: &Connection, user_id: Id, org_id: Id, session_token: Option<&str>) -> ApiResult<Option<String>> {
    let Some(session_token) = session_token else { return Ok(None) };
    let csrf = auth::random_token()?;
    let by_password: Option<bool> = query_one(
        connection,
        "UPDATE session SET org_id = ?1, csrf = ?2 WHERE id = ?3 AND user_id = ?4 AND (sso_org_id IS NULL OR sso_org_id = ?1) RETURNING sso_org_id IS NULL",
        (org_id, &csrf, auth::digest(session_token), user_id),
        |row| row.get(0),
    )?;

    if by_password == Some(true) {
        required::note(app, connection, org_id, user_id)?;
    }

    Ok(by_password.map(|_| csrf))
}

/// The browser session of `caller` (`session_token`) acts in `org_id` from now on, which they are
/// an active member of; answers the session's new CSRF token. An organization they are not in, or
/// no longer active in, is refused as one that does not exist, so that trying numbers tells nobody
/// which organizations there are, and so is every other one for a confined caller
/// (`AuthUser::confined`). One that asks its members for its own sign-in says so (`sso::required`).
/// Switching to the one the session is in changes nothing. A session in none goes into one the same way: its
/// person may be let in with a password by now.
pub fn switch(app: &App, connection: &Connection, caller: &Account, org_id: Id, session_token: Option<&str>) -> ApiResult<Option<String>> {
    if caller.via_token() {
        return Err(ApiError::forbidden("An API token acts in its own organization; only a browser session switches"));
    }

    membership::refuse_newcomer(connection, caller)?;

    // Before the organization is looked for: which others the person is in is not told either.
    if Some(org_id) != caller.org() {
        caller.refuse_confined()?;
    }

    let active: Option<i64> =
        query_one(connection, "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2 AND active = 1", (org_id, caller.id()), |row| row.get(0))?;

    if active.is_none() {
        return Err(ApiError::not_found("Organization"));
    }

    if Some(org_id) == caller.org() {
        return Ok(None);
    }

    if let Some(refusal) = required::refusal(app, connection, caller.id(), Some(org_id))? {
        return Err(refusal);
    }

    let csrf = move_session(app, connection, caller.id(), org_id, session_token)?;

    if csrf.is_none() {
        // The session ended meanwhile: the browser signs in again.
        return Err(ApiError::unauthorized());
    }

    Ok(csrf)
}

/// Makes `user_id` a member of `org_id`; one who already is keeps their role. Refused while the
/// organization has as many people as it may. Every way into an organization passes here, so what the
/// identity provider of another one could put on the account, the keys of theirs and the accounts linked
/// elsewhere that a confined session saved (`AuthUser::confined`), goes in the same transaction: it
/// must not serve them in this one. The person reads that it went.
pub fn add_member(tx: &Tx, org_id: Id, user_id: Id, role: OrgRole) -> ApiResult<()> {
    limits::refuse_if_people_full(tx, org_id, Some(user_id))?;
    tx.execute(
        "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (?1, ?2, ?3, 1, ?4) ON CONFLICT (org_id, user_id) DO NOTHING",
        (org_id, user_id, role.as_str(), now_iso()),
    )?;
    personal_keys::member_joined(tx, org_id, user_id)?;

    for module in &tx.app().modules {
        module.member_joined(tx, org_id, user_id)?;
    }

    Ok(())
}

/// The first organization `user_id` is active in. A session starts in the first one their password lets them into
/// (`sso::required::open_org`).
pub fn home_org(connection: &Connection, user_id: Id) -> ApiResult<Option<Id>> {
    query_one(connection, "SELECT org_id FROM org_member WHERE user_id = ?1 AND active = 1 ORDER BY org_id LIMIT 1", [user_id], |row| row.get(0))
}

/// The organization a project belongs to; work in the background on a project acts in it.
pub fn project_org(connection: &Connection, project_id: Id) -> ApiResult<Id> {
    query_one(connection, "SELECT org_id FROM project WHERE id = ?1", [project_id], |row| row.get(0))?.ok_or_else(|| ApiError::not_found("Project"))
}

/// Whether `user_id` is one of the people of `org_id`, active in it or not: whether, for that
/// organization, the person exists at all. A deactivated member (`org_member.active = 0`) is
/// still the organization's person, to be found, named and reactivated; only somebody without a
/// membership is a stranger. What a person may do now asks for an active membership instead
/// (`auth`).
pub fn is_member(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<bool> {
    let found: Option<i64> = query_one(connection, "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id), |row| row.get(0))?;

    Ok(found.is_some())
}

/// How many active owners `org_id` has, besides `user_id`, who can sign in: an organization
/// keeps at least one. An owner whose account nobody has claimed yet (`membership::CLAIMED`) may
/// never come.
pub fn other_owners(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<i64> {
    Ok(connection.query_row(
        &format!(
            "SELECT count(*) FROM org_member m JOIN user u ON u.id = m.user_id
             WHERE m.org_id = ?1 AND m.user_id != ?2 AND m.role = 'owner' AND m.active = 1 AND u.active = 1 AND {CLAIMED}"
        ),
        (org_id, user_id),
        |row| row.get(0),
    )?)
}

/// Refuses somebody who is not one of the people of `org_id` the way a missing person is refused,
/// so that an organization learns nothing about the people of another.
pub fn require_member(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    if is_member(connection, org_id, user_id)? {
        Ok(())
    } else {
        Err(ApiError::not_found("User"))
    }
}

/// Whether `user_id` belongs to an organization other than `org_id` too. What is stored on the
/// account itself (its role, whether it is active) is then not one organization's to change.
pub fn belongs_elsewhere(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<bool> {
    let found: Option<i64> =
        query_one(connection, "SELECT 1 FROM org_member WHERE user_id = ?1 AND org_id != ?2 LIMIT 1", (user_id, org_id), |row| row.get(0))?;

    Ok(found.is_some())
}

/// Refuses a confined `caller` (`AuthUser::confined`) what the account has once for all its
/// organizations, their own keys and their GitHub account say, while they belong to another one too: the
/// identity provider of one organization must not decide what the others see and use. A password changes it in
/// an organization it opens; where it opens none, the refusal does not send them to sign in with one.
pub fn refuse_shared(app: &App, connection: &Connection, caller: &AuthUser) -> ApiResult<()> {
    if !caller.confined || !belongs_elsewhere(connection, caller.org, caller.id)? {
        return Ok(());
    }

    if required::open_org(app, connection, caller.id)?.is_none() {
        return Err(ApiError::forbidden(
            "This is the same in all your organizations, and each of them lets you in only with a company account. You can change it once an owner of one of them lets its members' passwords in again",
        ));
    }

    caller.refuse_confined()
}

/// The organization of the project an issue is in.
pub fn issue_org(connection: &Connection, issue_id: Id) -> ApiResult<Id> {
    query_one(connection, "SELECT p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = ?1", [issue_id], |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Issue"))
}

/// A condition limiting `column` (a user id) to the people of the organization bound to the `?`
/// it contains, deactivated ones among them (see `is_member`).
pub fn members_of(column: &str) -> String {
    format!("{column} IN (SELECT user_id FROM org_member WHERE org_id = ?)")
}
