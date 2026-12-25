//! The files a run's report names: recordings, screenshots, trace pages, downloads. A runner
//! uploads each under the path the report gives it; the bytes go to disk under the data
//! directory, in a folder per run, under a name made here. A recording may move from there to a
//! storage node afterwards (`storage_nodes.rs`, `node_transfer.rs`), under the same folder and
//! name; everything else stays. They are served with `Range` support (a video is seeked, not
//! downloaded whole) and so that nothing in them can run.
//!
//! The ways rows go (the cleanup of old recordings, a replaced upload, a run, project or
//! organization deleted) remove local files only and need not know about nodes: a row of a
//! recording on a node, deleted, queues its file there for removal by a trigger, and its local
//! file, which is not there, is simply not found.

use std::path::{Path as FilePath, PathBuf};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{
    HeaderValue, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use hub_app::access::project_access_by_id;
use hub_app::auth::{random_token, RunnerOrMember};
use hub_app::db::{query_all, query_one};
use hub_app::services::{backups, retention, storage};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::jobs::{ended_job_taking, heard_for_run, note_late_recording, refuse_run_of_another};
use crate::limits;
use crate::model::IS_EXPLORATION;

/// What one artifact, and the artifacts of one run together, may take until the instance's operator
/// sets other defaults or limits for a project (`limits`).
pub const MAX_ARTIFACT_BYTES: u64 = 200 * 1024 * 1024;
pub const MAX_RUN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_PATH_CHARS: usize = 500;
/// A file on disk that no row names is an upload that never finished, once it is this old.
const ABANDONED_AFTER: Duration = Duration::from_secs(3600);

pub fn routes() -> Router<App> {
    Router::new().route("/runs/{id}/artifacts", put(upload)).route("/artifacts/{id}", get(serve))
}

/// What a file is, by its extension: that decides how it is shown and how it is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Screenshot,
    Text,
    Download,
}

impl Kind {
    fn of(path: &str) -> (Kind, &'static str) {
        let name = path.rsplit('/').next().unwrap_or(path);
        let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();

        match extension.as_str() {
            "webm" => (Kind::Video, "video/webm"),
            "mp4" => (Kind::Video, "video/mp4"),
            "png" => (Kind::Screenshot, "image/png"),
            "jpg" | "jpeg" => (Kind::Screenshot, "image/jpeg"),
            "md" | "txt" | "json" | "log" => (Kind::Text, "text/plain; charset=utf-8"),
            _ => (Kind::Download, "application/octet-stream"),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Screenshot => "screenshot",
            Kind::Text => "text",
            Kind::Download => "download",
        }
    }

    /// Recordings and screenshots are shown in the page; everything else is only ever saved.
    fn inline(self) -> bool {
        matches!(self, Kind::Video | Kind::Screenshot)
    }
}

/// The folder of the files of test runs, in the data directory.
pub const FOLDER: &str = "e2e-artifacts";

fn artifacts_dir(app: &App) -> PathBuf {
    app.config.data_dir.join(FOLDER)
}

/// Where the bytes of run `run_id`'s artifacts are; one is the name in `stored` inside it.
pub(crate) fn run_dir(app: &App, run_id: Id) -> PathBuf {
    app.config.data_dir.join(run_folder(run_id))
}

/// The folder of the files of run `run_id`, relative to the data directory.
pub fn run_folder(run_id: Id) -> PathBuf {
    FilePath::new(FOLDER).join(run_id.to_string())
}

/// The path as the report names it: relative, with `/` between its parts. It is a name to
/// match the report by and never a place on this machine's disk, but one that points out of
/// its folder is refused all the same, so that nothing downstream can be fooled by it.
fn checked_path(path: &str) -> ApiResult<String> {
    let refuse = || ApiError::bad_request("\"path\" is the artifact's path as the report names it: relative, with / between its parts, and no ..");
    let drive = path.as_bytes().get(1) == Some(&b':');

    if path.is_empty() || path.chars().count() > MAX_PATH_CHARS || path.starts_with('/') || drive || path.contains('\\') {
        return Err(refuse());
    }

    if path.chars().any(char::is_control) || path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(refuse());
    }

    Ok(path.to_string())
}

