//! The audit log of each organization (TEAM-63): who changed its people, its settings and keys,
//! its connections and its projects, who asked for an archive of its data, and when.
//!
//! An entry is written in the transaction of the change it describes, so a change that is rolled
//! back leaves none, and only for a real change: a form saved as it was writes nothing. It is
//! written where the action is, not where rows happen to change: approving a request to join adds
//! a member, but the log says the request was approved, once.
//!
//! What an entry says is built from names the caller picks, never from what a request sent: a key
//! is named, and whether it was set, rotated or removed, never its value nor its hint (the last
//! characters of the value). The owners of the organization and the administrator of the instance
//! read it (`list`); a year later it goes (`retention::AUDIT_DAYS`).

use std::collections::{BTreeMap, BTreeSet};

use hub_core::{AuditEntry, AuditKind, AuditPage, Id};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::access::ProjectAccess;
use crate::app::{Actor, Tx};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};

/// Who acts, in an organization's log, when the administrator of the instance changes what is
/// every organization's at once and is none of that organization's people.
pub const INSTANCE: &str = "instance";

/// Who the log of `org_id` names for the administrator of the instance, `actor`, acting on it from
/// outside its own work (a module switched for every organization, its storage quota): themselves
/// when they are one of its people, otherwise `INSTANCE`, never which account.
pub fn as_operator(connection: &Connection, actor: &Actor, org_id: Id) -> ApiResult<Actor> {
    let member = match actor.user_id {
        Some(user_id) => crate::services::orgs::is_member(connection, org_id, user_id)?,
        None => false,
    };

    Ok(if member { actor.clone() } else { Actor::system(INSTANCE) })
}

/// What an entry is about: its kind, its id when it has one, and its name as it is now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub kind: &'static str,
    pub id: Option<Id>,
    pub label: String,
    /// The key of the project it is in.
    pub project: Option<String>,
}

impl Target {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn new(kind: &'static str, id: Option<Id>, label: impl Into<String>) -> Self {
        Self { kind, id, label: label.into(), project: None }
    }

    /// A person by their account's name, for one who is, or was until now, one of the
    /// organization's people.
    pub fn user(connection: &Connection, user_id: Id) -> ApiResult<Self> {
        let name: Option<String> = query_one(connection, "SELECT name FROM user WHERE id = ?1", [user_id], |row| row.get(0))?;

        Ok(Self::new("user", Some(user_id), name.unwrap_or_default()))
    }

    /// An invitation by the address and the name the owner typed: never the account the address
    /// may have, whose existence an invitation must not reveal.
    pub fn invitation(email: &str, name: &str) -> Self {
        let label = if name.trim().is_empty() { email.to_string() } else { format!("{name} <{email}>") };

        Self::new("invitation", None, label)
    }

    /// A project by its key.
    pub fn project(project_id: Id, key: &str) -> Self {
        Self { kind: "project", id: Some(project_id), label: key.to_string(), project: Some(key.to_string()) }
    }

    /// Something inside the project of `access`.
    pub fn in_project(access: &ProjectAccess, kind: &'static str, id: Option<Id>, label: impl Into<String>) -> Self {
        Self { kind, id, label: label.into(), project: Some(access.key.clone()) }
    }
}

/// Writes one entry to the log of `org_id`, on behalf of `actor`, on the real clock (a write may be
/// dated earlier, an import say; the log says when it was done).
pub fn record(connection: &Connection, actor: &Actor, org_id: Id, kind: AuditKind, target: Target, detail: Value) -> ApiResult<()> {
    let actor_name: Option<String> = match actor.user_id {
        Some(user_id) => query_one(connection, "SELECT name FROM user WHERE id = ?1", [user_id], |row| row.get(0))?,
        None => None,
    };

    connection.execute(
        "INSERT INTO org_audit (org_id, at, actor_id, actor_name, actor_label, kind, target_type, target_id, target_label, project, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        (
            org_id,
            now_iso(),
            actor.user_id,
            actor_name,
            &actor.label,
            kind.as_str(),
            target.kind,
            target.id,
            &target.label,
            &target.project,
            detail.to_string(),
        ),
    )?;

    Ok(())
}

