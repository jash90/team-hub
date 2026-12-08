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
//! - `manifest.json`: what the archive holds, the tables left out and why, and the files that
//!   were missing on disk.
//!
//! Never in it: the rows of another organization, sign-in sessions, API tokens, the digests of
//! links and tokens, password hashes, sealed secrets (`org_secret`, `secret`), and the files of
//! test runs (screenshots, recordings, traces: their rows are in it, their bytes are not). A
//! column whose name looks like a secret's (`secret_looking`) fails the export rather than go in.
//!
//! Its owners download it for seven days after it is ready (`KEPT_DAYS`); then the cleanup of old
//! data (`services::retention`) deletes it. Once a new archive is ready the organization's older
//! ones go at once. An archive counts against no storage quota (`services::storage`), but one is
//! not started while the disk holds less than the room kept for the database.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use hub_core::{Id, OrgExport, OrgExportState};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::retention::{self, Removed};
use super::storage;
use crate::app::{Actor, App};
use crate::auth::AuthUser;
use crate::config::Config;
use crate::db::query_all;
use crate::error::{ApiError, ApiResult};

/// A ready archive can be downloaded for this many days; then it is deleted.
pub const KEPT_DAYS: i64 = 7;

/// The ids of the organization `?1`'s projects, for a query of an `OrgTable`.
pub const ORG_PROJECTS: &str = "SELECT id FROM project WHERE org_id = ?1";
/// The ids of the organization `?1`'s issues.
pub const ORG_ISSUES: &str = "SELECT id FROM issue WHERE project_id IN (SELECT id FROM project WHERE org_id = ?1)";

/// What goes into the archive of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Export {
    /// The rows of the organization, as this query selects them: `?1` is the organization's id,
    /// and only its rows may come out. Select the columns by name when the table has any that is
    /// a secret, or names one (`secret_looking`).
    Rows(String),
    /// Nothing, for the reason given: the table holds nothing of an organization's, or only what
    /// may never leave the server (credentials, digests of links, sealed secrets).
    Left(&'static str),
}

/// One table of the database and what of it goes into an organization's archive. Every table
/// must have exactly one, the core's or a module's, so that a new table is not forgotten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgTable {
    pub table: &'static str,
    pub export: Export,
}

impl OrgTable {
    /// The rows `sql` selects of the organization `?1`.
    pub fn rows(table: &'static str, sql: impl Into<String>) -> Self {
        Self { table, export: Export::Rows(sql.into()) }
    }

    /// Nothing of the table, because of `why`.
    pub fn left(table: &'static str, why: &'static str) -> Self {
        Self { table, export: Export::Left(why) }
    }

    /// Every row whose `org_id` is the organization's.
    pub fn of_org(table: &'static str) -> Self {
        Self::rows(table, format!("SELECT * FROM {table} WHERE org_id = ?1"))
    }

    /// Every row whose `project_id` is one of the organization's projects.
    pub fn of_projects(table: &'static str) -> Self {
        Self::rows(table, format!("SELECT * FROM {table} WHERE project_id IN ({ORG_PROJECTS})"))
    }

    /// Every row whose `issue_id` is one of the organization's issues.
    pub fn of_issues(table: &'static str) -> Self {
        Self::rows(table, format!("SELECT * FROM {table} WHERE issue_id IN ({ORG_ISSUES})"))
    }
}

/// Whether a column's name says it holds a secret, or the digest of one: such a column never goes
/// into an archive. `secret`, `token`, `password`, `nonce`, `sealed` or `csrf` as a word of the
/// name (`token_hash`, `api_key` does not count, `input_tokens` neither), a name ending in `_hash`,
/// and the code that lets people ask to join (`join_code`).
pub fn secret_looking(column: &str) -> bool {
    let column = column.to_ascii_lowercase();

    column.ends_with("_hash")
        || column == "join_code"
        || column.split('_').any(|word| matches!(word, "secret" | "token" | "password" | "nonce" | "sealed" | "csrf"))
}

