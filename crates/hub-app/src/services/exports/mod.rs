//! An archive of an organization's data and files, which its owners download (TEAM-63).
//!
//! An owner asks for one (`request`); it is made on a thread of its own (`spawn`, `build`), never
//! in the request. One organization has at most one being made at a time. The archive is a zip
//! file under the data directory (`exports/<org>/<random>.zip`) holding:
//!
//! - `data/<table>.json`: the organization's rows of every table that holds any, the core's and
//!   every module's (`Module::org_tables`), switched off or not, read in one snapshot of the
//!   database, as a JSON array of objects (column → value);
//! - `files/attachments/<id>/<name>`: the files attached to its issues;
//! - `files/e2e-test-files/<id>/<name>`: its projects' test files (TEAM-89), and whatever else a
//!   module keeps on disk with its rows (`Module::org_files`);
//! - `manifest.json`: what the archive holds, the tables left out and why, and the files that
//!   were missing on disk.
//!
//! Never in it: the rows of another organization, sign-in sessions, API tokens, the digests of
//! links and tokens, password hashes, sealed secrets (`org_secret`, `secret`), and the files of
//! test runs (screenshots, recordings, traces: their rows are in it, their bytes are not). Nor
//! what is a person's own, which no page shows an owner: filters nobody shared, notifications,
//! and the address and language of a former member's account. The audit log goes in whole, as its
//! page shows it to the owners: an invitation's entries name the address it was sent to, a former
//! member's too. A column whose name looks like a secret's (`secret_looking`) fails the export
//! rather than go in.
//!
//! Its owners download it for seven days after it is ready (`KEPT_DAYS`); then the cleanup of old
//! data (`services::retention`) deletes it. Once a new archive is ready the organization's older
//! ones go at once. An archive counts against no storage quota (`services::storage`), but one is
//! not started while the disk holds less than the room kept for the database.
//!
//! While an organization is to be deleted (`services::org_deletion`) no archive of it is started
//! (`org_deletion::FROZEN`), and its deletion is not asked for while one is being made; the ready
//! one can still be downloaded until the deletion starts. The deletion takes the archives' rows
//! with it and then their files; one whose making it stopped finds no row to finish, and what it
//! wrote goes (`finish`, `build`). In a suspended organization (`services::suspension`) its owners
//! ask for archives as before: they change nothing of its data.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use hub_core::{AuditKind, Id, OrgExport, OrgExportState};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::audit::Target;
use super::retention::{self, Removed};
use super::{backups, org_deletion, storage};
use crate::app::{Actor, App};
use crate::auth::AuthUser;
use crate::config::Config;
use crate::db::query_all;
use crate::error::{ApiError, ApiResult};

mod tables;

pub use tables::{core_tables, secret_looking, tables, Export, OrgTable, ORG_ISSUES, ORG_PROJECTS};
use tables::entry_name;

/// A ready archive can be downloaded for this many days; then it is deleted.
pub const KEPT_DAYS: i64 = 7;

/// An archive still being made after this many hours has been given up on: the thread that made
/// it could not even record that it failed. The cleanup marks it failed so that a new one may start.
pub const GIVEN_UP_HOURS: i64 = 24;

fn exports_dir(config: &Config) -> PathBuf {
    config.data_dir.join("exports")
}

const COLUMNS: &str = "id, org_id, state, requested_by, created_at, finished_at, expires_at, size_bytes, file";

struct Row {
    id: Id,
    org_id: Id,
    state: String,
    requested_by: Option<Id>,
    created_at: String,
    finished_at: Option<String>,
    expires_at: Option<String>,
    size_bytes: Option<i64>,
    file: String,
}

fn map_row(row: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: row.get(0)?,
        org_id: row.get(1)?,
        state: row.get(2)?,
        requested_by: row.get(3)?,
        created_at: row.get(4)?,
        finished_at: row.get(5)?,
        expires_at: row.get(6)?,
        size_bytes: row.get(7)?,
        file: row.get(8)?,
    })
}

