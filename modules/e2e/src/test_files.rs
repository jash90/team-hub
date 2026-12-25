//! Test files of a project (TEAM-89, `docs/e2e-jobs.md` → "Test files"): files a project keeps for
//! its scenarios, such as an invoice to upload. The built-in upload step of the library names one,
//! and the runner of a scenario's run downloads each file its upload steps use to `fixtures/<name>`
//! of the suite before the run, checking its size and SHA-256.
//!
//! A file is uploaded as the raw request body, its name percent-encoded in `x-filename` (as an
//! attachment is). Its bytes go to disk as they arrive, under the data directory in a folder per
//! project, under a name made here; they count toward the organization's storage quota (the
//! triggers on `e2e_test_file` keep `e2e_storage`), and never expire. Reading takes seeing the
//! project, uploading and deleting take editing it; a file of a project the person does not see is
//! not found. A file a scenario step uses, a scenario expects as its result, or a run that has not
//! ended (or whose result is not compared yet) needs, is not deleted.

use std::path::{Path as FilePath, PathBuf};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::header::{HeaderValue, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use http_body_util::BodyExt;
use hub_app::access::{project_access, project_access_by_id, ProjectAccess};
use hub_app::auth::{random_token, RunnerOrMember};
use hub_app::db::{query_all, query_one};
use hub_app::services::audit::Target;
use hub_app::services::backups;
use hub_app::services::org_deletion;
use hub_app::services::retention::Removed;
use hub_app::services::storage;
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::limits;
use crate::types::{E2eTestFile, E2eTestFiles};

type Reply<T> = ApiResult<Json<T>>;

/// The largest test file: an attachment's limit (`crates/hub-server/src/api/attachments.rs`).
pub const MAX_TEST_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// A little above the largest file, for the routes that take one.
const MAX_BODY_BYTES: usize = MAX_TEST_FILE_BYTES as usize + 1024 * 1024;
/// The longest name of a test file.
pub const MAX_NAME_CHARS: usize = 128;
/// The longest media type kept; a longer one is kept as `application/octet-stream`.
const MAX_MIME_CHARS: usize = 200;
const OCTET_STREAM: &str = "application/octet-stream";
/// A file on disk that no row names is an upload that never finished, once it is this old.
const ABANDONED_AFTER: Duration = Duration::from_secs(3600);

const NO_NAME: &str = "A test file needs a name: send it percent-encoded in the x-filename header";
const HIDDEN_NAME: &str = "The name of a test file cannot start with a dot: the runner refuses hidden files";
const PLAIN_NAME: &str = "The name of a test file is a plain file name: no /, \\, .. or control characters";
const TOO_LARGE: &str = "A test file can be at most 25 MB";
const IN_USE_BY_RUN: &str = "A scenario's run that has not ended yet needs this test file: wait until it ends, or cancel it, before deleting the file";
const BEING_COMPARED: &str = "A scenario run's result is still being compared with this test file: try again in a moment";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/test-files", get(list).post(upload).layer(DefaultBodyLimit::max(MAX_BODY_BYTES)))
        .route("/test-files/{id}", get(download).delete(remove))
        .route("/jobs/{id}/test-files/{file_id}", get(for_runner))
}

/// The folder of every project's test files, in the data directory.
pub const FOLDER: &str = "e2e-test-files";

/// The folder of project `project_id`'s test files, relative to the data directory.
pub fn project_folder(project_id: Id) -> PathBuf {
    FilePath::new(FOLDER).join(project_id.to_string())
}

fn files_dir(app: &App) -> PathBuf {
    app.config.data_dir.join(FOLDER)
}

/// Where the bytes of project `project_id`'s test files are; one is the name in `stored` inside it.
pub(crate) fn project_dir(app: &App, project_id: Id) -> PathBuf {
    app.config.data_dir.join(project_folder(project_id))
}

fn too_large() -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", TOO_LARGE)
}