/// The core's tables and what of each goes into an organization's archive.
pub fn core_tables() -> Vec<OrgTable> {
    let issues_as_text = format!("SELECT CAST(id AS TEXT) FROM ({ORG_ISSUES})");

    vec![
        OrgTable::rows("organization", "SELECT id, name, created_at, founded_by FROM organization WHERE id = ?1"),
        // Its members and former members, whom its issues, comments and changes name; never a
        // password hash, nor what belongs to the account alone.
        OrgTable::rows(
            "user",
            "SELECT id, email, name, color, language, created_at FROM user
             WHERE id IN (SELECT user_id FROM org_member WHERE org_id = ?1 UNION SELECT user_id FROM org_former_member WHERE org_id = ?1)",
        ),
        OrgTable::of_org("org_member"),
        OrgTable::of_org("org_former_member"),
        OrgTable::of_org("org_join_request"),
        OrgTable::of_org("org_setting"),
        OrgTable::of_org("org_storage"),
        OrgTable::rows(
            "invitation",
            "SELECT org_id, user_id, email, name, role, invited_by, sent_at, expires_at, mailed FROM invitation WHERE org_id = ?1",
        ),
        OrgTable::of_org("atlassian_connection"),
        OrgTable::of_org("project"),
        OrgTable::of_projects("project_member"),
        OrgTable::of_projects("project_module_off"),
        OrgTable::of_projects("project_example"),
        OrgTable::of_projects("issue_type"),
        OrgTable::of_projects("status"),
        OrgTable::of_projects("transition"),
        OrgTable::of_projects("component"),
        OrgTable::of_projects("version"),
        OrgTable::of_projects("sprint"),
        OrgTable::of_projects("scheduled_task"),
        OrgTable::of_projects("schedule_slot_run"),
        OrgTable::of_projects("issue"),
        OrgTable::of_issues("issue_label"),
        OrgTable::of_issues("issue_component"),
        OrgTable::rows("issue_link", format!("SELECT * FROM issue_link WHERE source_id IN ({ORG_ISSUES}) AND target_id IN ({ORG_ISSUES})")),
        OrgTable::of_issues("comment"),
        // Where each file is in the archive, in place of where the server keeps it.
        OrgTable::rows(
            "attachment",
            format!(
                "SELECT id, issue_id, filename, mime, size, uploader_id, created_at, org_id, 'files/attachments/' || id || '/' || filename AS archive_path
                 FROM attachment WHERE issue_id IN ({ORG_ISSUES})"
            ),
        ),
        OrgTable::of_issues("watcher"),
        OrgTable::of_issues("change"),
        OrgTable::of_issues("worklog"),
        OrgTable::of_org("filter"),
        OrgTable::of_org("notification"),
        OrgTable::of_org("event"),
        // Links have no organization of their own: those to or from one of its issues.
        OrgTable::rows(
            "link",
            format!("SELECT * FROM link WHERE (from_kind = 'issue' AND from_id IN ({issues_as_text})) OR (to_kind = 'issue' AND to_id IN ({issues_as_text}))"),
        ),
        OrgTable::left("mail_outbox", "mail waiting to be sent, or sent: the news itself is in the issues and notifications"),
        OrgTable::left("mail_preference", "how each person wants their mail: their account's, not the organization's"),
        OrgTable::left("mail_suppression", "addresses mail does not go to, for the whole instance"),
        OrgTable::left("mail_digest", "when each person last got their daily summary"),
        OrgTable::left("session", "sign-in sessions are credentials"),
        OrgTable::left("api_token", "API tokens are credentials"),
        OrgTable::left("desktop_pairing", "desktop apps asking to sign in: credentials, and gone within minutes"),
        OrgTable::left("password_link", "links that set a new password: credentials of an account"),
        OrgTable::left("address_link", "links that confirm an address: credentials of an account"),
        OrgTable::left("atlassian_oauth_state", "trips to Atlassian under way: credentials"),
        OrgTable::left("org_secret", "the organization's tokens, sealed with the instance's key"),
        OrgTable::left("secret", "the instance's sealed tokens and people's own keys"),
        OrgTable::left("setting", "the instance's settings"),
        OrgTable::left("org_export", "the archives themselves"),
        OrgTable::left("migration", "which migrations the database has had"),
        OrgTable::left("issue_fts", "the search index, made from the issues and comments"),
    ]
}

/// Every table of the database, the core's and every module's, and what of it goes into an
/// archive.
pub fn tables(app: &App) -> Vec<OrgTable> {
    let mut tables = core_tables();

    for module in &app.modules {
        tables.extend(module.org_tables());
    }

    tables
}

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
        }
    }
}

fn load(connection: &Connection, id: Id) -> ApiResult<Option<Row>> {
    Ok(connection.query_row(&format!("SELECT {COLUMNS} FROM org_export WHERE id = ?1"), [id], map_row).optional()?)
}

/// The organization's newest archive, being made, ready or failed; for its owners.
pub fn latest(connection: &Connection, org_id: Id, now: DateTime<Utc>) -> ApiResult<Option<OrgExport>> {
    let row = connection.query_row(&format!("SELECT {COLUMNS} FROM org_export WHERE org_id = ?1 ORDER BY id DESC LIMIT 1"), [org_id], map_row).optional()?;

    Ok(row.map(|row| row.view(now)))
}