fn iso(moment: DateTime<Utc>) -> String {
    moment.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl Row {
    fn state(&self) -> OrgExportState {
        OrgExportState::parse(&self.state).unwrap_or(OrgExportState::Failed)
    }

    fn downloadable(&self, now: DateTime<Utc>) -> bool {
        self.state() == OrgExportState::Ready && self.expires_at.as_deref().is_some_and(|expires| expires > iso(now).as_str())
    }

    fn view(&self, now: DateTime<Utc>) -> OrgExport {
        OrgExport {
            id: self.id,
            state: self.state(),
            requested_by: self.requested_by,
            created_at: self.created_at.clone(),
            finished_at: self.finished_at.clone(),
            expires_at: self.expires_at.clone(),
            size_bytes: self.size_bytes,
            download_url: self.downloadable(now).then(|| format!("/api/org/export/{}/download", self.id)),
            earlier: None,
        }
    }
}

fn load(connection: &Connection, id: Id) -> ApiResult<Option<Row>> {
    Ok(connection.query_row(&format!("SELECT {COLUMNS} FROM org_export WHERE id = ?1"), [id], map_row).optional()?)
}

/// The organization's newest archive, being made, ready or failed; for its owners. While it is
/// being made, or once it failed, it carries the earlier archive that can still be downloaded, if
/// any (`OrgExport::earlier`): only a newer one that is ready replaces it.
pub fn latest(connection: &Connection, org_id: Id, now: DateTime<Utc>) -> ApiResult<Option<OrgExport>> {
    let Some(row) = connection.query_row(&format!("SELECT {COLUMNS} FROM org_export WHERE org_id = ?1 ORDER BY id DESC LIMIT 1"), [org_id], map_row).optional()? else {
        return Ok(None);
    };
    let mut view = row.view(now);

    if row.state() != OrgExportState::Ready {
        let earlier = connection
            .query_row(
                &format!("SELECT {COLUMNS} FROM org_export WHERE org_id = ?1 AND id < ?2 AND state = 'ready' AND expires_at > ?3 ORDER BY id DESC LIMIT 1"),
                (org_id, row.id, iso(now)),
                map_row,
            )
            .optional()?;
        view.earlier = earlier.map(|earlier| Box::new(earlier.view(now)));
    }

    Ok(Some(view))
}

/// An archive of the organization is being made already.
pub fn already_running() -> ApiError {
    ApiError::conflict("An archive of this organization is being made already; wait until it is ready")
}

/// Refuses to ask for the deletion of organization `org_id` while an archive of it is being made
/// (TEAM-63): nothing changes a frozen organization, the making of its archive neither. Once the
/// archive is ready the deletion can be asked for, and the archive downloaded until it starts.
pub fn refuse_deletion_while_running(connection: &Connection, org_id: Id) -> ApiResult<()> {
    let running: bool = connection.query_row("SELECT EXISTS (SELECT 1 FROM org_export WHERE org_id = ?1 AND state = 'running')", [org_id], |row| row.get(0))?;

    if running {
        Err(ApiError::conflict("An archive of this organization is being made; wait until it is ready"))
    } else {
        Ok(())
    }
}

/// An owner asks for an archive of the organization they act in. Answers it as it starts; the
/// caller hands it to `spawn`. Refused while another is being made, and while the disk holds
/// less than the room kept for the database once the organization's attachments and the files
/// its modules keep (`Module::org_files`) are copied.
/// The organization's audit log says who asked (`org.exported`).
pub fn request(app: &App, user: &AuthUser) -> ApiResult<OrgExport> {
    user.require_owner()?;

    let file_bytes: u64 = app.read(|connection| {
        let attachment_bytes: i64 = connection.query_row("SELECT attachment_bytes FROM org_storage WHERE org_id = ?1", [user.org], |row| row.get(0)).optional()?.unwrap_or(0);
        let mut bytes = u64::try_from(attachment_bytes).unwrap_or(0);

        for module in &app.modules {
            for (_, disk) in module.org_files(app, connection, user.org)? {
                bytes = bytes.saturating_add(std::fs::metadata(disk).map_or(0, |metadata| metadata.len()));
            }
        }

        Ok(bytes)
    })?;
    storage::check_disk(&app.config, file_bytes)?;

    let mut token = [0u8; 16];
    getrandom::fill(&mut token).map_err(|error| ApiError::internal(format!("random: {error}")))?;
    let file = format!("{}/{}.zip", user.org, hex::encode(token));

    let id = app.write(user.actor(), |tx| {
        // A suspended organization's owners keep their right to its data (TEAM-178), so the route
        // lets a frozen one through and only a pending deletion refuses it.
        org_deletion::refuse_if_to_be_deleted(tx, user.org)?;
        let running: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM org_export WHERE org_id = ?1 AND state = 'running')", [user.org], |row| row.get(0))?;

        if running {
            return Err(already_running());
        }

        tx.execute(
            "INSERT INTO org_export (org_id, state, requested_by, created_at, file) VALUES (?1, 'running', ?2, ?3, ?4)",
            (user.org, user.id, &tx.now, &file),
        )?;
        let id = tx.last_insert_rowid();
        // The owners see in their audit log who took the organization's data, and when.
        tx.audit(user.org, AuditKind::OrgExported, Target::new("export", Some(id), ""), json!({}))?;
        tx.emit_to_owners(user.org, "org.export", json!({ "id": id, "state": "running" }))?;

        Ok(id)
    })?;
    backups::give_way(&app.config, file_bytes);

    // As `latest` shows it, with the earlier archive that can still be downloaded.
    app.read(|connection| latest(connection, user.org, Utc::now()))?.filter(|export| export.id == id).ok_or_else(|| ApiError::not_found("Export"))
}