/// The name a test file is kept under, as it was uploaded: trimmed, 1 to `MAX_NAME_CHARS`
/// characters, not hidden (e2e's upload tool refuses hidden paths), and a plain file name (it
/// becomes `fixtures/<name>` on the runner).
pub fn checked_name(raw: &str) -> ApiResult<String> {
    let name = raw.trim();

    if name.is_empty() {
        return Err(ApiError::bad_request(NO_NAME));
    }

    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ApiError::bad_request(format!("The name of a test file can be at most {MAX_NAME_CHARS} characters")));
    }

    if name.starts_with('.') {
        return Err(ApiError::bad_request(HIDDEN_NAME));
    }

    if name.contains(['/', '\\']) || name.contains("..") || name.chars().any(|character| character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')) {
        return Err(ApiError::bad_request(PLAIN_NAME));
    }

    Ok(name.to_string())
}

/// The media type as the browser sent it, when it is a plain one; else `application/octet-stream`.
fn checked_mime(raw: Option<&str>) -> String {
    match raw.map(str::trim) {
        Some(mime) if !mime.is_empty() && mime.len() <= MAX_MIME_CHARS && mime.chars().all(|character| character.is_ascii_graphic() || character == ' ') => mime.to_string(),
        _ => OCTET_STREAM.to_string(),
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        let escaped = (bytes[index] == b'%').then(|| text.get(index + 1..index + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok())).flatten();

        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

// ---------- the rows ----------

const FILE_COLUMNS: &str = "f.id, f.name, f.mime, f.size, f.sha256, u.name, f.created_at,
     (SELECT count(*) FROM e2e_library_scenario_step ss WHERE ss.test_file_id = f.id),
     (SELECT count(*) FROM e2e_library_scenario c WHERE c.expected_file_id = f.id)";

fn map_file(row: &rusqlite::Row) -> rusqlite::Result<E2eTestFile> {
    Ok(E2eTestFile {
        id: row.get(0)?,
        name: row.get(1)?,
        mime: row.get(2)?,
        size: row.get(3)?,
        sha256: row.get(4)?,
        uploaded_by: row.get(5)?,
        created_at: row.get(6)?,
        used_by: row.get(7)?,
        expected_by: row.get(8)?,
    })
}

fn file_by_id(connection: &Connection, id: Id) -> ApiResult<Option<E2eTestFile>> {
    query_one(connection, &format!("SELECT {FILE_COLUMNS} FROM e2e_test_file f LEFT JOIN user u ON u.id = f.uploaded_by WHERE f.id = ?1"), [id], map_file)
}

/// The test files of project `project_id`, by name.
pub fn files_of(connection: &Connection, project_id: Id) -> ApiResult<Vec<E2eTestFile>> {
    query_all(
        connection,
        &format!("SELECT {FILE_COLUMNS} FROM e2e_test_file f LEFT JOIN user u ON u.id = f.uploaded_by WHERE f.project_id = ?1 ORDER BY f.name COLLATE NOCASE, f.id"),
        [project_id],
        map_file,
    )
}

/// A test file for `user`, with its project and where its bytes are: one of a project they do not
/// see is not found, and to delete one (`edit`) they have to be able to edit its project.
fn file_for(connection: &Connection, user: &AuthUser, id: Id, edit: bool) -> ApiResult<(Id, String, String, ProjectAccess)> {
    let found: Option<(Id, String, String)> =
        query_one(connection, "SELECT project_id, name, stored FROM e2e_test_file WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let (project_id, name, stored) = found.ok_or_else(|| ApiError::not_found("Test file"))?;
    let access = project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Test file"))?;

    if edit {
        access.require_edit()?;
    }

    Ok((project_id, name, stored, access))
}

/// The project has a file of this name already, in any case of its letters.
fn clash(connection: &Connection, project_id: Id, name: &str) -> ApiResult<()> {
    let taken: Option<String> = query_one(connection, "SELECT name FROM e2e_test_file WHERE project_id = ?1 AND name = ?2 COLLATE NOCASE", (project_id, name), |row| row.get(0))?;

    match taken {
        Some(taken) => Err(ApiError::conflict(format!("The project has a test file named {taken} already: delete it first, or upload this one under another name"))),
        None => Ok(()),
    }
}

/// Open pages of the project's test files, and of its scenarios, hear that they changed.
fn announce(tx: &Tx, project_id: Id, file_id: Id) -> ApiResult<()> {
    tx.emit("e2e.test_file", Some(project_id), None, json!({ "fileId": file_id }))
}

/// A file uploaded or deleted, in the audit log of the project's organization: a change of the
/// project's test settings, by the file's name (`AuditKind` takes none of a module's own).
fn audit(tx: &Tx, access: &ProjectAccess, change: &str, name: &str) -> ApiResult<()> {
    tx.audit_project(access, AuditKind::SettingsChanged, Target::in_project(access, "settings", None, "e2e"), json!({ "changes": { "testFiles": { change: [name] } } }))
}

/// The test files `job_id` hands its runner (`e2e_job_test_file`), for the claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandedTestFile {
    pub id: Id,
    pub name: String,
    pub size: i64,
    pub sha256: String,
}

pub fn handed_to(connection: &Connection, job_id: Id) -> ApiResult<Vec<HandedTestFile>> {
    query_all(connection, "SELECT file_id, name, size, sha256 FROM e2e_job_test_file WHERE job_id = ?1 ORDER BY file_id", [job_id], |row| {
        Ok(HandedTestFile { id: row.get(0)?, name: row.get(1)?, size: row.get(2)?, sha256: row.get(3)? })
    })
}

// ---------- what the routes do ----------

/// The test files of project `key`.
pub fn list_files(app: &App, user: &AuthUser, key: &str) -> ApiResult<E2eTestFiles> {
    app.read(|connection| {
        let access = project_access(connection, user, key)?;

        Ok(E2eTestFiles { files: files_of(connection, access.id)?, max_bytes: MAX_TEST_FILE_BYTES as i64, can_edit: access.can_edit() })
    })
}

/// Records a received file as a test file of project `key`. The file is on disk by now: it is
/// refused, and the caller removes it, when its name is taken meanwhile, when it took the disk
/// below the room kept for the database, or when it would take the project past a quota of its own
/// or the organization past its quota (`limits::quota_caps`).
fn record(app: &App, user: &AuthUser, key: &str, name: &str, mime: &str, received: &Received) -> ApiResult<E2eTestFile> {
    storage::check_disk(&app.config, 0)?;

    app.write(user.actor(), |tx| {
        let access = project_access(tx, user, key)?;
        access.require_edit()?;
        clash(tx, access.id, name)?;

        let limits = limits::for_project(tx, access.id)?;
        let org_id = limits.org_id;
        limits::check(&limits::quota_caps(tx, app, &limits, 0)?, received.size)?;
        backups::give_way(&app.config, 0);

        tx.execute(
            "INSERT INTO e2e_test_file (project_id, org_id, name, mime, size, sha256, stored, uploaded_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![access.id, org_id, name, mime, received.size as i64, received.sha256, received.stored, tx.actor.user_id, &tx.now],
        )?;
        let id = tx.last_insert_rowid();

        audit(tx, &access, "added", name)?;
        announce(tx, access.id, id)?;

        file_by_id(tx, id)?.ok_or_else(|| ApiError::not_found("Test file"))
    })
}

/// What `receive` wrote: the name on disk, the size and the SHA-256 in hex.
struct Received {
    stored: String,
    size: u64,
    sha256: String,
}

/// Writes the request body to `file`, hashing it as it goes, and stops as soon as it is larger than
/// a test file may be, or passes one of the quotas in `caps` (`limits::quota_caps`).
async fn receive(body: Body, file: &FilePath, caps: &[limits::Cap]) -> ApiResult<(u64, String)> {
    let mut body = body;
    let mut out = tokio::fs::File::create(file).await?;
    let mut hash = Sha256::new();
    let mut size: u64 = 0;

    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| ApiError::bad_request(format!("The upload broke off: {error}")))?;
        let Ok(bytes) = frame.into_data() else { continue };
        size += bytes.len() as u64;

        if size > MAX_TEST_FILE_BYTES {
            return Err(too_large());
        }

        if let Some(refusal) = limits::refusal(caps, size) {
            return Err(refusal);
        }

        hash.update(&bytes);
        out.write_all(&bytes).await?;
    }

    out.flush().await?;

    Ok((size, hex::encode(hash.finalize())))
}

