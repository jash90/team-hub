//! Who may see and change a project.
//!
//! An open project is visible to every signed-in person, and they may all work in it. A
//! private project exists only for its members. Viewers read; members edit issues;
//! project admins (and the lead, and the organization's owners) change its configuration.
//!
//! Organizations are cut off from each other here (TEAM-59): a request sees only the projects
//! of the organization it acts in, and an owner of that organization (`org_member.role`) is an
//! administrator of its projects alone. The instance's administrator owns no project for being
//! it (TEAM-62).
//!
//! A request that passes through a module (`AuthUser::through`) sees one thing less: a
//! project that has switched that module off is, for that request, not there. So a module's
//! routes and tools need no check of their own to respect the project's switch.

use hub_core::{Id, OrgRole, ProjectRole};
use rusqlite::types::Value;
use rusqlite::Connection;

use crate::auth::AuthUser;
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectAccess {
    pub id: Id,
    pub key: String,
    pub role: ProjectRole,
}

impl ProjectAccess {
    pub fn can_edit(&self) -> bool {
        self.role != ProjectRole::Viewer
    }

    pub fn require_edit(&self) -> ApiResult<()> {
        if self.can_edit() {
            Ok(())
        } else {
            Err(ApiError::forbidden("You can only view this project"))
        }
    }

    pub fn require_admin(&self) -> ApiResult<()> {
        if self.role == ProjectRole::Admin {
            Ok(())
        } else {
            Err(ApiError::forbidden("Only a project administrator can do that"))
        }
    }
}

/// The role a person has in a project, or none when it is private and they are not in it. The
/// one rule for a request (`resolve`) and for somebody who is not the caller (`user_sees_project`).
fn role_in(connection: &Connection, user_id: Id, is_owner: bool, project: &ProjectRow) -> ApiResult<Option<ProjectRole>> {
    let (id, _, lead_id, is_private, _) = project;
    let membership: Option<String> =
        query_one(connection, "SELECT role FROM project_member WHERE project_id = ?1 AND user_id = ?2", (id, user_id), |row| row.get(0))?;

    Ok(if is_owner || *lead_id == Some(user_id) {
        Some(ProjectRole::Admin)
    } else if let Some(role) = membership.as_deref().and_then(ProjectRole::parse) {
        Some(role)
    } else if !is_private {
        Some(ProjectRole::Member)
    } else {
        None
    })
}

fn resolve(connection: &Connection, user: &AuthUser, found: Option<ProjectRow>) -> ApiResult<ProjectAccess> {
    // A project of another organization, like a private one for outsiders, is indistinguishable
    // from a missing one.
    let project = found.filter(|project| project.4 == user.org).ok_or_else(|| ApiError::not_found("Project"))?;
    let role = role_in(connection, user.id, user.is_owner(), &project)?.ok_or_else(|| ApiError::not_found("Project"))?;
    let (id, key, _, _, _) = project;

    for module_id in &user.through {
        let off: Option<i64> =
            query_one(connection, "SELECT 1 FROM project_module_off WHERE project_id = ?1 AND module_id = ?2", (id, module_id), |row| row.get(0))?;

        if off.is_some() {
            return Err(ApiError::not_found("Project"));
        }
    }

    Ok(ProjectAccess { id, key, role })
}

/// Id, key, lead, private, organization.
type ProjectRow = (Id, String, Option<Id>, bool, Id);

const PROJECT_COLUMNS: &str = "SELECT id, key, lead_id, is_private, org_id FROM project";

fn project_row(row: &rusqlite::Row) -> rusqlite::Result<ProjectRow> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
}

pub fn project_access(connection: &Connection, user: &AuthUser, key: &str) -> ApiResult<ProjectAccess> {
    // The same key may name a project of another organization, which is never the one meant.
    let found = query_one(connection, &format!("{PROJECT_COLUMNS} WHERE key = ?1 COLLATE NOCASE AND org_id = ?2"), (key, user.org), project_row)?;

    resolve(connection, user, found)
}

pub fn project_access_by_id(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<ProjectAccess> {
    let found = query_one(connection, &format!("{PROJECT_COLUMNS} WHERE id = ?1"), [id], project_row)?;

    resolve(connection, user, found)
}

/// Whether somebody, not necessarily the caller, may see a project: for what is sent to people
/// (notifications), which must not tell anybody about a project they are not in. Nobody sees a
/// project of an organization they are not an active member of.
pub fn user_sees_project(connection: &Connection, user_id: Id, project_id: Id) -> ApiResult<bool> {
    let Some(project) = query_one(connection, &format!("{PROJECT_COLUMNS} WHERE id = ?1"), [project_id], project_row)? else {
        return Ok(false);
    };
    let Some(role) = query_one(
        connection,
        "SELECT m.role FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?2 AND m.active = 1 WHERE u.id = ?1",
        (user_id, project.4),
        |row| row.get::<_, String>(0),
    )?
    else {
        return Ok(false);
    };

    Ok(role_in(connection, user_id, OrgRole::parse(&role) == Some(OrgRole::Owner), &project)?.is_some())
}

/// A condition limiting `column` (a project id) to the projects `user` may see: those of the
/// organization the request acts in, and of them the private ones only to their people.
pub fn visible_projects(user: &AuthUser, column: &str) -> (String, Vec<Value>) {
    let (mut condition, mut params) = if user.is_owner() {
        (format!("{column} IN (SELECT id FROM project WHERE org_id = ?)"), vec![Value::Integer(user.org)])
    } else {
        (
            format!(
                "{column} IN (SELECT id FROM project WHERE org_id = ? AND (is_private = 0 OR lead_id = ? OR id IN (SELECT project_id FROM project_member WHERE user_id = ?)))"
            ),
            vec![Value::Integer(user.org), Value::Integer(user.id), Value::Integer(user.id)],
        )
    };

    for module_id in &user.through {
        condition.push_str(&format!(" AND {column} NOT IN (SELECT project_id FROM project_module_off WHERE module_id = ?)"));
        params.push(Value::Text(module_id.to_string()));
    }

    (condition, params)
}

/// A condition limiting `column` (a project id) to the projects that are not archived. For
/// what is gathered across projects without anybody naming one, such as "My work".
pub fn not_archived(column: &str) -> String {
    format!("{column} NOT IN (SELECT id FROM project WHERE archived = 1)")
}
