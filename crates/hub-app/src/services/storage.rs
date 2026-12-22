//! What each organization's files take on the server, and the two limits on taking more (TEAM-63).
//!
//! - Every organization has a quota: 5 GB unless the instance sets another default
//!   (`TEAM_HUB_ORG_QUOTA`, or the instance's operator without a restart, `limits::Knob::OrgQuota`)
//!   or the operator gives it one of its own. It covers the files people upload: attachments of
//!   issues and the files of test runs (the e2e module). An upload that would take the organization
//!   past its quota is refused with 413, and nothing of it stays. Nothing is ever deleted to make
//!   room: people delete what they no longer need, or the operator raises the quota. What the
//!   cleanup of old data removes (`services::retention`) stops counting.
//! - The instance keeps free disk for the database (`TEAM_HUB_DISK_RESERVE`, 2 GB): once less than
//!   that would be left on the disk of the data directory, every upload is refused with 507,
//!   whatever the quotas say, so that the database can go on writing. The daily copies of the
//!   database (`services::backups`) are no reason to refuse one: they go when a file that was
//!   accepted needs their room (`backups::give_way`). The others are part of the disk kept for the
//!   database, up to half of it and never of what a migration takes.
//! - Inside an organization the operator may also limit each project, and what one file of a test
//!   run and one run take (the e2e module's `limits`): an upload must fit those and the quota, and
//!   the refusal names the limit that ran out (`quota_full_of` for the quota, with its numbers).
//!
//! What an organization uses is a sum of running totals, each kept by triggers on the rows that
//! name files: the core's for attachments (`org_storage.attachment_bytes`), and one of each module
//! that keeps files (`Module::stored_bytes`; the e2e module's `e2e_storage`). A module keeps its
//! own total, so that its migrations need no table of a newer core. A check costs a row read per
//! total and never a walk over the disk. `recount` counts every total again from the rows; the
//! cleanup runs it every hour, so a total that went wrong somehow is right again within the hour.

use axum::http::StatusCode;
use hub_core::{AuditKind, Id, InstanceStorage, OrgStorage};
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;

use crate::app::{Actor, App};
use crate::config::Config;
use crate::db::query_all;
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::backups;
use crate::services::limits::{self, Knob};

/// The largest quota the operator may give an organization, or every one without its own (1 PiB):
/// anything more is a typo.
pub const LARGEST_QUOTA: i64 = 1 << 50;

/// The organization's files take all its quota allows.
pub fn quota_full() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "storage_quota",
        "This organization's files have used up its storage quota. Delete files it no longer needs, or ask the instance's operator for more room",
    )
}

/// The organization's files take all its quota allows, with the numbers: what they take and the
/// quota. For a refusal that can say them; one made while a body arrives says `quota_full`.
pub fn quota_full_of(storage: &OrgStorage) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "storage_quota",
        format!(
            "This organization's files have used up its storage quota of {} ({} used). Delete files it no longer needs, or ask the instance's operator for more room",
            size_text(storage.quota_bytes),
            size_text(storage.used_bytes)
        ),
    )
}

/// `bytes` as people read a size, as the web writes it (`bytes.ts`): powers of 1024, in the largest
/// unit it fills at least once, with at most one decimal and none when it is whole ("200 MB", "1.5 GB").
pub fn size_text(bytes: i64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    let tenths = (value * 10.0).round() / 10.0;

    match unit == 0 || tenths.fract() == 0.0 {
        true => format!("{} {}", tenths.round() as i64, UNITS[unit]),
        false => format!("{tenths:.1} {}", UNITS[unit]),
    }
}

/// The disk holds no more than the room kept for the database.
pub fn disk_short() -> ApiError {
    ApiError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "disk_reserve",
        "The server is short of disk space, so it takes no files for now. Ask the instance's operator to free some",
    )
}

/// What the files of `org_id` take: the core's attachments and every module's files.
pub fn used_bytes(connection: &Connection, app: &App, org_id: Id) -> ApiResult<i64> {
    let mut used: i64 = connection
        .query_row("SELECT attachment_bytes FROM org_storage WHERE org_id = ?1", [org_id], |row| row.get(0))
        .optional()?
        .unwrap_or(0);

    for module in &app.modules {
        used = used.saturating_add(module.stored_bytes(connection, org_id)?);
    }

    Ok(used)
}