/// Takes a test file of project `key`: the raw request body, named by `x-filename` (percent-encoded),
/// of the type `content-type` says. Whether the caller may edit the project, whether the name is
/// free, and whether the disk, the project's quota (when it has one) and the organization's quota
/// have room for what the body says it holds, is settled before a byte is taken; the bytes go to disk
/// as they arrive.
async fn upload(State(app): State<App>, user: AuthUser, Path(key): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<(StatusCode, Json<E2eTestFile>)> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
    let name = checked_name(&percent_decode(&header("x-filename").unwrap_or_default()))?;
    let mime = checked_mime(header(CONTENT_TYPE.as_str()).as_deref());
    let declared = headers.get(CONTENT_LENGTH).and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());

    if declared.is_some_and(|size| size > MAX_TEST_FILE_BYTES) {
        return Err(too_large());
    }

    let (project_id, caps) = app
        .run({
            let (user, key, name) = (user.clone(), key.clone(), name.clone());

            move |app| {
                app.read(|connection| {
                    let access = project_access(connection, &user, &key)?;
                    access.require_edit()?;
                    clash(connection, access.id, &name)?;

                    storage::check_disk(&app.config, declared.unwrap_or(0))?;
                    let caps = limits::quota_caps(connection, app, &limits::for_project(connection, access.id)?, 0)?;
                    limits::check(&caps, declared.unwrap_or(0))?;
                    backups::give_way(&app.config, declared.unwrap_or(0));

                    Ok((access.id, caps))
                })
            }
        })
        .await?;

    let directory = project_dir(&app, project_id);
    tokio::fs::create_dir_all(&directory).await?;

    // The name on disk is made here; nothing of the client's name reaches the file system.
    let stored = random_token()?[..24].to_string();
    let file = directory.join(&stored);
    let recorded = match receive(body, &file, &caps).await {
        Ok((size, sha256)) => {
            let received = Received { stored, size, sha256 };

            app.run(move |app| record(app, &user, &key, &name, &mime, &received)).await
        }
        Err(error) => Err(error),
    };

    match recorded {
        Ok(saved) => Ok((StatusCode::CREATED, Json(saved))),
        Err(error) => {
            let _ = tokio::fs::remove_file(&file).await;

            Err(error)
        }
    }
}