/// The archives whose thread is still at work, by the data directory they are made under and their
/// id, and what tells a waiter one ended (`wait_until_made`).
static AT_WORK: (std::sync::Mutex<Vec<(PathBuf, Id)>>, std::sync::Condvar) = (std::sync::Mutex::new(Vec::new()), std::sync::Condvar::new());

/// Takes an archive off `AT_WORK` when its thread ends, however it ends.
struct AtWork((PathBuf, Id));

impl AtWork {
    fn start(app: &App, id: Id) -> Self {
        let key = (app.config.data_dir.clone(), id);
        AT_WORK.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(key.clone());

        Self(key)
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        let mut at_work = AT_WORK.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        at_work.retain(|key| *key != self.0);
        AT_WORK.1.notify_all();
    }
}

/// Waits until the thread making archive `id` has ended, everything it does done: the archive
/// marked ready (or failed) and the organization's older archives' files removed, which happens
/// after the transaction that marks it ready, so its state alone does not tell. For tests and
/// tools; returns at once for an archive no thread of this process makes.
pub fn wait_until_made(app: &App, id: Id) {
    let key = (app.config.data_dir.clone(), id);
    let mut at_work = AT_WORK.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

    while at_work.contains(&key) {
        at_work = AT_WORK.1.wait(at_work).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

/// Makes archive `id` on a thread of its own. Whatever stops it, an error or a panic, it is then
/// no longer being made: it failed, and a new one may be asked for.
pub fn spawn(app: &App, id: Id) {
    let worker = app.clone();
    let at_work = AtWork::start(app, id);
    let spawned = std::thread::Builder::new().name("org-export".to_string()).spawn(move || {
        let _at_work = at_work;
        let error = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build(&worker, id))) {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error.message,
            Err(_) => "the thread making it panicked".to_string(),
        };

        // Should even this fail, the cleanup gives it up later (`GIVEN_UP_HOURS`), and its
        // files go with it (`sweep`).
        if let Err(again) = fail(&worker, id, &error) {
            tracing::error!("export {id} failed ({error}) and could not be marked so: {}", again.message);
        }
    });

    if let Err(error) = spawned {
        tracing::error!("could not start making export {id}: {error}");
        let _ = fail(app, id, &format!("could not start: {error}"));
    }
}

/// Makes archive `id`, which is being made, and marks it ready; the organization's older archives
/// then go. On an error what it wrote goes, and the caller marks it failed (`spawn`).
fn build(app: &App, id: Id) -> ApiResult<()> {
    let row = app.read(|connection| load(connection, id))?.ok_or_else(|| ApiError::not_found("Export"))?;

    if row.state() != OrgExportState::Running {
        return Ok(());
    }

    let path = exports_dir(&app.config).join(&row.file);
    let part = path.with_extension("zip.part");

    let made = write_archive(app, &row, &part).and_then(|size| {
        std::fs::rename(&part, &path)?;
        finish(app, &row, size)
    });

    // `finish` records the archive in one transaction: when it fails nothing names the file.
    if made.is_err() {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&path);
        remove_folder_of_deleted(app, row.org_id);
    }

    made
}

