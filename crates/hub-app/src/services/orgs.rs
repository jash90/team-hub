//! Organizations: a company and the people in it (TEAM-54). For now there is one, number 1,
//! and everybody belongs to it; the plan in TEAM-52 cuts them off from each other step by step.

use hub_core::Id;
use rusqlite::Connection;

use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};

/// The organization everything belonged to before there were organizations. Code that does not
/// know a better one yet names it, so that the later steps of TEAM-52 can find every such place.
pub const FIRST_ORG: Id = 1;

// What somebody is in an organization; the instance's administrator (the operator) is
// something else, and owns no organization for being it.
pub use hub_core::OrgRole;

/// Makes `user_id` a member of `org_id`; one who already is keeps their role.
pub fn add_member(connection: &Connection, org_id: Id, user_id: Id, role: OrgRole) -> ApiResult<()> {
    connection.execute(
        "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (?1, ?2, ?3, 1, ?4) ON CONFLICT (org_id, user_id) DO NOTHING",
        (org_id, user_id, role.as_str(), now_iso()),
    )?;

    Ok(())
}

/// The organization a new session of `user_id` starts in: the first of theirs.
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
/// keeps at least one. An owner who has not set a password yet may never come.
pub fn other_owners(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<i64> {
    Ok(connection.query_row(
        "SELECT count(*) FROM org_member m JOIN user u ON u.id = m.user_id
         WHERE m.org_id = ?1 AND m.user_id != ?2 AND m.role = 'owner' AND m.active = 1 AND u.active = 1 AND u.password_hash IS NOT NULL",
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