/// Deletes a test file: refused while a scenario step uploads it, a scenario expects it as its
/// result, or a run that has not ended needs it, to upload it or to compare its download with it
/// (until its result is compared). The runs that have ended keep the name of the file their steps
/// uploaded (`e2e_library_run_step.test_file`) or they were compared with
/// (`e2e_scenario_run_check.expected_name`). The bytes go from disk once the row is gone.
pub fn delete_file(app: &App, user: &AuthUser, id: Id) -> ApiResult<()> {
    let (project_id, stored) = app.write(user.actor(), |tx| {
        let (project_id, name, stored, access) = file_for(tx, user, id, true)?;
        let used: i64 = tx.query_row("SELECT count(*) FROM e2e_library_scenario_step WHERE test_file_id = ?1", [id], |row| row.get(0))?;

        if used > 0 {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "test_file_in_use",
                format!("This test file is uploaded by steps of scenarios ({used}): take it out of each of them before deleting it"),
            ));
        }

        let expected: i64 = tx.query_row("SELECT count(*) FROM e2e_library_scenario WHERE expected_file_id = ?1", [id], |row| row.get(0))?;

        if expected > 0 {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "test_file_in_use",
                format!("This test file is the expected result of scenarios ({expected}): take it out of each of them before deleting it"),
            ));
        }

        // Runs not ended, and checks of runs that ended whose result is not compared yet.
        let (running, comparing): (i64, i64) = tx.query_row(
            "SELECT (SELECT count(*) FROM e2e_job_test_file f JOIN e2e_job j ON j.id = f.job_id WHERE f.file_id = ?1 AND j.state IN ('queued', 'claimed', 'running'))
                  + (SELECT count(*) FROM e2e_scenario_run_check k JOIN e2e_job j ON j.id = k.job_id WHERE k.expected_file_id = ?1 AND k.outcome IS NULL AND j.state IN ('queued', 'claimed', 'running')),
                    (SELECT count(*) FROM e2e_scenario_run_check k JOIN e2e_job j ON j.id = k.job_id WHERE k.expected_file_id = ?1 AND k.outcome IS NULL AND j.state NOT IN ('queued', 'claimed', 'running'))",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        if running > 0 {
            return Err(ApiError::new(StatusCode::CONFLICT, "test_file_in_use", IN_USE_BY_RUN));
        }

        if comparing > 0 {
            return Err(ApiError::new(StatusCode::CONFLICT, "test_file_in_use", BEING_COMPARED));
        }

        tx.execute("DELETE FROM e2e_test_file WHERE id = ?1", [id])?;
        audit(tx, &access, "removed", &name)?;
        announce(tx, project_id, id)?;

        Ok((project_id, stored))
    })?;

    remove_stored(app, project_id, &stored);

    Ok(())
}

