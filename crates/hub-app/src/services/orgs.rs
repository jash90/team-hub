//! Organizations: a company and the people in it (TEAM-54). For now there is one, number 1,
//! and everybody belongs to it; the plan in TEAM-52 cuts them off from each other step by step.

use hub_core::{Id, Role};
use rusqlite::Connection;

use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};

/// The organization everything belonged to before there were organizations. Code that does not
/// know a better one yet names it, so that the later steps of TEAM-52 can find every such place.
pub const FIRST_ORG: Id = 1;

/// What somebody is in an organization; an administrator of the instance is something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgRole {
    Owner,
    Member,
}

impl OrgRole {
    pub fn as_str(self) -> &'static str {
        match self {
            OrgRole::Owner => "owner",
            OrgRole::Member => "member",
        }
    }

    /// Until owners can be named (TEAM-62), the instance's administrators own organization 1.
    pub fn for_role(role: Role) -> Self {
        if role == Role::Admin {
            OrgRole::Owner
        } else {
            OrgRole::Member
        }
    }
}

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

/// Whether `user_id` is an active member of `org_id`: whether, for that organization, the person
/// exists at all.
pub fn is_member(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<bool> {
    let found: Option<i64> =
        query_one(connection, "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2 AND active = 1", (org_id, user_id), |row| row.get(0))?;

    Ok(found.is_some())
}

/// Refuses somebody who is not an active member of `org_id` the way a missing person is refused,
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

/// A condition limiting `column` (a user id) to the active members of the organization bound
/// to the `?` it contains.
pub fn members_of(column: &str) -> String {
    format!("{column} IN (SELECT user_id FROM org_member WHERE org_id = ? AND active = 1)")
}
