//! What one project's files may take (docs/architecture.md → "Storage and quotas"): the limits the
//! instance's operator sets beside each organization's quota (`hub_app::services::storage`).
//!
//! - A project's files are its test runs' artifacts and its test files; `e2e_project_storage` keeps
//!   their running total with triggers, as `e2e_storage` keeps the organization's.
//! - A project may have a quota of its own (`e2e_project_limit.quota_bytes`). Without one it is
//!   limited only by its organization's quota; with one, an upload must fit both.
//! - One artifact, and the artifacts of one run together, may take at most the instance's defaults
//!   (200 MB and 2 GB unless the operator sets others, in `setting`), or what the operator sets for
//!   the project. Test files keep their own limit of 25 MB each (`test_files`).
//! - An upload is checked in one order, and the refusal (413) names the first limit it would pass:
//!   the free disk kept for the database first (507, `storage::check_disk`, whatever the limits say),
//!   then the limit per file, the limit per run, the project's quota and the organization's quota.
//! - Lowering a limit deletes nothing, as lowering a quota does: it only refuses uploads.
//!
//! Only the operator reads and sets the limits of every organization's projects, and sees no more of
//! a project than its key, name, what it takes and its limits. Each change of a project's limits is
//! in its organization's audit log; a change of the instance's defaults is in every organization's,
//! as a module switched for the instance is. The owners of an organization see its projects' usage
//! and limits, read-only.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use hub_app::app::{get_setting, set_setting};
use hub_app::db::{query_all, query_one};
use hub_app::services::audit::{self, Target};
use hub_app::services::storage;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::artifacts::{MAX_ARTIFACT_BYTES, MAX_RUN_BYTES};
use crate::types::{E2eArtifactLimits, E2eProjectStorage, E2eProjectsStorage, E2eStorageDefaults};

/// The instance's default for one artifact, and for the artifacts of one run, as the operator set them.
const MAX_FILE_SETTING: &str = "e2e:max_file_bytes";
const MAX_RUN_SETTING: &str = "e2e:max_run_bytes";
/// The largest limit the operator may set (1 PiB): anything more is a typo.
const LARGEST_LIMIT: i64 = 1 << 50;

type Reply<T> = ApiResult<Json<T>>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/limits", get(get_defaults).put(put_defaults))
        .route("/admin/orgs/{id}/projects", get(org_projects))
        .route("/admin/orgs/{id}/projects/{key}/limits", put(put_project_limits))
        .route("/org/storage", get(own_projects))
}

// ---------- what the limits are ----------

/// The instance's defaults: what one artifact and one run may take where a project has no limit of its own.
pub fn defaults(connection: &Connection) -> ApiResult<E2eStorageDefaults> {
    let read = |key: &str, built_in: u64| -> ApiResult<i64> { Ok(get_setting::<i64>(connection, key)?.unwrap_or(built_in as i64)) };

    Ok(E2eStorageDefaults { max_file_bytes: read(MAX_FILE_SETTING, MAX_ARTIFACT_BYTES)?, max_run_bytes: read(MAX_RUN_SETTING, MAX_RUN_BYTES)? })
}

/// What limits the files of one project, with the instance's defaults filled in.
#[derive(Debug, Clone)]
pub struct Limits {
    pub project_id: Id,
    pub org_id: Id,
    pub key: String,
    pub max_file_bytes: u64,
    pub max_run_bytes: u64,
    /// None: the project has no quota of its own, only its organization's.
    pub quota_bytes: Option<u64>,
}

impl Limits {
    /// What a runner is handed with a job of the project, so that it leaves out what would be refused.
    pub fn for_runner(&self) -> E2eArtifactLimits {
        E2eArtifactLimits { max_file_bytes: self.max_file_bytes as i64, max_run_bytes: self.max_run_bytes as i64 }
    }
}