fn finish(app: &App, row: &Row, size: u64) -> ApiResult<()> {
    // One moment for when it was ready and until when it is kept.
    let now = Utc::now();
    let expires = iso(now + chrono::Duration::days(KEPT_DAYS));
    let older = app.write_at(Actor::system("export"), iso(now), |tx| {
        let updated = tx.execute(
            "UPDATE org_export SET state = 'ready', finished_at = ?2, expires_at = ?3, size_bytes = ?4 WHERE id = ?1 AND state = 'running'
               AND org_id IN (SELECT id FROM organization WHERE deleting_since IS NULL)",
            (row.id, &tx.now, &expires, i64::try_from(size).unwrap_or(i64::MAX)),
        )?;

        // It was given up meanwhile (the server started again), or its organization is being
        // deleted (TEAM-63), which stops it: its file is nobody's.
        if updated == 0 {
            tx.execute(
                "UPDATE org_export SET state = 'failed', finished_at = ?2, error = 'its organization is being deleted' WHERE id = ?1 AND state = 'running'",
                (row.id, &tx.now),
            )?;
            return Ok(None);
        }

        let older: Vec<String> = query_all(tx, "SELECT file FROM org_export WHERE org_id = ?1 AND id < ?2 AND state != 'running'", (row.org_id, row.id), |found| {
            found.get(0)
        })?;
        tx.execute("DELETE FROM org_export WHERE org_id = ?1 AND id < ?2 AND state != 'running'", (row.org_id, row.id))?;
        tx.emit_to_owners(row.org_id, "org.export", json!({ "id": row.id, "state": "ready" }))?;

        Ok(Some(older))
    })?;

    let Some(older) = older else {
        remove(&app.config, &row.file);
        remove_folder_of_deleted(app, row.org_id);
        return Ok(());
    };

    for file in older {
        remove(&app.config, &file);
    }

    tracing::info!("export {} of organization {} is ready: {size} bytes", row.id, row.org_id);

    Ok(())
}

fn fail(app: &App, id: Id, error: &str) -> ApiResult<()> {
    tracing::warn!("export {id} failed: {error}");

    app.write(Actor::system("export"), |tx| {
        let org_id: Option<Id> = tx
            .query_row("UPDATE org_export SET state = 'failed', finished_at = ?2, error = ?3 WHERE id = ?1 AND state = 'running' RETURNING org_id", (id, &tx.now, error), |row| {
                row.get(0)
            })
            .optional()?;

        if let Some(org_id) = org_id {
            tx.emit_to_owners(org_id, "org.export", json!({ "id": id, "state": "failed" }))?;
        }

        Ok(())
    })
}

/// Archives that were being made when the server stopped will never be finished: they failed,
/// and what they had written goes. Called once as the server starts, before anybody asks for one.
pub fn recover(app: &App) -> ApiResult<()> {
    let stale: Vec<(Id, String)> = app.read(|connection| query_all(connection, "SELECT id, file FROM org_export WHERE state = 'running'", [], |row| Ok((row.get(0)?, row.get(1)?))))?;

    for (id, file) in stale {
        let _ = std::fs::remove_file(exports_dir(&app.config).join(&file).with_extension("zip.part"));
        fail(app, id, "the server stopped while it was being made")?;
    }

    Ok(())
}

/// Where an owner of the organization they act in downloads ready archive `id`, and the name to
/// save it under. Another organization's archive is not found; an expired one is gone (410).
pub fn download(app: &App, connection: &Connection, user: &AuthUser, id: Id, now: DateTime<Utc>) -> ApiResult<(PathBuf, String)> {
    user.require_owner()?;

    let row = load(connection, id)?.filter(|row| row.org_id == user.org && row.state() == OrgExportState::Ready).ok_or_else(|| ApiError::not_found("Export"))?;

    if !row.downloadable(now) {
        return Err(ApiError::new(axum::http::StatusCode::GONE, "export_expired", "This archive has expired; ask for a new one"));
    }

    let path = exports_dir(&app.config).join(&row.file);

    if !path.is_file() {
        return Err(ApiError::not_found("Export"));
    }

    let day = row.finished_at.as_deref().and_then(|at| at.get(..10)).unwrap_or("archive");

    Ok((path, format!("team-hub-organization-{}-{day}.zip", row.org_id)))
}