impl Tx<'_> {
    /// An entry in the log of `org_id`, on behalf of whoever this transaction acts for.
    pub fn audit(&self, org_id: Id, kind: AuditKind, target: Target, detail: Value) -> ApiResult<()> {
        record(self, &self.actor, org_id, kind, target, detail)
    }

    /// An entry in the log of the organization of the project of `access`.
    pub fn audit_project(&self, access: &ProjectAccess, kind: AuditKind, target: Target, detail: Value) -> ApiResult<()> {
        let org_id = crate::services::orgs::project_org(self, access.id)?;
        let target = Target { project: Some(access.key.clone()), ..target };

        record(self, &self.actor, org_id, kind, target, detail)
    }
}

/// `{ "from": before, "to": after }`, how an entry says a value changed.
pub fn change(before: impl Into<Value>, after: impl Into<Value>) -> Value {
    json!({ "from": before.into(), "to": after.into() })
}

/// A row as a JSON object, read with `sql` (one `json_object(...)` column, `?1` the id); `Null`
/// when there is no such row. Two of them, before and after a change, go to `differences`.
pub fn row(connection: &Connection, sql: &str, id: Id) -> ApiResult<Value> {
    let text: Option<String> = query_one(connection, sql, [id], |row| row.get(0))?;

    Ok(text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))
}

/// The fields whose values differ between two objects, each as `change(before, after)`.
pub fn differences(before: &Value, after: &Value) -> Map<String, Value> {
    let empty = Map::new();
    let (old, new) = (before.as_object().unwrap_or(&empty), after.as_object().unwrap_or(&empty));
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();

    keys.into_iter()
        .filter_map(|key| {
            let (from, to) = (old.get(key).cloned().unwrap_or(Value::Null), new.get(key).cloned().unwrap_or(Value::Null));

            (from != to).then(|| (key.clone(), change(from, to)))
        })
        .collect()
}

/// What an organization keeps under one area (`agents`, `jira`, `schedule`) before a save: its
/// settings (`org_setting` with the key `area` or `area:…`) and which of its keys
/// (`org_secret` named `area.…`) are set, each with its sealed bytes, so that a key saved again
/// shows as rotated. Compared with what is there afterwards by `settings_changed`.
pub struct Snapshot {
    area: &'static str,
    settings: BTreeMap<String, String>,
    secrets: BTreeMap<String, Vec<u8>>,
}

impl Snapshot {
    pub fn take(connection: &Connection, org_id: Id, area: &'static str) -> ApiResult<Self> {
        let settings = query_all(
            connection,
            "SELECT key, value FROM org_setting WHERE org_id = ?1 AND (key = ?2 OR substr(key, 1, length(?2) + 1) = ?2 || ':')",
            (org_id, area),
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        let secrets = query_all(
            connection,
            "SELECT name, sealed FROM org_secret WHERE org_id = ?1 AND substr(name, 1, length(?2) + 1) = ?2 || '.'",
            (org_id, area),
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )?;

        Ok(Self { area, settings: settings.into_iter().collect(), secrets: secrets.into_iter().collect() })
    }
}

/// Writes what an owner's save under `before`'s area changed in `org_id`: one `SettingsChanged`
/// entry naming every setting that changed, with its values before and after, and one entry for
/// each key that was set, rotated or removed, by name alone. Nothing when nothing changed.
pub fn settings_changed(connection: &Connection, actor: &Actor, org_id: Id, before: Snapshot) -> ApiResult<()> {
    let after = Snapshot::take(connection, org_id, before.area)?;
    let changes = changed_settings(&before, &after);

    if !changes.is_empty() {
        record(connection, actor, org_id, AuditKind::SettingsChanged, Target::new("settings", None, before.area), json!({ "changes": changes }))?;
    }

    let names: BTreeSet<&String> = before.secrets.keys().chain(after.secrets.keys()).collect();

    for name in names {
        let kind = match (before.secrets.get(name), after.secrets.get(name)) {
            (None, Some(_)) => AuditKind::SecretSet,
            (Some(old), Some(new)) if old != new => AuditKind::SecretRotated,
            (Some(_), None) => AuditKind::SecretRemoved,
            _ => continue,
        };

        record(connection, actor, org_id, kind, Target::new("secret", None, name.as_str()), json!({}))?;
    }

    Ok(())
}

/// The settings whose values differ between two snapshots of one area, each as `change(before, after)`.
fn changed_settings(before: &Snapshot, after: &Snapshot) -> Map<String, Value> {
    let parse = |text: Option<&String>| text.map(|text| serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))).unwrap_or(Value::Null);
    let keys: BTreeSet<&String> = before.settings.keys().chain(after.settings.keys()).collect();

    keys.into_iter()
        .filter_map(|key| {
            let (old, new) = (before.settings.get(key), after.settings.get(key));

            (old != new).then(|| (key.clone(), change(parse(old), parse(new))))
        })
        .collect()
}