/// The limits of project `project_id`.
pub fn for_project(connection: &Connection, project_id: Id) -> ApiResult<Limits> {
    let defaults = defaults(connection)?;
    let found: Option<(Id, String, Option<i64>, Option<i64>, Option<i64>)> = query_one(
        connection,
        "SELECT p.org_id, p.key, l.quota_bytes, l.max_file_bytes, l.max_run_bytes FROM project p LEFT JOIN e2e_project_limit l ON l.project_id = p.id WHERE p.id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    )?;
    let (org_id, key, quota, max_file, max_run) = found.ok_or_else(|| ApiError::not_found("Project"))?;
    let bytes = |value: i64| u64::try_from(value).unwrap_or(0);

    Ok(Limits {
        project_id,
        org_id,
        key,
        max_file_bytes: bytes(max_file.unwrap_or(defaults.max_file_bytes)),
        max_run_bytes: bytes(max_run.unwrap_or(defaults.max_run_bytes)),
        quota_bytes: quota.map(bytes),
    })
}

/// What the files of project `project_id` take: its artifacts and its test files.
pub fn project_used(connection: &Connection, project_id: Id) -> ApiResult<i64> {
    Ok(query_one(connection, "SELECT used_bytes FROM e2e_project_storage WHERE project_id = ?1", [project_id], |row| row.get(0))?.unwrap_or(0))
}

// ---------- refusals ----------

fn too_large(message: String) -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
}

/// One artifact is larger than the limit per file.
pub fn file_too_large(limit: u64) -> ApiError {
    too_large(format!("An artifact can be at most {}: the limit per file", storage::size_text(limit as i64)))
}

/// The artifacts of one run would take more than the limit per run.
pub fn run_too_large(limit: u64) -> ApiError {
    too_large(format!("The artifacts of one run can take at most {} together: the limit per run", storage::size_text(limit as i64)))
}

/// The project's files take all its own quota allows.
pub fn project_full(key: &str, quota: u64, used: i64) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "project_quota",
        format!(
            "Project {key} has used up its storage limit of {} ({} used). Delete files it no longer needs, or ask the instance's operator for more room",
            storage::size_text(quota as i64),
            storage::size_text(used)
        ),
    )
}

/// How much more one upload may bring before it passes one limit, and the refusal that names it.
#[derive(Debug, Clone)]
pub struct Cap {
    pub room: u64,
    pub refusal: ApiError,
}

/// The refusal of the first of `caps` that `size` bytes would pass, if any.
pub fn refusal(caps: &[Cap], size: u64) -> Option<ApiError> {
    caps.iter().find(|cap| size > cap.room).map(|cap| cap.refusal.clone())
}

/// Refuses `size` bytes when they pass one of `caps`, naming the first.
pub fn check(caps: &[Cap], size: u64) -> ApiResult<()> {
    refusal(caps, size).map_or(Ok(()), Err)
}

/// What is left of `limit` once `used` is taken, with `given_back` returned; none past the limit.
fn room(limit: u64, used: i64, given_back: u64) -> u64 {
    let left = i128::from(limit) - i128::from(used) + i128::from(given_back);

    u64::try_from(left.max(0)).unwrap_or(u64::MAX)
}

/// The quotas a file of `limits`' project counts against: the project's own, when it has one, and
/// its organization's. `given_back` is what the file replaces, an earlier upload of the same name,
/// which goes once this one is in.
pub fn quota_caps(connection: &Connection, app: &App, limits: &Limits, given_back: u64) -> ApiResult<Vec<Cap>> {
    let mut caps = Vec::new();

    if let Some(quota) = limits.quota_bytes {
        let used = project_used(connection, limits.project_id)?;
        caps.push(Cap { room: room(quota, used, given_back), refusal: project_full(&limits.key, quota, used) });
    }

    let org = storage::organization(connection, app, limits.org_id)?;
    caps.push(Cap { room: room(u64::try_from(org.quota_bytes).unwrap_or(0), org.used_bytes, given_back), refusal: storage::quota_full_of(&org) });

    Ok(caps)
}

