//! The instance's administrator suspends an organization and restores it (TEAM-178).
//!
//! A suspended organization is frozen the way one that is to be deleted is (`services::org_deletion`,
//! whose `is_frozen` knows both causes): its people read everything, nobody changes its data, its
//! schedule, syncs, imports and runners stop, its webhooks are acknowledged and ignored, and nobody
//! joins it; each person still changes their own account and leaves. Its owners may still download an
//! archive of its data and ask for its deletion, so that nobody's data is held back. A suspension and
//! a deletion neither start nor end one another: a deletion asked for goes on, and is taken back, in a
//! suspended organization too.
//!
//! It has a reason, which the organization's people read with it and its owners are mailed
//! (`outbox::ORG_SUSPENDED`). Its audit log and its live events
//! say that the administrator of the instance did it, never which account (`audit::as_operator`).
//! Nothing waits to be brought back: restored, the organization works again as before. An import from
//! Jira it stopped is not taken up by itself, though; an owner starts it again.
//!
//! The administrator sees, of every organization, how many people it has and who owns it
//! (`organizations`), and nothing of what is in it. The first organization of the instance, the one it
//! was set up with, is never suspended.

use hub_core::{AuditKind, Id, InstanceOrgOwner, InstanceOrganization, OrgSuspension};
use rusqlite::Connection;
use serde_json::json;

use crate::app::{Actor, App};
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::orgs::FIRST_ORG;
use crate::services::{outbox, storage};

/// The event that tells an organization's people that it was suspended or restored: the pages load
/// the organization again.
pub const CHANGED: &str = "org.suspension";
/// The longest reason for a suspension.
const LONGEST_REASON: usize = 500;

/// The suspension of `org_id`, while it lasts.
pub fn of(connection: &Connection, org_id: Id) -> ApiResult<Option<OrgSuspension>> {
    query_one(connection, "SELECT suspended_at, suspension_reason FROM organization WHERE id = ?1 AND suspended_at IS NOT NULL", [org_id], |row| {
        Ok(OrgSuspension { suspended_at: row.get(0)?, reason: row.get::<_, Option<String>>(1)?.unwrap_or_default() })
    })
}

/// The reason of a suspension, an organization's or an account's (`services::accounts`), as typed:
/// trimmed, 1 to `LONGEST_REASON` characters.
pub(super) fn clean_reason(reason: &str) -> ApiResult<&str> {
    let reason = reason.trim();

    if reason.is_empty() || reason.chars().count() > LONGEST_REASON {
        return Err(ApiError::bad_request("A suspension needs a reason of 1 to 500 characters"));
    }

    Ok(reason)
}

/// Suspends `org_id` for `reason`, 1 to `LONGEST_REASON` characters for its people to read and its
/// owners to be mailed. The administrator's alone (the caller checks), `actor` being their account.
pub fn suspend(app: &App, actor: &Actor, org_id: Id, reason: &str) -> ApiResult<()> {
    let reason = clean_reason(reason)?;

    if org_id == FIRST_ORG {
        return Err(ApiError::conflict("The first organization of this instance cannot be suspended"));
    }

    change(app, actor, org_id, Some(reason))
}

/// Lifts the suspension of `org_id`. The administrator's alone (the caller checks).
pub fn restore(app: &App, actor: &Actor, org_id: Id) -> ApiResult<()> {
    change(app, actor, org_id, None)
}

/// Suspends `org_id` for `reason`, or restores it without one. Refused when it is so already.
fn change(app: &App, actor: &Actor, org_id: Id, reason: Option<&str>) -> ApiResult<()> {
    // Written as the instance: the event goes to the organization's people, who are not told which
    // account it was.
    app.write(Actor::system(audit::INSTANCE), |tx| {
        let name: String = query_one(tx, "SELECT name FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?
            .ok_or_else(|| ApiError::not_found("Organization"))?;
        let suspended_at = reason.map(|_| tx.now.as_str());
        let changed = tx.execute(
            "UPDATE organization SET suspended_at = ?1, suspension_reason = ?2 WHERE id = ?3 AND (suspended_at IS NULL) = (?1 IS NOT NULL)",
            (suspended_at, reason, org_id),
        )?;
        let (kind, detail, already) = match reason {
            Some(reason) => (AuditKind::OrgSuspended, json!({ "reason": reason }), "The organization is suspended already"),
            None => (AuditKind::OrgRestored, json!({}), "The organization is not suspended"),
        };

        if changed == 0 {
            return Err(ApiError::conflict(already));
        }

        if reason.is_some() {
            // One whose own account is suspended is told too: they still own it.
            let owners: Vec<Id> =
                query_all(tx, "SELECT user_id FROM org_member WHERE org_id = ?1 AND role = 'owner' AND active = 1 ORDER BY user_id", [org_id], |row| row.get(0))?;

            for owner in owners {
                outbox::queue_about_suspension(tx, owner, org_id, outbox::ORG_SUSPENDED)?;
            }
        }

        audit::record(tx, &audit::as_operator(tx, actor, org_id)?, org_id, kind, Target::new("organization", Some(org_id), name), detail)?;
        tx.emit_in(org_id, CHANGED, None, json!({ "suspended": reason.is_some() }))
    })?;
    tracing::info!("the administrator {} organization {org_id}", if reason.is_some() { "suspended" } else { "restored" });

    Ok(())
}

/// Every organization of the instance as its administrator sees it, by name.
pub fn organizations(connection: &Connection, app: &App) -> ApiResult<Vec<InstanceOrganization>> {
    let found = query_all(
        connection,
        "SELECT o.id, o.name, o.created_at, o.delete_after, (SELECT count(*) FROM org_member m WHERE m.org_id = o.id AND m.active = 1)
         FROM organization o ORDER BY o.name COLLATE NOCASE, o.id",
        [],
        |row| {
            Ok(InstanceOrganization {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
                delete_after: row.get(3)?,
                people: row.get(4)?,
                owners: Vec::new(),
                used_bytes: 0,
                suspension: None,
            })
        },
    )?;

    found
        .into_iter()
        .map(|organization| {
            let owners = query_all(
                connection,
                "SELECT u.id, u.name, u.email, EXISTS (SELECT 1 FROM mail_suppression s WHERE s.email = u.email)
                 FROM org_member m JOIN user u ON u.id = m.user_id
                 WHERE m.org_id = ?1 AND m.role = 'owner' AND m.active = 1 ORDER BY u.name COLLATE NOCASE, u.id",
                [organization.id],
                |row| Ok(InstanceOrgOwner { id: row.get(0)?, name: row.get(1)?, email: row.get(2)?, mail_stopped: row.get(3)? }),
            )?;

            Ok(InstanceOrganization {
                owners,
                used_bytes: storage::used_bytes(connection, app, organization.id)?,
                suspension: of(connection, organization.id)?,
                ..organization
            })
        })
        .collect()
}