/// The name a browser saves a file under: `filename` in plain characters, and `filename*` with the
/// whole name (RFC 6266), for names with letters beyond ASCII.
fn disposition(name: &str) -> String {
    let plain: String = name.chars().filter(|character| character.is_ascii_graphic() && !matches!(character, '"' | '\\' | ';' | '%') || *character == ' ').take(120).collect();
    let plain = if plain.trim_matches(|character| character == '.' || character == ' ').is_empty() { "file".to_string() } else { plain };
    let encoded: String = name
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect();

    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

/// The bytes of a test file, always as a download, so that nothing in them can run.
async fn serve(file: PathBuf, name: &str, request: Request) -> ApiResult<Response> {
    let mime: mime::Mime = OCTET_STREAM.parse().map_err(|_| ApiError::internal("the media type of a test file does not parse"))?;
    let answer = ServeFile::new_with_mime(&file, &mime).oneshot(request).await.map_err(|error| ApiError::internal(format!("test file: {error}")))?;

    if answer.status() == StatusCode::NOT_FOUND {
        return Err(ApiError::not_found("Test file"));
    }

    let mut answer = answer.map(Body::new).into_response();
    let headers = answer.headers_mut();

    headers.insert(CONTENT_TYPE, HeaderValue::from_static(OCTET_STREAM));
    headers.insert(CONTENT_DISPOSITION, HeaderValue::from_str(&disposition(name)).map_err(|_| ApiError::internal("the name of a test file is not a header value"))?);
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));

    Ok(answer)
}

// ---------- the routes ----------

async fn list(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<E2eTestFiles> {
    app.run(move |app| list_files(app, &user, &key)).await.map(Json)
}

/// A test file's bytes, for anyone who sees its project.
async fn download(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, request: Request) -> ApiResult<Response> {
    let (file, name) = app
        .run(move |app| {
            app.read(|connection| {
                let (project_id, name, stored, _) = file_for(connection, &user, id, false)?;

                Ok((project_dir(app, project_id).join(stored), name))
            })
        })
        .await?;

    serve(file, &name, request).await
}

async fn remove(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| delete_file(app, &user, id)).await?;

    Ok(Json(Value::Null))
}