/// Every limit an artifact of run `run_id` must stay within, in the order a refusal names them: the
/// limit per file, the limit per run, then the quotas (`quota_caps`). `given_back` is what an earlier
/// upload of the same path takes, which this one replaces.
pub fn artifact_caps(connection: &Connection, app: &App, limits: &Limits, run_id: Id, given_back: u64) -> ApiResult<Vec<Cap>> {
    let held: i64 = connection.query_row("SELECT coalesce(sum(size), 0) FROM e2e_artifact WHERE run_id = ?1", [run_id], |row| row.get(0))?;
    let mut caps = vec![
        Cap { room: limits.max_file_bytes, refusal: file_too_large(limits.max_file_bytes) },
        Cap { room: room(limits.max_run_bytes, held, given_back), refusal: run_too_large(limits.max_run_bytes) },
    ];
    caps.extend(quota_caps(connection, app, limits, given_back)?);

    Ok(caps)
}

// ---------- what the operator and the owners see ----------

/// Every project of organization `org_id` by key, with no more than its key, name, what its files
/// take and its limits; and the instance's defaults.
pub fn projects_of(connection: &Connection, org_id: Id) -> ApiResult<E2eProjectsStorage> {
    let projects = query_all(
        connection,
        "SELECT p.key, p.name, coalesce(s.used_bytes, 0), l.quota_bytes, l.max_file_bytes, l.max_run_bytes
         FROM project p LEFT JOIN e2e_project_storage s ON s.project_id = p.id LEFT JOIN e2e_project_limit l ON l.project_id = p.id
         WHERE p.org_id = ?1 ORDER BY p.key COLLATE NOCASE, p.id",
        [org_id],
        project_row,
    )?;

    Ok(E2eProjectsStorage { defaults: defaults(connection)?, projects })
}

fn project_row(row: &rusqlite::Row) -> rusqlite::Result<E2eProjectStorage> {
    Ok(E2eProjectStorage {
        key: row.get(0)?,
        name: row.get(1)?,
        used_bytes: row.get(2)?,
        quota_bytes: row.get(3)?,
        max_file_bytes: row.get(4)?,
        max_run_bytes: row.get(5)?,
    })
}

fn checked_limit(value: Option<i64>, what: &str) -> ApiResult<Option<i64>> {
    match value {
        Some(bytes) if !(0..=LARGEST_LIMIT).contains(&bytes) => Err(ApiError::bad_request(format!("{what} is a number of bytes from 0 to 1 PB"))),
        _ => Ok(value),
    }
}

/// A project's limits as the operator sets them, all three at once; `None` for none of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectLimits {
    #[serde(default)]
    pub quota_bytes: Option<i64>,
    #[serde(default)]
    pub max_file_bytes: Option<i64>,
    #[serde(default)]
    pub max_run_bytes: Option<i64>,
}