/// The run's project, for a caller who may post to it. A run they cannot see does not exist.
fn writable_run(connection: &Connection, user: &AuthUser, run_id: Id) -> ApiResult<Id> {
    let project_id: Id = query_one(connection, "SELECT project_id FROM e2e_run WHERE id = ?1", [run_id], |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Run"))?;
    project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Run"))?.require_edit()?;
    refuse_run_of_another(connection, user, run_id)?;

    Ok(project_id)
}

#[derive(Deserialize)]
struct Named {
    path: Option<String>,
}

#[derive(Serialize)]
struct Uploaded {
    id: Id,
}

/// Writes the request body to `file`, stopping as soon as it passes one of the `caps` it was given
/// room for (`limits::artifact_caps`), with the refusal that names it.
async fn receive(body: Body, file: &FilePath, caps: &[limits::Cap]) -> ApiResult<u64> {
    let mut body = body;
    let mut out = tokio::fs::File::create(file).await?;
    let mut size: u64 = 0;

    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| ApiError::bad_request(format!("The upload broke off: {error}")))?;
        let Ok(bytes) = frame.into_data() else { continue };
        size += bytes.len() as u64;

        if let Some(refusal) = limits::refusal(caps, size) {
            return Err(refusal);
        }

        out.write_all(&bytes).await?;
    }

    out.flush().await?;

    Ok(size)
}

/// Records a received file as the run's artifact at `path`, in place of an earlier upload
/// of the same path. Returns the new artifact's id and the file the earlier one leaves behind.
/// The file is on disk by now: it is refused, and the caller removes it, when it took the disk
/// below the room kept for the database or would pass one of the limits on it (`limits`), with what
/// the earlier upload of the path took given back.
fn record(app: &App, user: &AuthUser, run_id: Id, path: &str, stored: &str, size: u64) -> ApiResult<(Id, Option<PathBuf>)> {
    storage::check_disk(&app.config, 0)?;

    app.write(user.actor(), |tx| {
        let project_id = writable_run(tx, user, run_id)?;
        let before: Option<(Id, String)> =
            query_one(tx, "SELECT id, stored FROM e2e_artifact WHERE run_id = ?1 AND path = ?2", (run_id, path), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;

        if let Some((id, _)) = &before {
            tx.execute("DELETE FROM e2e_artifact WHERE id = ?1", [id])?;
        }

        let kind = Kind::of(path).0;
        let ended_job = ended_job_taking(tx, user, run_id, kind == Kind::Video)?;
        let limits = limits::for_project(tx, project_id)?;
        limits::check(&limits::artifact_caps(tx, app, &limits, run_id, 0)?, size)?;
        backups::give_way(&app.config, 0);

        tx.execute(
            "INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (run_id, path, kind.as_str(), size as i64, stored, &tx.now),
        )?;
        let id = tx.last_insert_rowid();

        heard_for_run(tx, run_id)?;

        if let Some(job_id) = ended_job {
            note_late_recording(tx, job_id, user, path, size)?;
        }
        tx.emit("e2e.artifact", Some(project_id), None, json!({ "runId": run_id, "artifactId": id, "path": path }))?;

        Ok((id, before.map(|(_, stored)| run_dir(app, run_id).join(stored))))
    })
}

/// Takes one file of a run: the raw request body, named by `?path=` as the report names it.
/// The body is written to disk as it arrives, so a recording never sits in memory.
async fn upload(
    State(app): State<App>,
    RunnerOrMember(user): RunnerOrMember,
    Path(run_id): Path<Id>,
    Query(named): Query<Named>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Uploaded>> {
    let path = checked_path(named.path.as_deref().unwrap_or(""))?;
    let declared = headers.get(CONTENT_LENGTH).and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());

    // Whether the caller may post to the run, and whether the disk and every limit on the file have
    // room for what the body says it holds, is settled before a byte is taken; the runner behind the
    // run is heard from now, since a large file takes a while to arrive. An earlier upload of the
    // same path gives its bytes back once this one replaces it.
    let caps = app
        .run({
            let user = user.clone();
            let path = path.clone();

            move |app| {
                app.write(user.actor(), |tx| {
                    let project_id = writable_run(tx, &user, run_id)?;
                    // Once the run's job has ended only its runner may still send a recording to it.
                    ended_job_taking(tx, &user, run_id, Kind::of(&path).0 == Kind::Video)?;
                    heard_for_run(tx, run_id)?;

                    let replaced: i64 =
                        tx.query_row("SELECT coalesce(sum(size), 0) FROM e2e_artifact WHERE run_id = ?1 AND path = ?2", (run_id, &path), |row| row.get(0))?;
                    let replaced = u64::try_from(replaced).unwrap_or(0);

                    storage::check_disk(&app.config, declared.unwrap_or(0))?;
                    let caps = limits::artifact_caps(tx, app, &limits::for_project(tx, project_id)?, run_id, replaced)?;
                    limits::check(&caps, declared.unwrap_or(0))?;
                    backups::give_way(&app.config, declared.unwrap_or(0));

                    Ok(caps)
                })
            }
        })
        .await?;

    let directory = run_dir(&app, run_id);
    tokio::fs::create_dir_all(&directory).await?;

    // The name on disk is made here; nothing of the client's path reaches the file system.
    let stored = random_token()?[..24].to_string();
    let file = directory.join(&stored);
    let received = receive(body, &file, &caps).await;
    let recorded = match received {
        Ok(size) => app.run(move |app| record(app, &user, run_id, &path, &stored, size)).await,
        Err(error) => Err(error),
    };

    match recorded {
        Ok((id, replaced)) => {
            if let Some(replaced) = replaced {
                let _ = tokio::fs::remove_file(replaced).await;
            }

            Ok(Json(Uploaded { id }))
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&file).await;

            Err(error)
        }
    }
}