/// Removes the folder of archives of organization `org_id` when it is empty and the organization
/// is being deleted or gone (TEAM-63): an archive whose making the deletion stopped may have made
/// the folder again after the deletion removed it.
fn remove_folder_of_deleted(app: &App, org_id: Id) {
    let kept = app.read(|connection| {
        Ok(connection.query_row("SELECT EXISTS (SELECT 1 FROM organization WHERE id = ?1 AND deleting_since IS NULL)", [org_id], |row| row.get::<_, bool>(0))?)
    });

    if matches!(kept, Ok(false)) {
        // Only an empty folder goes; one with a file in it is the deletion's to remove.
        let _ = std::fs::remove_dir(exports_dir(&app.config).join(org_id.to_string()));
    }
}

/// Removes a file under the exports directory; one already gone is fine.
fn remove(config: &Config, file: &str) {
    let path = exports_dir(config).join(file);

    if let Err(error) = std::fs::remove_file(&path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!("could not remove {}: {error}", path.display());
        }
    }
}

/// For the cleanup of old data: the organization's archives past their seven days, and failed
/// ones as old, rows first and then their files; then whatever lies in its folder that no archive
/// names (what a crash left). One still being made after `GIVEN_UP_HOURS` is marked failed first.
pub fn clean_up(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
    let now_text = iso(now);
    let failed_before = retention::cutoff(now, KEPT_DAYS);
    let given_up_before = iso(now - chrono::Duration::hours(GIVEN_UP_HOURS));
    let gone: Vec<String> = app.db.write(|tx| {
        tx.execute(
            "UPDATE org_export SET state = 'failed', finished_at = ?2, error = 'it was still being made after a day' WHERE org_id = ?1 AND state = 'running' AND created_at < ?3",
            (org_id, &now_text, &given_up_before),
        )?;

        let files = query_all(
            tx,
            "DELETE FROM org_export WHERE org_id = ?1 AND ((state = 'ready' AND expires_at <= ?2) OR (state = 'failed' AND created_at < ?3)) RETURNING file",
            (org_id, &now_text, &failed_before),
            |row| row.get(0),
        )?;

        Ok(files)
    })?;

    let mut files = 0;

    for file in &gone {
        if exports_dir(&app.config).join(file).exists() {
            files += 1;
        }

        remove(&app.config, file);
    }

    files += sweep(app, org_id)?;

    Ok(vec![Removed { what: "exports", rows: gone.len() as u64, files }])
}

/// Removes the files in the organization's folder of archives that no archive names: one that is
/// being made keeps its unfinished file, a ready one its archive.
fn sweep(app: &App, org_id: Id) -> ApiResult<u64> {
    let directory = exports_dir(&app.config).join(org_id.to_string());
    let Ok(entries) = std::fs::read_dir(&directory) else { return Ok(0) };
    // Listed before the rows are read: a file that appears meanwhile is not in the list.
    let names: Vec<String> = entries.flatten().filter_map(|entry| entry.file_name().to_str().map(String::from)).collect();
    let kept: Vec<(String, String)> =
        app.read(|connection| query_all(connection, "SELECT file, state FROM org_export WHERE org_id = ?1", [org_id], |row| Ok((row.get(0)?, row.get(1)?))))?;
    let mut removed = 0;

    for name in names {
        let named = kept.iter().any(|(file, state)| {
            let file = Path::new(file).file_name().and_then(|name| name.to_str()).unwrap_or("");

            (state == "ready" && name == file) || (state == "running" && (name == format!("{file}.part") || name == file))
        });

        if !named {
            remove(&app.config, &format!("{org_id}/{name}"));
            removed += 1;
        }
    }

    Ok(removed)
}

fn zip_error(error: zip::result::ZipError) -> ApiError {
    ApiError::internal(format!("zip: {error}"))
}

fn json_value(value: ValueRef) -> Value {
    use base64::Engine;

    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => Value::from(number),
        ValueRef::Real(number) => serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number),
        ValueRef::Text(text) => Value::String(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
    }
}