/// An organization as `organizations` reads it: its id, name, own quota and when it is to be deleted.
type Found = (Id, String, Option<i64>, Option<String>);

/// The quota of every organization without one of its own, as it is now.
pub fn default_quota(connection: &Connection, config: &Config) -> ApiResult<i64> {
    limits::value(connection, config, Knob::OrgQuota)
}

fn storage_of(connection: &Connection, app: &App, default_quota: i64, (org_id, name, quota, delete_after): Found) -> ApiResult<OrgStorage> {
    Ok(OrgStorage {
        org_id,
        name,
        used_bytes: used_bytes(connection, app, org_id)?,
        quota_bytes: quota.unwrap_or(default_quota),
        custom_quota: quota.is_some(),
        delete_after,
    })
}

const ORGANIZATIONS: &str = "SELECT o.id, o.name, s.quota_bytes, o.delete_after FROM organization o LEFT JOIN org_storage s ON s.org_id = o.id";

fn organizations(connection: &Connection, filter: &str, params: impl rusqlite::Params) -> ApiResult<Vec<Found>> {
    query_all(connection, &format!("{ORGANIZATIONS} {filter}"), params, |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
}

/// What the files of `org_id` take, and its quota.
pub fn organization(connection: &Connection, app: &App, org_id: Id) -> ApiResult<OrgStorage> {
    let found = organizations(connection, "WHERE o.id = ?1", [org_id])?.pop().ok_or_else(|| ApiError::not_found("Organization"))?;

    storage_of(connection, app, default_quota(connection, &app.config)?, found)
}

/// Every organization's storage, by name, with what the instance keeps; for its operator.
pub fn instance(connection: &Connection, app: &App) -> ApiResult<InstanceStorage> {
    let default_quota_bytes = default_quota(connection, &app.config)?;
    let organizations = organizations(connection, "ORDER BY o.name COLLATE NOCASE, o.id", [])?
        .into_iter()
        .map(|found| storage_of(connection, app, default_quota_bytes, found))
        .collect::<ApiResult<Vec<_>>>()?;

    Ok(InstanceStorage {
        default_quota_bytes,
        disk_reserve_bytes: app.config.disk_reserve_bytes,
        free_bytes: free_bytes(&app.config).map(|free| i64::try_from(free).unwrap_or(i64::MAX)),
        takes_files: free_bytes(&app.config).is_none_or(|free| backups::leaves_reserve(&app.config, free, 0)),
        copies: backups::overview(&app.config),
        organizations,
    })
}

/// How much is free on the disk of the data directory, when the server can tell.
pub fn free_bytes(config: &Config) -> Option<u64> {
    config.free_space.at(&config.data_dir)
}

/// Refuses a file of `incoming` bytes when taking it would leave less free disk than the room kept
/// for the database, where the copies of the database count as `backups::leaves_reserve` says. A disk
/// the server cannot measure refuses nothing. Once every other check has let the file in too, call
/// `backups::give_way`.
pub fn check_disk(config: &Config, incoming: u64) -> ApiResult<()> {
    let Some(free) = free_bytes(config) else { return Ok(()) };

    if !backups::leaves_reserve(config, free, incoming) {
        tracing::warn!("an upload of {incoming} bytes is refused: {free} bytes are free, {} are kept for the database", config.disk_reserve_bytes);
        return Err(disk_short());
    }

    Ok(())
}

/// Refuses `incoming` more bytes for `org_id` when they would take it past its quota.
pub fn check_quota(connection: &Connection, app: &App, org_id: Id, incoming: u64) -> ApiResult<()> {
    let storage = organization(connection, app, org_id)?;

    if i128::from(storage.used_bytes) + i128::from(incoming) > i128::from(storage.quota_bytes) {
        return Err(quota_full());
    }

    Ok(())
}

/// Both checks, the disk first: a file of `incoming` bytes for `org_id`. When it passes, the daily
/// copies of the database give way to it.
pub fn check_upload(connection: &Connection, app: &App, org_id: Id, incoming: u64) -> ApiResult<()> {
    check_disk(&app.config, incoming)?;
    check_quota(connection, app, org_id, incoming)?;
    backups::give_way(&app.config, incoming);

    Ok(())
}

/// How many more bytes `org_id` may take.
pub fn room(connection: &Connection, app: &App, org_id: Id) -> ApiResult<u64> {
    let storage = organization(connection, app, org_id)?;

    Ok(u64::try_from(storage.quota_bytes.saturating_sub(storage.used_bytes)).unwrap_or(0))
}

/// Gives `org_id` a quota of its own, or the instance's default again with `None`. The operator's
/// alone (the caller checks), and written to the organization's audit log when it changed what is
/// stored, in bytes with `null` for the default: one of its own equal to the default is a change
/// too. A quota below what the organization already uses deletes nothing; it only refuses uploads
/// until enough is gone.
pub fn set_quota(connection: &Connection, app: &App, actor: &Actor, org_id: Id, quota: Option<i64>) -> ApiResult<OrgStorage> {
    if quota.is_some_and(|bytes| !(0..=LARGEST_QUOTA).contains(&bytes)) {
        return Err(ApiError::bad_request("A quota is a number of bytes from 0 to 1 PB, or none for the instance's default"));
    }

    let found = organization(connection, app, org_id)?;
    let before: Option<i64> =
        connection.query_row("SELECT quota_bytes FROM org_storage WHERE org_id = ?1", [org_id], |row| row.get(0)).optional()?.flatten();
    connection.execute(
        "INSERT INTO org_storage (org_id, quota_bytes) VALUES (?1, ?2) ON CONFLICT (org_id) DO UPDATE SET quota_bytes = excluded.quota_bytes",
        (org_id, quota),
    )?;

    if before != quota {
        let shown = audit::as_operator(connection, actor, org_id)?;
        let target = Target::new("organization", Some(org_id), found.name);
        audit::record(connection, &shown, org_id, AuditKind::OrgQuotaChanged, target, json!({ "quota": audit::change(before, quota) }))?;
    }

    organization(connection, app, org_id)
}

/// Counts the attachments of every organization again from their rows and writes that over the
/// running totals in `org_storage`. Answers the organizations whose total was wrong.
pub fn recount_attachments(connection: &Connection) -> ApiResult<Vec<Id>> {
    let wrong: Vec<Id> = query_all(
        connection,
        "SELECT o.id FROM organization o LEFT JOIN org_storage s ON s.org_id = o.id
         WHERE coalesce(s.attachment_bytes, 0) != (SELECT coalesce(sum(size), 0) FROM attachment a WHERE a.org_id = o.id) ORDER BY o.id",
        [],
        |row| row.get(0),
    )?;

    connection.execute(
        "INSERT INTO org_storage (org_id, attachment_bytes)
         SELECT o.id, (SELECT coalesce(sum(size), 0) FROM attachment a WHERE a.org_id = o.id) FROM organization o WHERE true
         ON CONFLICT (org_id) DO UPDATE SET attachment_bytes = excluded.attachment_bytes",
        [],
    )?;

    Ok(wrong)
}

/// Counts every organization's usage again from the rows that name files: the core's attachments
/// and each module's files (`Module::recount_stored_bytes`), each in the same transaction as its
/// total. Answers the organizations whose usage was wrong somewhere.
pub fn recount(app: &App) -> ApiResult<Vec<Id>> {
    app.db.write(|tx| {
        let mut wrong = recount_attachments(tx)?;

        for module in &app.modules {
            wrong.extend(module.recount_stored_bytes(tx)?);
        }

        wrong.sort_unstable();
        wrong.dedup();

        Ok(wrong)
    })
}

#[cfg(test)]
mod tests {
    use super::size_text;

    #[test]
    fn a_size_reads_as_the_web_writes_it() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1023), "1023 B");
        assert_eq!(size_text(1024), "1 KB");
        assert_eq!(size_text(200 * 1024 * 1024), "200 MB");
        assert_eq!(size_text(2 * 1024 * 1024 * 1024), "2 GB");
        assert_eq!(size_text(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
        assert_eq!(size_text(-5), "0 B");
    }
}