/// Sets the limits of project `key` of organization `org_id`. The operator's alone (the caller
/// checks), and written to the organization's audit log when it changed what is stored, each limit
/// that changed in bytes with `null` for none of its own. A limit below what the project already
/// uses deletes nothing; it only refuses uploads until enough is gone.
pub fn set_project_limits(connection: &Connection, actor: &Actor, org_id: Id, key: &str, limits: &ProjectLimits) -> ApiResult<E2eProjectStorage> {
    checked_limit(limits.quota_bytes, "A project's quota")?;
    checked_limit(limits.max_file_bytes, "The limit per file")?;
    checked_limit(limits.max_run_bytes, "The limit per run")?;

    let project_id: Id = query_one(connection, "SELECT id FROM project WHERE org_id = ?1 AND key = ?2", (org_id, key), |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Project"))?;
    let before: ProjectLimits = query_one(
        connection,
        "SELECT quota_bytes, max_file_bytes, max_run_bytes FROM e2e_project_limit WHERE project_id = ?1",
        [project_id],
        |row| Ok(ProjectLimits { quota_bytes: row.get(0)?, max_file_bytes: row.get(1)?, max_run_bytes: row.get(2)? }),
    )?
    .unwrap_or_default();

    if *limits == ProjectLimits::default() {
        connection.execute("DELETE FROM e2e_project_limit WHERE project_id = ?1", [project_id])?;
    } else {
        connection.execute(
            "INSERT INTO e2e_project_limit (project_id, quota_bytes, max_file_bytes, max_run_bytes) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (project_id) DO UPDATE SET quota_bytes = excluded.quota_bytes, max_file_bytes = excluded.max_file_bytes, max_run_bytes = excluded.max_run_bytes",
            (project_id, limits.quota_bytes, limits.max_file_bytes, limits.max_run_bytes),
        )?;
    }

    let mut changed = Map::new();

    for (name, was, now) in [
        ("quota", before.quota_bytes, limits.quota_bytes),
        ("maxFile", before.max_file_bytes, limits.max_file_bytes),
        ("maxRun", before.max_run_bytes, limits.max_run_bytes),
    ] {
        if was != now {
            changed.insert(name.to_string(), audit::change(was, now));
        }
    }

    if !changed.is_empty() {
        let shown = audit::as_operator(connection, actor, org_id)?;
        audit::record(connection, &shown, org_id, AuditKind::ProjectStorageLimitsChanged, Target::project(project_id, key), Value::Object(changed))?;
    }

    query_one(
        connection,
        "SELECT p.key, p.name, coalesce(s.used_bytes, 0), l.quota_bytes, l.max_file_bytes, l.max_run_bytes
         FROM project p LEFT JOIN e2e_project_storage s ON s.project_id = p.id LEFT JOIN e2e_project_limit l ON l.project_id = p.id WHERE p.id = ?1",
        [project_id],
        project_row,
    )?
    .ok_or_else(|| ApiError::not_found("Project"))
}

/// Sets the instance's defaults per file and per run. The operator's alone (the caller checks).
/// A change is in every organization's audit log, as a module switched for the instance is.
pub fn set_defaults(connection: &Connection, actor: &Actor, wanted: &E2eStorageDefaults) -> ApiResult<E2eStorageDefaults> {
    checked_limit(Some(wanted.max_file_bytes), "The limit per file")?;
    checked_limit(Some(wanted.max_run_bytes), "The limit per run")?;

    let before = defaults(connection)?;
    set_setting(connection, MAX_FILE_SETTING, &wanted.max_file_bytes)?;
    set_setting(connection, MAX_RUN_SETTING, &wanted.max_run_bytes)?;

    let mut changed = Map::new();

    if before.max_file_bytes != wanted.max_file_bytes {
        changed.insert("maxFile".to_string(), audit::change(before.max_file_bytes, wanted.max_file_bytes));
    }

    if before.max_run_bytes != wanted.max_run_bytes {
        changed.insert("maxRun".to_string(), audit::change(before.max_run_bytes, wanted.max_run_bytes));
    }

    if !changed.is_empty() {
        for org_id in query_all(connection, "SELECT id FROM organization ORDER BY id", [], |row| row.get::<_, Id>(0))? {
            let shown = audit::as_operator(connection, actor, org_id)?;
            audit::record(connection, &shown, org_id, AuditKind::StorageDefaultsChanged, Target::new("instance", None, ""), Value::Object(changed.clone()))?;
        }
    }

    defaults(connection)
}

// ---------- routes ----------

async fn get_defaults(State(app): State<App>, user: AuthUser) -> Reply<E2eStorageDefaults> {
    user.require_operator()?;
    app.run(move |app| app.read(defaults)).await.map(Json)
}

/// Raises or lowers what one artifact and one run may take wherever a project sets nothing of its own.
async fn put_defaults(State(app): State<App>, user: AuthUser, Json(wanted): Json<E2eStorageDefaults>) -> Reply<E2eStorageDefaults> {
    user.require_operator()?;
    app.run(move |app| {
        let defaults = app.db.write(|tx| set_defaults(tx, &user.actor(), &wanted))?;
        tracing::info!("test run files may now take {} bytes each and {} bytes per run", defaults.max_file_bytes, defaults.max_run_bytes);

        Ok(defaults)
    })
    .await
    .map(Json)
}

/// The projects of an organization with what their files take and their limits. Seeing them gives
/// the operator no way into the projects of an organization they are no member of.
async fn org_projects(State(app): State<App>, user: AuthUser, Path(org_id): Path<Id>) -> Reply<E2eProjectsStorage> {
    user.require_operator()?;
    app.run(move |app| {
        app.read(|connection| {
            storage::organization(connection, app, org_id)?;
            projects_of(connection, org_id)
        })
    })
    .await
    .map(Json)
}

async fn put_project_limits(
    State(app): State<App>,
    user: AuthUser,
    Path((org_id, key)): Path<(Id, String)>,
    Json(limits): Json<ProjectLimits>,
) -> Reply<E2eProjectStorage> {
    user.require_operator()?;
    app.run(move |app| {
        let project = app.db.write(|tx| set_project_limits(tx, &user.actor(), org_id, &key, &limits))?;
        tracing::info!("the storage limits of project {key} of organization {org_id} are now {limits:?}");

        Ok(project)
    })
    .await
    .map(Json)
}

/// The projects of the caller's organization with what their files take and their limits, for its owners.
async fn own_projects(State(app): State<App>, user: AuthUser) -> Reply<E2eProjectsStorage> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| projects_of(connection, user.org))).await.map(Json)
}