struct Stored {
    path: String,
    run_id: Id,
    stored: String,
    /// The storage node the bytes are on; none: under the data directory.
    node_id: Option<Id>,
}

impl Stored {
    fn file(&self, app: &App) -> PathBuf {
        run_dir(app, self.run_id).join(&self.stored)
    }
}

/// An artifact and where its bytes are, for a caller who may see the run's project.
fn readable(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<Stored> {
    let found: Option<(Id, Id, String, String, Option<Id>)> = query_one(
        connection,
        "SELECT a.run_id, r.project_id, a.path, a.stored, a.node_id FROM e2e_artifact a JOIN e2e_run r ON r.id = a.run_id WHERE a.id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    )?;
    let (run_id, project_id, path, stored, node_id) = found.ok_or_else(|| ApiError::not_found("Artifact"))?;
    project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Artifact"))?;

    Ok(Stored { path, run_id, stored, node_id })
}

/// The name a browser saves the file under: the last part of its path, in plain characters.
fn download_name(path: &str) -> String {
    let name: String = path
        .rsplit('/')
        .next()
        .unwrap_or("")
        .chars()
        .filter(|character| character.is_ascii_graphic() && !matches!(character, '"' | '\\' | ';' | '%'))
        .take(120)
        .collect();

    if name.trim_matches('.').is_empty() {
        "file".to_string()
    } else {
        name
    }
}

/// Serves an artifact, whole or the byte range asked for, from the data directory or from the
/// storage node it is on (`node_transfer::serve`). Recordings and screenshots are shown in place,
/// under a media type decided here from the extension; everything else is a download. Nothing may
/// run script, whatever it holds.
async fn serve(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, request: Request) -> ApiResult<Response> {
    let stored = app.run({
        let user = user.clone();
        move |app| app.read(|connection| readable(connection, &user, id))
    })
    .await?;
    let (kind, media_type) = Kind::of(&stored.path);
    let range = request.headers().get(RANGE).cloned();

    let answer = match stored.node_id {
        Some(node_id) => crate::node_transfer::serve(&app, node_id, stored.run_id, &stored.stored, range.as_ref()).await?,
        None => {
            let mime: mime::Mime = media_type.parse().map_err(|_| ApiError::internal("the media type of an artifact does not parse"))?;
            // `ServeFile` answers `Range`, `If-Range` and `If-Modified-Since` and streams from disk.
            let answer = ServeFile::new_with_mime(stored.file(&app), &mime)
                .oneshot(request)
                .await
                .map_err(|error| ApiError::internal(format!("artifact: {error}")))?;

            if answer.status() == StatusCode::NOT_FOUND {
                // The mover may have taken it to its node since the row was read.
                let moved = app.run(move |app| app.read(|connection| readable(connection, &user, id))).await?;

                match moved.node_id {
                    Some(node_id) => crate::node_transfer::serve(&app, node_id, moved.run_id, &moved.stored, range.as_ref()).await?,
                    None => return Err(ApiError::not_found("Artifact")),
                }
            } else {
                answer.map(Body::new).into_response()
            }
        }
    };

    with_artifact_headers(answer, kind, media_type, &stored.path)
}

/// The headers every artifact is answered with, wherever its bytes are.
fn with_artifact_headers(mut answer: Response, kind: Kind, media_type: &'static str, path: &str) -> ApiResult<Response> {
    let disposition = format!("{}; filename=\"{}\"", if kind.inline() { "inline" } else { "attachment" }, download_name(path));
    let headers = answer.headers_mut();

    headers.insert(CONTENT_TYPE, HeaderValue::from_static(media_type));
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).map_err(|_| ApiError::internal("the name of an artifact is not a header value"))?,
    );
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    // The bytes behind an id never change (a new upload of the path is a new artifact), but
    // who may read them can: a browser keeps them for itself, and not for long.
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));

    Ok(answer)
}

