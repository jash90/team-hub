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