/// A test file of a scenario's run, for the runner that holds it while it has not ended, and only
/// a file the job hands over (`e2e_job_test_file`): the bytes as they are on disk, which the runner
/// checks against the size and SHA-256 the claim gave.
async fn for_runner(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path((job_id, file_id)): Path<(Id, Id)>, request: Request) -> ApiResult<Response> {
    let (file, name) = app
        .run(move |app| {
            app.write(user.actor(), |tx| {
                let held = crate::jobs::for_its_runner(tx, &user, job_id)?;
                crate::jobs::still_open(&held)?;
                crate::jobs::heard(tx, job_id)?;

                let found: Option<(Id, String, String)> = query_one(
                    tx,
                    "SELECT t.project_id, h.name, t.stored FROM e2e_job_test_file h JOIN e2e_test_file t ON t.id = h.file_id WHERE h.job_id = ?1 AND h.file_id = ?2",
                    (job_id, file_id),
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                let (project_id, name, stored) = found.ok_or_else(|| ApiError::not_found("Test file"))?;

                Ok((project_dir(app, project_id).join(stored), name))
            })
        })
        .await?;

    serve(file, &name, request).await
}

// ---------- the files on disk ----------

/// A name made here (`random_token`): letters, digits, `-` and `_`.
fn is_plain(stored: &str) -> bool {
    !stored.is_empty() && stored.chars().all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
}

/// The folder of project `project_id`'s files, canonical, when it is right inside the folder of
/// test files and that folder is inside the data directory; `None` otherwise (a link elsewhere):
/// nothing in it is ever removed.
fn safe_project_dir(app: &App, project_id: Id) -> Option<PathBuf> {
    let data = app.config.data_dir.canonicalize().ok()?;
    let root = files_dir(app).canonicalize().ok()?;
    let folder = project_dir(app, project_id).canonicalize().ok()?;

    if !root.starts_with(&data) || root == data || folder != root.join(project_id.to_string()) {
        tracing::warn!("the test files of project {project_id} lead outside the data directory; they are left alone");
        return None;
    }

    Some(folder)
}

/// Removes `file` when it is a plain file (not a link, not a folder). Answers whether it went.
fn remove_plain_file(file: &FilePath) -> bool {
    match std::fs::symlink_metadata(file) {
        Ok(metadata) if metadata.file_type().is_file() => match std::fs::remove_file(file) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("could not remove a test file: {error}");
                false
            }
        },
        _ => false,
    }
}

/// Removes the stored file of a test file that is gone, only right inside its project's folder.
fn remove_stored(app: &App, project_id: Id, stored: &str) -> bool {
    if !is_plain(stored) {
        tracing::warn!("a test file of project {project_id} names a stored file that is not a plain name; it is left alone");
        return false;
    }

    safe_project_dir(app, project_id).is_some_and(|folder| remove_plain_file(&folder.join(stored)))
}

fn older_than(file: &FilePath, age: Duration) -> bool {
    let modified = std::fs::metadata(file).and_then(|metadata| metadata.modified()).ok();

    modified.and_then(|modified| SystemTime::now().duration_since(modified).ok()).is_some_and(|since| since > age)
}

/// Removes what is on disk and in no row: the folders of projects that are gone (a project deleted
/// with its test files takes no bytes with it by itself) and uploads that never finished.
pub fn sweep(app: &App) -> ApiResult<()> {
    let Ok(folders) = std::fs::read_dir(files_dir(app)) else { return Ok(()) };

    for folder in folders.flatten() {
        let Some(project_id) = folder.file_name().to_str().and_then(|name| name.parse::<Id>().ok()) else { continue };
        let project_exists = app.read(|connection| query_one(connection, "SELECT id FROM project WHERE id = ?1", [project_id], |row| row.get::<_, Id>(0)))?.is_some();
        // Only inside the data directory, and never through a link.
        let Some(safe) = safe_project_dir(app, project_id) else { continue };

        if !project_exists {
            if let Err(error) = std::fs::remove_dir_all(&safe) {
                tracing::warn!("could not remove the test files of deleted project {project_id}: {error}");
            }

            continue;
        }

        let known: Vec<String> = app.read(|connection| query_all(connection, "SELECT stored FROM e2e_test_file WHERE project_id = ?1", [project_id], |row| row.get(0)))?;

        for file in std::fs::read_dir(&safe)?.flatten() {
            let named = file.file_name().to_str().is_some_and(|name| known.iter().any(|stored| stored == name));

            if !named && older_than(&file.path(), ABANDONED_AFTER) {
                remove_plain_file(&file.path());
            }
        }
    }

    Ok(())
}