/// An archive of the organization is being made already.
pub fn already_running() -> ApiError {
    ApiError::conflict("An archive of this organization is being made already; wait until it is ready")
}

/// An owner asks for an archive of the organization they act in. Answers it as it starts; the
/// caller hands it to `spawn`. Refused while another is being made, and while the disk holds
/// less than the room kept for the database once the organization's attachments are copied.
pub fn request(app: &App, user: &AuthUser) -> ApiResult<OrgExport> {
    user.require_owner()?;

    let attachment_bytes: i64 = app.read(|connection| {
        Ok(connection.query_row("SELECT attachment_bytes FROM org_storage WHERE org_id = ?1", [user.org], |row| row.get(0)).optional()?.unwrap_or(0))
    })?;
    storage::check_disk(&app.config, u64::try_from(attachment_bytes).unwrap_or(0))?;

    let mut token = [0u8; 16];
    getrandom::fill(&mut token).map_err(|error| ApiError::internal(format!("random: {error}")))?;
    let file = format!("{}/{}.zip", user.org, hex::encode(token));

    let id = app.write(user.actor(), |tx| {
        let running: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM org_export WHERE org_id = ?1 AND state = 'running')", [user.org], |row| row.get(0))?;

        if running {
            return Err(already_running());
        }

        tx.execute(
            "INSERT INTO org_export (org_id, state, requested_by, created_at, file) VALUES (?1, 'running', ?2, ?3, ?4)",
            (user.org, user.id, &tx.now, &file),
        )?;
        let id = tx.last_insert_rowid();
        tx.emit_to_owners(user.org, "org.export", json!({ "id": id, "state": "running" }))?;

        Ok(id)
    })?;

    app.read(|connection| load(connection, id))?.map(|row| row.view(Utc::now())).ok_or_else(|| ApiError::not_found("Export"))
}

/// Makes archive `id` on a thread of its own.
pub fn spawn(app: &App, id: Id) {
    let worker = app.clone();
    let spawned = std::thread::Builder::new().name("org-export".to_string()).spawn(move || {
        if let Err(error) = build(&worker, id) {
            tracing::warn!("export {id}: {}", error.message);
        }
    });

    if let Err(error) = spawned {
        tracing::error!("could not start making export {id}: {error}");
        let _ = fail(app, id, &format!("could not start: {error}"));
    }
}

/// Makes archive `id`, which is being made, and says whether it is ready or failed. Once it is
/// ready the organization's older archives go.
pub fn build(app: &App, id: Id) -> ApiResult<()> {
    let row = app.read(|connection| load(connection, id))?.ok_or_else(|| ApiError::not_found("Export"))?;

    if row.state() != OrgExportState::Running {
        return Ok(());
    }

    let path = exports_dir(&app.config).join(&row.file);
    let part = path.with_extension("zip.part");

    match write_archive(app, &row, &part).and_then(|size| {
        std::fs::rename(&part, &path)?;
        Ok(size)
    }) {
        Ok(size) => finish(app, &row, size),
        Err(error) => {
            let _ = std::fs::remove_file(&part);
            fail(app, id, &error.message)?;
            Err(error)
        }
    }
}

fn finish(app: &App, row: &Row, size: u64) -> ApiResult<()> {
    let now = Utc::now();
    let expires = iso(now + chrono::Duration::days(KEPT_DAYS));
    let older = app.write(Actor::system("export"), |tx| {
        let updated = tx.execute(
            "UPDATE org_export SET state = 'ready', finished_at = ?2, expires_at = ?3, size_bytes = ?4 WHERE id = ?1 AND state = 'running'",
            (row.id, &tx.now, &expires, i64::try_from(size).unwrap_or(i64::MAX)),
        )?;

        // It was given up meanwhile (the server started again): its file is nobody's.
        if updated == 0 {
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
/// names (what a crash left).
pub fn clean_up(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
    let now_text = iso(now);
    let failed_before = retention::cutoff(now, KEPT_DAYS);
    let gone: Vec<String> = app.db.write(|tx| {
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

/// A file's name as a part of a path in the archive: no folders, no control characters.
fn entry_name(name: &str) -> String {
    let name: String = name.chars().filter(|character| !character.is_control() && !matches!(character, '/' | '\\')).collect();

    if name.trim_matches('.').trim().is_empty() {
        "file".to_string()
    } else {
        name
    }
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
    let (counts, organization, attachments) = app.read(|connection| {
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

        Ok((counts, organization, attachments))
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
        "files": { "attachments": attachments.len() - missing.len(), "missing": missing },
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