/// Writes what the instance's administrator, `actor`, changed of `org_id`'s limits under `before`'s
/// area: one entry of `kind` naming every setting that changed, with its values before and after,
/// on behalf of whom `as_operator` names. Nothing when nothing changed.
pub fn operator_changed(connection: &Connection, actor: &Actor, org_id: Id, before: Snapshot, kind: AuditKind, target: Target) -> ApiResult<()> {
    let after = Snapshot::take(connection, org_id, before.area)?;
    let changes = changed_settings(&before, &after);

    if changes.is_empty() {
        return Ok(());
    }

    record(connection, &as_operator(connection, actor, org_id)?, org_id, kind, target, json!({ "changes": changes }))
}

/// Which entries to read: older than `before` (an id), of a kind or a group of kinds (`member`
/// takes `member.role_changed` and the rest), by one person; at most `limit`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AuditQuery {
    pub before: Option<Id>,
    pub kind: Option<String>,
    pub actor: Option<Id>,
    pub limit: Option<i64>,
}

pub const PAGE: i64 = 50;
const LONGEST_PAGE: i64 = 200;

/// A page of the log of `org_id`, newest first. Only that organization's entries: an id of another
/// one's given as `before` only says where to start.
pub fn list(connection: &Connection, org_id: Id, query: &AuditQuery) -> ApiResult<AuditPage> {
    let limit = query.limit.unwrap_or(PAGE).clamp(1, LONGEST_PAGE);
    let kind = query.kind.as_deref().map(str::trim).filter(|kind| !kind.is_empty());

    if kind.is_some_and(|kind| kind.chars().any(|character| !(character.is_ascii_lowercase() || character == '_' || character == '.'))) {
        return Err(ApiError::bad_request("That is not a kind of entry of the audit log"));
    }

    let mut entries = query_all(
        connection,
        "SELECT a.id, a.at, a.actor_id, coalesce(a.actor_name, u.name), a.actor_label, a.kind, a.target_type, a.target_id, a.target_label,
                a.project, a.detail
         FROM org_audit a LEFT JOIN user u ON u.id = a.actor_id
         WHERE a.org_id = ?1 AND (?2 IS NULL OR a.id < ?2)
           AND (?3 IS NULL OR a.kind = ?3 OR substr(a.kind, 1, length(?3) + 1) = ?3 || '.')
           AND (?4 IS NULL OR a.actor_id = ?4)
         ORDER BY a.id DESC LIMIT ?5",
        (org_id, query.before, kind, query.actor, limit + 1),
        |row| {
            let kind: String = row.get(5)?;
            let detail: String = row.get(10)?;

            Ok((
                kind,
                AuditEntry {
                    id: row.get(0)?,
                    at: row.get(1)?,
                    actor_id: row.get(2)?,
                    actor_name: row.get(3)?,
                    actor_label: row.get(4)?,
                    kind: AuditKind::OrgRenamed,
                    target_type: row.get(6)?,
                    target_id: row.get(7)?,
                    target_label: row.get(8)?,
                    project: row.get(9)?,
                    detail: serde_json::from_str(&detail).unwrap_or_else(|_| json!({})),
                },
            ))
        },
    )?;

    let more = entries.len() as i64 > limit;
    entries.truncate(limit as usize);
    let next_before = if more { entries.last().map(|(_, entry)| entry.id) } else { None };
    // A kind a later version wrote, read by an earlier one after a rollback, is left out.
    let entries = entries.into_iter().filter_map(|(kind, entry)| AuditKind::parse(&kind).map(|kind| AuditEntry { kind, ..entry })).collect();

    Ok(AuditPage { entries, next_before })
}