/// Removes the files of a run that is gone. The rows went with the run.
pub fn remove_run_files(app: &App, run_id: Id) {
    let directory = run_dir(app, run_id);

    if directory.exists() {
        if let Err(error) = std::fs::remove_dir_all(&directory) {
            tracing::warn!("could not remove the artifacts of run {run_id}: {error}");
        }
    }
}

/// Removes the recordings the runs of organization `org_id` uploaded more than `RECORDING_DAYS`
/// before `now` (TEAM-63); screenshots, text and downloads stay, and so do the recordings of
/// explorations (`model::IS_EXPLORATION`, TEAM-161), which go only with their run. Their rows go in small batches,
/// each path noted as removed (`e2e_artifact_removed`) in the same transaction, and after each
/// batch has committed the bytes, only ever right inside a run's folder under the data directory.
/// Answers the rows and the files removed. A file left behind (the process stopped between the
/// two) is one no row names, which `sweep` removes.
pub fn expire(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<(u64, u64)> {
    let before = retention::cutoff(now, retention::RECORDING_DAYS);
    let marked = now_text(now);
    let (mut rows, mut files) = (0, 0);

    loop {
        let gone: Vec<(Id, Id, String, String)> = app.db.write(|tx| {
            let gone: Vec<(Id, Id, String, String)> = query_all(
                tx,
                &format!(
                    "SELECT a.id, a.run_id, a.path, a.stored FROM e2e_artifact a JOIN e2e_run r ON r.id = a.run_id JOIN project p ON p.id = r.project_id
                     WHERE p.org_id = ?1 AND a.kind = ?2 AND a.created_at < ?3 AND NOT {IS_EXPLORATION} ORDER BY a.id LIMIT ?4"
                ),
                (org_id, Kind::Video.as_str(), &before, retention::BATCH as i64),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;

            for (id, run_id, path, _) in &gone {
                tx.execute("DELETE FROM e2e_artifact WHERE id = ?1", [id])?;
                tx.execute(
                    "INSERT INTO e2e_artifact_removed (run_id, path, removed_at) VALUES (?1, ?2, ?3) ON CONFLICT (run_id, path) DO NOTHING",
                    (run_id, path, &marked),
                )?;
            }

            Ok(gone)
        })?;

        for (_, run_id, _, stored) in &gone {
            if remove_stored(app, *run_id, stored) {
                files += 1;
            }
        }

        rows += gone.len() as u64;

        if gone.len() < retention::BATCH {
            return Ok((rows, files));
        }

        std::thread::yield_now();
    }
}

fn now_text(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The folder of run `run_id`, canonical, when it is right inside the folder of artifacts and
/// that folder is inside the data directory. A run folder that is a link elsewhere, or a folder
/// of artifacts outside the data directory, answers `None`: nothing in it is ever removed.
fn safe_run_dir(app: &App, run_id: Id) -> Option<PathBuf> {
    let data = app.config.data_dir.canonicalize().ok()?;
    let root = artifacts_dir(app).canonicalize().ok()?;
    let folder = run_dir(app, run_id).canonicalize().ok()?;

    if !root.starts_with(&data) || root == data || folder != root.join(run_id.to_string()) {
        tracing::warn!("the files of run {run_id} lead outside the data directory; they are left alone");
        return None;
    }

    Some(folder)
}

/// Removes `file` when it is a plain file (not a link, not a folder). Answers whether it went.
fn remove_plain_file(run_id: Id, file: &FilePath) -> bool {
    match std::fs::symlink_metadata(file) {
        Ok(metadata) if metadata.file_type().is_file() => match std::fs::remove_file(file) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("could not remove a file of run {run_id}: {error}");
                false
            }
        },
        _ => false,
    }
}

/// Removes the file `stored` of run `run_id`, only when it is a plain file right inside the run's
/// folder, under the data directory (see `safe_run_dir`). A name that is not a plain name or a
/// link is left alone. Answers whether a file went.
pub(crate) fn remove_stored(app: &App, run_id: Id, stored: &str) -> bool {
    let plain = !stored.is_empty() && stored.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');

    if !plain {
        tracing::warn!("run {run_id} names a stored file that is not a plain name; it is left alone");
        return false;
    }

    safe_run_dir(app, run_id).is_some_and(|folder| remove_plain_file(run_id, &folder.join(stored)))
}

fn older_than(file: &FilePath, age: Duration) -> bool {
    let modified = std::fs::metadata(file).and_then(|metadata| metadata.modified()).ok();

    modified.and_then(|modified| SystemTime::now().duration_since(modified).ok()).is_some_and(|since| since > age)
}

/// Removes what is on disk and in no row: the folders of runs that are gone (a project
/// deleted with its runs takes no files with it by itself) and uploads that never finished.
pub fn sweep(app: &App) -> ApiResult<()> {
    let Ok(folders) = std::fs::read_dir(artifacts_dir(app)) else { return Ok(()) };

    for folder in folders.flatten() {
        let Some(run_id) = folder.file_name().to_str().and_then(|name| name.parse::<Id>().ok()) else { continue };
        // A file whose row says it is on a storage node is a copy the mover left (it stopped between
        // marking the row and removing the file): it goes like any other unnamed file.
        let known: Vec<String> = app.read(|connection| {
            query_all(connection, "SELECT stored FROM e2e_artifact WHERE run_id = ?1 AND node_id IS NULL", [run_id], |row| row.get(0))
        })?;
        let run_exists =
            app.read(|connection| query_one(connection, "SELECT id FROM e2e_run WHERE id = ?1", [run_id], |row| row.get::<_, Id>(0)))?.is_some();

        if !run_exists {
            remove_run_files(app, run_id);
            continue;
        }

        // Only inside the data directory, and never through a link.
        let Some(folder) = safe_run_dir(app, run_id) else { continue };

        for file in std::fs::read_dir(&folder)?.flatten() {
            let named = file.file_name().to_str().is_some_and(|name| known.iter().any(|stored| stored == name));

            if !named && older_than(&file.path(), ABANDONED_AFTER) {
                remove_plain_file(run_id, &file.path());
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_relative_and_stays_inside() {
        assert_eq!(
            checked_path("board-opens-1ee7d924694b8941/attempt-1/video/video.webm").unwrap(),
            "board-opens-1ee7d924694b8941/attempt-1/video/video.webm"
        );

        for refused in ["", "/etc/passwd", "../secret.key", "a/../../b", "a/./b", "a//b", "a\\b", "C:/x", "a/b/", "a\nb"] {
            assert_eq!(checked_path(refused).unwrap_err().status, StatusCode::BAD_REQUEST, "{refused:?}");
        }
    }

    #[test]
    fn the_extension_decides_the_kind_and_the_media_type() {
        assert_eq!(Kind::of("a/video.WEBM"), (Kind::Video, "video/webm"));
        assert_eq!(Kind::of("a/clip.mp4").0, Kind::Video);
        assert_eq!(Kind::of("a/failure.png"), (Kind::Screenshot, "image/png"));
        assert_eq!(Kind::of("a/trace.md").0, Kind::Text);
        // What could run in a browser is only ever a download.
        assert_eq!(Kind::of("a/page.html"), (Kind::Download, "application/octet-stream"));
        assert_eq!(Kind::of("a/logo.svg").0, Kind::Download);
        assert_eq!(Kind::of("noextension").0, Kind::Download);
    }

    #[test]
    fn a_saved_file_gets_a_plain_name() {
        assert_eq!(download_name("a/b/video.webm"), "video.webm");
        assert_eq!(download_name("a/zrzut \"ekranu\"; x.png"), "zrzutekranux.png");
        assert_eq!(download_name("a/…"), "file");
    }
}