/// Counts the total of every project again from the rows of `e2e_artifact` and `e2e_test_file`, and
/// writes it over the running total. Answers the organizations of the projects whose total was wrong.
pub fn recount_projects(connection: &Connection) -> ApiResult<Vec<Id>> {
    let total = "((SELECT coalesce(sum(size), 0) FROM e2e_artifact a WHERE a.project_id = p.id) + (SELECT coalesce(sum(size), 0) FROM e2e_test_file f WHERE f.project_id = p.id))";
    let wrong = query_all(
        connection,
        &format!("SELECT DISTINCT p.org_id FROM project p LEFT JOIN e2e_project_storage s ON s.project_id = p.id WHERE coalesce(s.used_bytes, 0) != {total} ORDER BY p.org_id"),
        [],
        |row| row.get(0),
    )?;

    connection.execute(
        &format!("INSERT INTO e2e_project_storage (project_id, used_bytes) SELECT p.id, {total} FROM project p WHERE true ON CONFLICT (project_id) DO UPDATE SET used_bytes = excluded.used_bytes"),
        [],
    )?;

    Ok(wrong)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_limit_passed_is_the_one_named() {
        let caps = vec![
            Cap { room: 100, refusal: file_too_large(100) },
            Cap { room: 50, refusal: run_too_large(500) },
            Cap { room: 10, refusal: project_full("WEB", 1000, 990) },
        ];

        assert!(refusal(&caps, 10).is_none());
        assert_eq!(refusal(&caps, 11).unwrap().code, "project_quota");
        assert!(refusal(&caps, 51).unwrap().message.contains("the limit per run"));
        assert!(refusal(&caps, 101).unwrap().message.contains("the limit per file"));
    }

    #[test]
    fn the_defaults_read_as_they_always_did() {
        assert_eq!(file_too_large(MAX_ARTIFACT_BYTES).message, "An artifact can be at most 200 MB: the limit per file");
        assert_eq!(run_too_large(MAX_RUN_BYTES).message, "The artifacts of one run can take at most 2 GB together: the limit per run");
    }

    #[test]
    fn what_a_replaced_file_gives_back_is_room_again() {
        assert_eq!(room(100, 90, 0), 10);
        assert_eq!(room(100, 120, 0), 0);
        assert_eq!(room(100, 120, 30), 10);
        assert_eq!(room(100, 90, 30), 40);
    }
}