/// Writes the rows `sql` selects of the organization as `data/<table>.json`. Answers how many.
fn write_table<W: Write + Seek>(zip: &mut ZipWriter<W>, connection: &Connection, table: &str, sql: &str, org_id: Id) -> ApiResult<u64> {
    let mut statement = connection.prepare(sql)?;
    let columns: Vec<String> = statement.column_names().into_iter().map(String::from).collect();

    if let Some(column) = columns.iter().find(|column| secret_looking(column)) {
        return Err(ApiError::internal(format!("the export of {table} would hold its column {column}, which looks like a secret")));
    }

    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).large_file(true);
    zip.start_file(format!("data/{table}.json"), options).map_err(zip_error)?;
    zip.write_all(b"[")?;

    let mut rows = if statement.parameter_count() == 0 { statement.query([])? } else { statement.query([org_id])? };
    let mut count = 0u64;

    while let Some(row) = rows.next()? {
        let mut object = Map::new();

        for (index, column) in columns.iter().enumerate() {
            object.insert(column.clone(), json_value(row.get_ref(index)?));
        }

        zip.write_all(if count == 0 { b"\n" } else { b",\n" })?;
        serde_json::to_writer(&mut *zip, &Value::Object(object))?;
        count += 1;
    }

    zip.write_all(b"\n]\n")?;

    Ok(count)
}

/// Writes the archive of `row`'s organization to `part`. Answers its size.
fn write_archive(app: &App, row: &Row, part: &Path) -> ApiResult<u64> {
    if let Some(directory) = part.parent() {
        std::fs::create_dir_all(directory)?;
    }

    let org_id = row.org_id;
    let mut zip = ZipWriter::new(BufWriter::new(File::create(part)?));
    let tables = tables(app);

    // Every table from one snapshot, so that what one names, another holds.
    let (counts, organization, attachments, module_files) = app.read(|connection| {
        let snapshot = connection.unchecked_transaction()?;
        let mut counts = Map::new();

        for table in &tables {
            if let Export::Rows(sql) = &table.export {
                counts.insert(table.table.to_string(), Value::from(write_table(&mut zip, &snapshot, table.table, sql, org_id)?));
            }
        }

        let organization: Option<String> = snapshot.query_row("SELECT name FROM organization WHERE id = ?1", [org_id], |row| row.get(0)).optional()?;
        let attachments: Vec<(Id, String, String)> = query_all(
            &snapshot,
            &format!("SELECT id, filename, path FROM attachment WHERE issue_id IN ({ORG_ISSUES}) ORDER BY id"),
            [org_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

        // The files the modules keep with their bytes (`Module::org_files`): test files (TEAM-89).
        let mut module_files: Vec<(String, std::path::PathBuf)> = Vec::new();

        for module in &app.modules {
            module_files.extend(module.org_files(app, &snapshot, org_id)?);
        }

        Ok((counts, organization, attachments, module_files))
    })?;

    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true);
    let mut missing = Vec::new();

    for (id, filename, path) in &attachments {
        let Ok(mut file) = File::open(app.config.attachments_dir().join(path)) else {
            missing.push(Value::from(format!("files/attachments/{id}/{}", entry_name(filename))));
            continue;
        };

        zip.start_file(format!("files/attachments/{id}/{}", entry_name(filename)), stored).map_err(zip_error)?;
        copy(&mut file, &mut zip)?;
    }

    let missing_attachments = missing.len();
    let mut module_count = 0;

    for (path, disk) in &module_files {
        let Ok(mut file) = File::open(disk) else {
            missing.push(Value::from(path.clone()));
            continue;
        };

        zip.start_file(path.as_str(), stored).map_err(zip_error)?;
        copy(&mut file, &mut zip)?;
        module_count += 1;
    }

    let left: Map<String, Value> = tables
        .iter()
        .filter_map(|table| match &table.export {
            Export::Left(why) => Some((table.table.to_string(), Value::from(*why))),
            Export::Rows(_) => None,
        })
        .collect();
    let manifest = json!({
        "format": 1,
        "organization": { "id": org_id, "name": organization },
        "requestedBy": row.requested_by,
        "createdAt": iso(Utc::now()),
        "tables": counts,
        "leftOut": left,
        "files": { "attachments": attachments.len() - missing_attachments, "moduleFiles": module_count, "missing": missing },
        "notIncluded": "The files of test runs (screenshots, recordings, traces): their rows are in data/e2e_artifact.json, their bytes are not.",
    });

    zip.start_file("manifest.json", SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)).map_err(zip_error)?;
    serde_json::to_writer_pretty(&mut zip, &manifest)?;

    let file = zip.finish().map_err(zip_error)?.into_inner().map_err(|error| ApiError::internal(format!("io: {}", error.error())))?;
    file.sync_all()?;

    Ok(file.metadata()?.len())
}

fn copy(from: &mut impl Read, to: &mut impl Write) -> ApiResult<()> {
    std::io::copy(from, to)?;

    Ok(())
}
