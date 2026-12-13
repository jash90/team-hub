//! Modules per project. A module that is on for the instance can be switched off in one
//! project: its badges and its issue panel then stay away from that project's issues, and
//! the interface hides its navigation there.
//!
//! A module the instance's administrator switched off for a whole organization
//! (`limits::MODULES_OFF_SETTING`) counts as switched off in every project of it: each check below
//! reads both.

use std::collections::{HashMap, HashSet};

use hub_core::{AuditKind, Id, IssueRow};
use rusqlite::Connection;
use serde_json::json;

use crate::access::ProjectAccess;
use crate::app::Tx;
use crate::db::query_all;
use crate::error::ApiResult;
use crate::services::audit::Target;

/// Every project and module switched off for it by the administrator for its whole organization,
/// as rows of `project_id, module_id`.
const OFF_IN_ORG: &str = "SELECT p.id AS project_id, j.value AS module_id FROM project p
     JOIN org_setting s ON s.org_id = p.org_id AND s.key = 'operator:modules_off' JOIN json_each(s.value) j";

/// Ids of the modules switched off in the project, by the project or for its organization.
pub fn disabled_modules(connection: &Connection, project_id: Id) -> ApiResult<Vec<String>> {
    query_all(
        connection,
        &format!("SELECT module_id FROM project_module_off WHERE project_id = ?1 UNION SELECT module_id FROM ({OFF_IN_ORG}) WHERE project_id = ?1 ORDER BY 1"),
        [project_id],
        |row| row.get(0),
    )
}

/// Whether module `module_id` is switched off in the project, by the project or for its organization.
pub fn module_off_in_project(connection: &Connection, project_id: Id, module_id: &str) -> ApiResult<bool> {
    let off: Option<i64> = crate::db::query_one(
        connection,
        &format!(
            "SELECT 1 FROM project_module_off WHERE project_id = ?1 AND module_id = ?2
             UNION ALL SELECT 1 FROM ({OFF_IN_ORG}) WHERE project_id = ?1 AND module_id = ?2 LIMIT 1"
        ),
        (project_id, module_id),
        |row| row.get(0),
    )?;

    Ok(off.is_some())
}

/// A condition that limits `column` (a project id) to the projects where the module is not
/// switched off, by the project or for its organization. For what a module gathers across
/// projects, such as its section of "My work".
pub fn on_in_project(module_id: &str, column: &str) -> String {
    debug_assert!(module_id.chars().all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_'));

    format!(
        "{column} NOT IN (SELECT project_id FROM project_module_off WHERE module_id = '{module_id}')
         AND {column} NOT IN (SELECT project_id FROM ({OFF_IN_ORG}) WHERE module_id = '{module_id}')"
    )
}

/// A condition that limits `column` (an organization's id) to the organizations the instance's
/// administrator has not switched the module off for. For a module's background work.
pub fn on_in_org(module_id: &str, column: &str) -> String {
    debug_assert!(module_id.chars().all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_'));

    format!("{column} NOT IN (SELECT s.org_id FROM org_setting s JOIN json_each(s.value) j WHERE s.key = 'operator:modules_off' AND j.value = '{module_id}')")
}

/// Switches a module on or off in one project. The caller has checked that the module exists.
pub fn set_project_module(tx: &Tx, access: &ProjectAccess, module_id: &str, enabled: bool) -> ApiResult<()> {
    access.require_admin()?;

    let switched = if enabled {
        tx.execute("DELETE FROM project_module_off WHERE project_id = ?1 AND module_id = ?2", (access.id, module_id))?
    } else {
        tx.execute("INSERT OR IGNORE INTO project_module_off (project_id, module_id) VALUES (?1, ?2)", (access.id, module_id))?
    };

    if switched > 0 {
        let target = Target::in_project(access, "module", None, module_id);
        tx.audit_project(access, AuditKind::ProjectModuleSwitched, target, json!({ "enabled": enabled }))?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key, "module": module_id, "enabled": enabled }))
}

/// Removes from each row what modules switched off in the row's project attached to it.
pub fn drop_disabled(connection: &Connection, rows: &mut [IssueRow]) -> ApiResult<()> {
    let pairs: Vec<(Id, String)> = query_all(
        connection,
        &format!("SELECT project_id, module_id FROM project_module_off UNION SELECT project_id, module_id FROM ({OFF_IN_ORG})"),
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    if pairs.is_empty() {
        return Ok(());
    }

    let mut off: HashMap<Id, HashSet<String>> = HashMap::new();

    for (project_id, module_id) in pairs {
        off.entry(project_id).or_default().insert(module_id);
    }

    for row in rows {
        if let Some(modules) = off.get(&row.project_id) {
            row.ext.retain(|module_id, _| !modules.contains(module_id));
        }
    }

    Ok(())
}