/// The test files of organization `org_id`, which is being deleted (`Module::org_deleting`): a few
/// rows at a time, each file noted to go from disk once its batch has committed. The scenario steps
/// that upload them are gone by then.
pub fn delete_of_org(app: &App, org_id: Id) -> ApiResult<Removed> {
    let rows = org_deletion::in_batches(app, |tx| {
        let files: Vec<(Id, Id, String)> = query_all(
            tx,
            "SELECT f.id, f.project_id, f.stored FROM e2e_test_file f JOIN project p ON p.id = f.project_id WHERE p.org_id = ?1 ORDER BY f.id LIMIT ?2",
            (org_id, org_deletion::SMALL_BATCH as i64),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

        for (id, project_id, stored) in &files {
            if is_plain(stored) {
                org_deletion::remove_file_later(tx, org_id, &project_folder(*project_id).join(stored))?;
            }

            tx.execute("DELETE FROM e2e_test_file WHERE id = ?1", [id])?;
        }

        Ok(files.len())
    })?;

    Ok(Removed::rows("test files", rows))
}

/// Where each test file of organization `org_id` goes in the archive of its data
/// (`files/e2e-test-files/<id>/<name>`, as `e2e_test_file.json` says), and where it is on disk.
pub fn archive_files(app: &App, connection: &Connection, org_id: Id) -> ApiResult<Vec<(String, PathBuf)>> {
    let rows: Vec<(Id, Id, String, String)> = query_all(
        connection,
        "SELECT f.id, f.project_id, f.name, f.stored FROM e2e_test_file f JOIN project p ON p.id = f.project_id WHERE p.org_id = ?1 ORDER BY f.id",
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;

    Ok(rows.into_iter().map(|(id, project_id, name, stored)| (format!("files/e2e-test-files/{id}/{name}"), project_dir(app, project_id).join(stored))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_plain_visible_file_name() {
        assert_eq!(checked_name("  faktura 2026.pdf ").unwrap(), "faktura 2026.pdf");
        assert_eq!(checked_name("zażółć.csv").unwrap(), "zażółć.csv");
        assert_eq!(checked_name(&"a".repeat(MAX_NAME_CHARS)).unwrap().chars().count(), MAX_NAME_CHARS);

        for (refused, why) in [
            ("", NO_NAME),
            ("   ", NO_NAME),
            (".env", HIDDEN_NAME),
            ("  .hidden", HIDDEN_NAME),
            ("a/b.pdf", PLAIN_NAME),
            ("a\\b.pdf", PLAIN_NAME),
            ("a..b", PLAIN_NAME),
            ("..", HIDDEN_NAME),
            ("line\nbreak.txt", PLAIN_NAME),
            ("tab\there.txt", PLAIN_NAME),
            ("sep\u{2028}x", PLAIN_NAME),
        ] {
            assert_eq!(checked_name(refused).unwrap_err().message, why, "{refused:?}");
        }

        assert!(checked_name(&"a".repeat(MAX_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn a_media_type_is_kept_when_it_is_plain_text() {
        assert_eq!(checked_mime(Some("application/pdf")), "application/pdf");
        assert_eq!(checked_mime(Some("text/csv; charset=utf-8")), "text/csv; charset=utf-8");
        assert_eq!(checked_mime(None), OCTET_STREAM);
        assert_eq!(checked_mime(Some("")), OCTET_STREAM);
        assert_eq!(checked_mime(Some("text/\u{7}x")), OCTET_STREAM);
        assert_eq!(checked_mime(Some(&"x".repeat(MAX_MIME_CHARS + 1))), OCTET_STREAM);
    }

    #[test]
    fn a_saved_file_keeps_its_whole_name() {
        assert_eq!(disposition("faktura.pdf"), "attachment; filename=\"faktura.pdf\"; filename*=UTF-8''faktura.pdf");
        assert_eq!(disposition("łódź \"x\".csv"), "attachment; filename=\"d x.csv\"; filename*=UTF-8''%C5%82%C3%B3d%C5%BA%20%22x%22.csv");
        assert!(disposition("żółć").starts_with("attachment; filename=\"file\"; "));
    }
}
