//! The routes under `/api/m/jira`. Everything here uses the organization's Jira token or
//! writes whole projects, so it is for administrators.
//!
//! | Route | |
//! |---|---|
//! | `GET/PUT /settings` | address, e-mail, token (only its hint is ever returned), whether Jira Cloud goes through the organization's Atlassian connection, and where its webhooks stand |
//! | `POST /test` | tries the stored connection and says which Jira answered |
//! | `GET /projects` | Jira's projects with their issue counts |
//! | `GET /projects/{key}/preview` | what the project consists of, and the proposed mapping |
//! | `POST /import` | starts an import job; `mode` `copy` lets go of the tie to Jira when it is done and every issue came through whole, `sync` switches sending changes on |
//! | `POST /projects/{key}/release` | lets go of the tie of the project here with this key: nothing is read from Jira or sent there again |
//! | `GET /jobs`, `GET /jobs/{id}`, `POST /jobs/{id}/cancel` | progress and reports |
//! | `POST /csv` | uploads a CSV export (the file is the body, its name in `x-filename`) |
//! | `POST /csv/{id}/preview` | the same preview for a file, with the chosen columns |
//! | `POST /csv/{id}/import` | starts an import job from the file |

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hub_app::app::set_org_setting;
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::secrets::{clear_org_secret, org_secret_hint, set_org_secret};
use hub_app::services::audit;
use hub_app::services::backups;
use hub_app::services::limits;
use hub_app::services::orgs::project_org;
use hub_app::services::storage;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;
use rusqlite::Connection;

use crate::client::{self, clean_base_url, load_settings, origin, Client, Reach, BASE_URL_SETTING, EMAIL_SETTING, TOKEN_SECRET};
use crate::csv::{self, Parsed};
use crate::import::{self, Options, Request, Source};
use crate::jobs;
use crate::link;
use crate::mapping::{self, Structure};
use crate::push;
use crate::types::{
    JiraClash, JiraConflict, JiraCsvPreview, JiraCsvProject, JiraCsvRequest, JiraDecision, JiraFreshness, JiraImportMode, JiraImportRequest, JiraJob,
    JiraLocalProject, JiraMapping, JiraPreview, JiraProblem, JiraRemoteProject, JiraSettings, JiraSettingsUpdate, JiraTestResult, JiraWriteBack,
    JiraWriteBackUpdate,
};
use crate::write_back;

type Reply<T> = ApiResult<Json<T>>;

const MAX_CSV_BYTES: usize = 64 * 1024 * 1024;
/// Beyond this many projects the list comes without issue counts: one request each adds up.
const MAX_COUNTED_PROJECTS: usize = 100;
const KEPT_JOBS: i64 = 30;

pub fn router() -> Router<App> {
    Router::new()
        .route("/settings", get(get_settings).put(put_settings))
        .route("/test", post(test_connection))
        .route("/projects", get(remote_projects))
        .route("/projects/{key}/preview", get(preview))
        .route("/projects/{key}/release", post(release_project))
        .route("/import", post(start_import))
        .route("/jobs", get(list_jobs))
        .route("/jobs/{id}", get(get_job))
        .route("/jobs/{id}/cancel", post(cancel_job))
        .route("/write-back", get(list_write_back))
        .route("/write-back/{key}", put(switch_write_back))
        .route("/write-back/{key}/sync", post(sync_now))
        .route("/write-back/conflicts/decide", post(decide_conflict))
        .route("/write-back/problems/{id}/retry", post(retry_problem))
        .route("/csv", post(upload_csv).layer(DefaultBodyLimit::max(MAX_CSV_BYTES)))
        .route("/csv/{id}/preview", post(preview_csv))
        .route("/csv/{id}/import", post(import_csv))
}

fn read_settings(app: &App, org_id: Id) -> ApiResult<JiraSettings> {
    app.read(|connection| {
        let settings = load_settings(connection, &app.config.secret_key, org_id)?;
        let with_token = !settings.base_url.is_empty() && settings.token.is_some();
        let (source, atlassian_state, site_url, missing) = match client::reach(connection, &app.config.secret_key, org_id)? {
            Reach::Server(_) => ("server", None, None, Vec::new()),
            Reach::Atlassian(linked) => ("atlassian", Some(linked.state), linked.site_url, Vec::new()),
            Reach::Token { missing, .. } if with_token => ("token", None, None, missing),
            Reach::Token { missing, .. } => ("none", None, None, missing),
        };

        Ok(JiraSettings {
            configured: with_token || source == "atlassian",
            base_url: settings.base_url,
            email: settings.email,
            token_hint: org_secret_hint(connection, org_id, TOKEN_SECRET)?,
            source: source.to_string(),
            atlassian_state,
            site_url,
            missing_scopes: missing.into_iter().map(String::from).collect(),
            webhook: crate::registration::status(app, connection, org_id)?,
        })
    })
}

async fn get_settings(State(app): State<App>, user: AuthUser) -> Reply<JiraSettings> {
    user.require_owner()?;

    app.run(move |app| read_settings(app, user.org)).await.map(Json)
}

async fn put_settings(State(app): State<App>, user: AuthUser, Json(update): Json<JiraSettingsUpdate>) -> Reply<JiraSettings> {
    user.require_owner()?;

    app.run(move |app| {
        let base_url = if update.base_url.trim().is_empty() { String::new() } else { clean_base_url(&update.base_url)? };
        // Before the transaction: it may wait for the name to be looked up.
        app.config.outbound.check_url(&base_url)?;
        let email = update.email.as_deref().unwrap_or("").trim().to_string();
        let token = update.token.as_deref().map(str::trim).filter(|token| !token.is_empty());

        app.db.write(|tx| {
            // The stored token was entered for one server; nobody gets it sent to another by
            // changing the address.
            let stored = load_settings(tx, &app.config.secret_key, user.org)?;
            let moves = stored.token.is_some() && !base_url.is_empty() && origin(&stored.base_url) != origin(&base_url);

            if moves && token.is_none() && update.clear_token != Some(true) {
                return Err(ApiError::bad_request("The address points to another server; enter the token for it"));
            }

            let before = audit::Snapshot::take(tx, user.org, "jira")?;
            set_org_setting(tx, user.org, BASE_URL_SETTING, &base_url)?;
            set_org_setting(tx, user.org, EMAIL_SETTING, &email)?;

            if let Some(token) = token {
                set_org_secret(tx, &app.config.secret_key, user.org, TOKEN_SECRET, token)?;
            } else if update.clear_token == Some(true) {
                clear_org_secret(tx, user.org, TOKEN_SECRET)?;
            }

            audit::settings_changed(tx, &user.actor(), user.org, before)
        })?;

        read_settings(app, user.org)
    })
    .await
    .map(Json)
}

async fn client(app: &App, org_id: Id) -> ApiResult<Client> {
    app.run_blocking(move |app| client::connect(app, org_id)).await
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> ApiResult<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| ApiError::internal(format!("the request to Jira stopped: {error}")))?
}

/// A project key as Jira allows them, safe to put into an address and a query.
fn remote_key(key: &str) -> ApiResult<String> {
    let key = key.trim().to_uppercase();
    let valid = key.chars().next().is_some_and(|first| first.is_ascii_alphabetic())
        && key.len() <= 32
        && key.chars().all(|character| character.is_ascii_alphanumeric() || character == '_');

    if valid {
        Ok(key)
    } else {
        Err(ApiError::bad_request("Name the Jira project by its key, e.g. WEB"))
    }
}

/// Tries the stored address and token. A refusal by Jira is an answer, not an error.
async fn test_connection(State(app): State<App>, user: AuthUser) -> Reply<JiraTestResult> {
    user.require_owner()?;

    let mut client = client(&app, user.org).await?;
    let site = client.site().to_string();
    let result = match blocking(move || client.detect()).await {
        Ok(info) => JiraTestResult {
            ok: true,
            message: format!("Connected to {} at {site}", if info.title.is_empty() { "Jira" } else { &info.title }),
            deployment: Some(if info.cloud { "cloud" } else { "server" }.to_string()),
            version: Some(info.version).filter(|version| !version.is_empty()),
        },
        Err(error) => JiraTestResult { ok: false, message: error.message, deployment: None, version: None },
    };

    Ok(Json(result))
}

/// The organization's project with this key, if it has one.
fn local_project(connection: &Connection, org_id: Id, key: &str) -> ApiResult<Option<JiraLocalProject>> {
    query_one(
        connection,
        "SELECT p.name, (SELECT count(*) FROM issue WHERE project_id = p.id), j.last_import_at
         FROM project p LEFT JOIN jira_project j ON j.project_id = p.id WHERE p.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
        (key, org_id),
        |row| Ok(JiraLocalProject { name: row.get(0)?, issue_count: row.get(1)?, imported_at: row.get(2)? }),
    )
}

async fn remote_projects(State(app): State<App>, user: AuthUser) -> Reply<Vec<JiraRemoteProject>> {
    user.require_owner()?;

    let mut client = client(&app, user.org).await?;
    let remote = blocking(move || {
        client.detect()?;

        let projects = client.projects()?;
        let counted = projects.len() <= MAX_COUNTED_PROJECTS;

        Ok(projects
            .into_iter()
            .map(|project| {
                let count = if counted { client.count(&format!("project = \"{}\"", project.key)) } else { None };

                (project, count)
            })
            .collect::<Vec<_>>())
    })
    .await?;

    app.run(move |app| {
        app.read(|connection| {
            remote
                .into_iter()
                .map(|(project, issue_count)| {
                    let local = local_project(connection, user.org, &project.key)?;

                    Ok(JiraRemoteProject {
                        key: project.key,
                        name: project.name,
                        issue_count,
                        exists: local.is_some(),
                        imported_at: local.and_then(|local| local.imported_at),
                    })
                })
                .collect()
        })
    })
    .await
    .map(Json)
}

/// The mapping an import of this structure into `org_id` would use, and the project it would
/// write into. Jira's people are matched among the organization's members only.
fn describe(
    connection: &Connection,
    org_id: Id,
    structure: &Structure,
    chosen: Option<&JiraMapping>,
) -> ApiResult<(JiraMapping, Option<JiraLocalProject>)> {
    let users = import::members(connection, org_id)?;
    let stored = import::stored(connection, org_id, &structure.key)?.and_then(|stored| stored.mapping);

    let mut mapping = mapping::resolve(structure, &users, stored.as_ref(), chosen);

    // Whoever an earlier import matched or created an account for is that person again.
    for entry in mapping.users.iter_mut().filter(|entry| entry.user_id.is_none()) {
        entry.user_id = import::known_person(connection, org_id, &entry.account)?;
    }

    Ok((mapping, local_project(connection, org_id, &structure.key)?))
}

async fn preview(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<JiraPreview> {
    user.require_owner()?;

    let key = remote_key(&key)?;
    let mut client = client(&app, user.org).await?;
    let (cloud, structure, issue_count, story_points) = blocking(move || {
        let info = client.detect()?;
        let structure = mapping::fetch(&client, &key)?;
        let issue_count = client.count(&format!("project = \"{}\"", structure.key));
        let story_points = client.fields().is_ok_and(|fields| !fields.points.is_empty());

        Ok((info.cloud, structure, issue_count, story_points))
    })
    .await?;

    app.run(move |app| {
        app.read(|connection| {
            let (mapping, local) = describe(connection, user.org, &structure, None)?;

            Ok(JiraPreview {
                project_key: structure.key.clone(),
                project_name: structure.name.clone(),
                issue_count,
                sprints: structure.sprints.len() as i64,
                versions: structure.versions.len() as i64,
                components: structure.components.len() as i64,
                deployment: if cloud { "cloud" } else { "server" }.to_string(),
                agile: structure.agile,
                story_points,
                local,
                mapping,
            })
        })
    })
    .await
    .map(Json)
}

async fn start_import(State(app): State<App>, user: AuthUser, Json(request): Json<JiraImportRequest>) -> Reply<JiraJob> {
    user.require_owner()?;

    let key = remote_key(&request.project_key)?;
    let project_key = key.clone();
    let admin = user.clone();
    let mode = request.mode;

    // Kept in sync means sending changes, which only Jira Cloud takes: said before anything is read.
    if mode == Some(JiraImportMode::Sync) {
        let mut client = client(&app, user.org).await?;

        if !blocking(move || Ok(client.detect()?.cloud)).await? {
            return Err(ApiError::conflict("Changes can be sent to Jira Cloud only"));
        }
    }

    let job = app
        .run(move |app| {
            // Fails here, with a message for the form, when nothing is configured yet.
            client::connect(app, user.org)?;
            app.write(user.actor(), |tx| {
                // A copy lets go of the tie when it is done, which a project whose changes go to Jira must not do unasked.
                if mode == Some(JiraImportMode::Copy) && sending_to(tx, user.org, &key)? {
                    return Err(ApiError::conflict("Changes in this project go to Jira; switch that off first"));
                }

                refuse_without_room(tx, user.org, &key)?;
                jobs::create(tx, "api", &key, &user)
            })
        })
        .await?;
    let options = Options {
        into_existing: request.into_existing.unwrap_or(false),
        overwrite_local: request.overwrite_local.unwrap_or(false),
        full: request.full.unwrap_or(false),
    };

    import::spawn_then(&app, Request { job_id: job.id, admin, project_key, options, mapping: request.mapping }, Source::Api, mode)?;

    Ok(Json(job))
}

/// Refuses an import that would make the project `key` in an organization that has as many as it may,
/// before anything of it is written. `create_project` holds the limit itself, for a place taken since.
fn refuse_without_room(connection: &Connection, org_id: Id, key: &str) -> ApiResult<()> {
    let here: Option<Id> = query_one(connection, "SELECT id FROM project WHERE key = ?1 AND org_id = ?2", (key, org_id), |row| row.get(0))?;

    if here.is_none() {
        limits::refuse_if_projects_full(connection, org_id)?;
    }

    Ok(())
}

/// Whether an import of Jira's project `key` into `org_id` would write into a project whose changes
/// go to Jira: the project with that key here, or the one imported from that key.
fn sending_to(connection: &Connection, org_id: Id, key: &str) -> ApiResult<bool> {
    let sending: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM jira_project j JOIN project p ON p.id = j.project_id
         WHERE j.write_back = 1 AND p.org_id = ?2 AND (p.key = ?1 COLLATE NOCASE OR j.remote_key = ?1 COLLATE NOCASE) LIMIT 1",
        (key, org_id),
        |row| row.get(0),
    )?;

    Ok(sending.is_some())
}

/// Lets go of the tie between the organization's project with this key and Jira: the issues and
/// everything else stay as the project's own, and nothing is read from Jira or sent there again.
/// Refused while changes go to Jira or an import of the project runs. The audit log says who let
/// go, and of which project in Jira (`link::release`).
async fn release_project(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Vec<JiraWriteBack>> {
    user.require_owner()?;

    // `let_go` refuses while the worker may send this project's changes; a read of a project that
    // only reads Jira is waited for, so that it does not tie the project to Jira again.
    app.run(move |app| {
        let found: Option<Id> =
            app.read(|connection| query_one(connection, "SELECT id FROM project WHERE key = ?1 COLLATE NOCASE AND org_id = ?2", (&key, user.org), |row| row.get(0)))?;
        let letting_go = found.map(write_back::letting_go);

        app.write(user.actor(), |tx| {
            let (project_id, tied): (Id, bool) = query_one(
                tx,
                "SELECT p.id, EXISTS (SELECT 1 FROM jira_project WHERE project_id = p.id) FROM project p WHERE p.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
                (&key, user.org),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .ok_or_else(|| ApiError::not_found("Project"))?;

            if !tied {
                return Err(ApiError::conflict("This project is not tied to Jira"));
            }

            write_back::let_go(tx, project_id)?;
            link::release(tx, project_id)
        })?;
        drop(letting_go);
        // Jira's webhooks no longer cover it.
        crate::registration::wake();

        app.read(|connection| describe_write_back(app, connection, user.org))
    })
    .await
    .map(Json)
}

async fn list_jobs(State(app): State<App>, user: AuthUser) -> Reply<Vec<JiraJob>> {
    user.require_owner()?;

    app.run(move |app| app.read(|connection| jobs::list(connection, user.org, KEPT_JOBS))).await.map(Json)
}

async fn get_job(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<JiraJob> {
    user.require_owner()?;

    app.run(move |app| app.read(|connection| jobs::get_in(connection, user.org, id))).await.map(Json)
}

async fn cancel_job(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<JiraJob> {
    user.require_owner()?;

    app.run(move |app| {
        app.db.write(|tx| {
            jobs::request_cancel(tx, user.org, id)?;
            jobs::get(tx, id)
        })
    })
    .await
    .map(Json)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        let escaped = (bytes[index] == b'%').then(|| text.get(index + 1..index + 3).and_then(|digits| u8::from_str_radix(digits, 16).ok())).flatten();

        decoded.push(escaped.unwrap_or(bytes[index]));
        index += if escaped.is_some() { 3 } else { 1 };
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// Reads a stored file with the columns and project the request chooses: the preview, and
/// the issues an import of it would write.
/// An uploaded file is its uploader's alone: another administrator who guesses its number gets
/// the same answer as for a number nobody has.
/// A file `uploader` sent in the organization the request acts in.
fn read_upload(app: &App, uploader: &AuthUser, upload_id: Id, request: &JiraCsvRequest) -> ApiResult<(JiraCsvPreview, Parsed)> {
    let (filename, content): (String, String) = app
        .read(|connection| {
            query_one(
                connection,
                "SELECT filename, content FROM jira_upload WHERE id = ?1 AND uploaded_by = ?2 AND org_id = ?3",
                [upload_id, uploader.id, uploader.org],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })?
        .ok_or_else(|| ApiError::not_found("Upload"))?;
    let table = csv::parse(&content);
    let columns = csv::columns(&table, request.columns.as_deref());

    if !columns.iter().any(|column| column.target == "key") {
        return Err(ApiError::bad_request(
            "The file has no column with issue keys. Export from Jira with “Export CSV (all fields)”, or choose which column holds the keys.",
        ));
    }

    let projects = csv::projects(&table, &columns);
    let project_key = match request.project_key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
        Some(key) => key.to_uppercase(),
        None => {
            projects.first().map(|(key, _)| key.clone()).ok_or_else(|| ApiError::bad_request("No row of the file has an issue key such as WEB-12"))?
        }
    };
    let parsed = csv::read(&table, &columns, &project_key, request.project_name.as_deref(), &now_iso());
    let (mapping, local) = app.read(|connection| describe(connection, uploader.org, &parsed.structure, request.mapping.as_ref()))?;
    let preview = JiraCsvPreview {
        upload_id,
        filename,
        rows: table.rows.len() as i64,
        columns,
        targets: csv::TARGETS.iter().map(|target| target.to_string()).collect(),
        projects: projects.into_iter().map(|(key, issues)| JiraCsvProject { key, issues }).collect(),
        project_key,
        project_name: parsed.structure.name.clone(),
        issue_count: parsed.issues.len() as i64,
        sprints: parsed.structure.sprints.len() as i64,
        versions: parsed.structure.versions.len() as i64,
        components: parsed.structure.components.len() as i64,
        local,
        problems: parsed.problems.iter().take(50).cloned().collect(),
        mapping,
    };

    Ok((preview, parsed))
}

/// The file is the request body; its name travels percent-encoded in `x-filename`.
async fn upload_csv(State(app): State<App>, user: AuthUser, headers: HeaderMap, body: Bytes) -> Reply<JiraCsvPreview> {
    user.require_owner()?;

    let filename = headers.get("x-filename").and_then(|value| value.to_str().ok()).map(percent_decode).unwrap_or_default();

    app.run(move |app| {
        let content = String::from_utf8_lossy(&body).into_owned();

        if content.trim().is_empty() {
            return Err(ApiError::bad_request("The file is empty"));
        }

        // The file waits in the database, which a full disk would stop: no quota counts it (it
        // goes within days), but the room kept for the database does (TEAM-63).
        storage::check_disk(&app.config, body.len() as u64)?;
        backups::give_way(&app.config, body.len() as u64);

        let filename: String =
            filename.rsplit(['/', '\\']).next().unwrap_or("").chars().filter(|character| !character.is_control()).take(120).collect();
        let upload_id = app.db.write(|tx| {
            // Files nobody came back to are not kept.
            let stale = (chrono::Utc::now() - chrono::Duration::days(7)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

            tx.execute("DELETE FROM jira_upload WHERE created_at < ?1", [stale])?;
            tx.execute(
                "INSERT INTO jira_upload (filename, content, uploaded_by, created_at, org_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                (if filename.is_empty() { "export.csv" } else { &filename }, &content, user.id, now_iso(), user.org),
            )?;

            Ok(tx.last_insert_rowid())
        })?;

        match read_upload(app, &user, upload_id, &JiraCsvRequest::default()) {
            Ok((preview, _)) => Ok(preview),
            Err(error) => {
                // A file that cannot be read at all is not worth keeping.
                app.db.write(|tx| Ok(tx.execute("DELETE FROM jira_upload WHERE id = ?1", [upload_id])?))?;

                Err(error)
            }
        }
    })
    .await
    .map(Json)
}

async fn preview_csv(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<JiraCsvRequest>) -> Reply<JiraCsvPreview> {
    user.require_owner()?;

    app.run(move |app| read_upload(app, &user, id, &request).map(|(preview, _)| preview)).await.map(Json)
}

async fn import_csv(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<JiraCsvRequest>) -> Reply<JiraJob> {
    user.require_owner()?;

    let admin = user.clone();
    let options =
        Options { into_existing: request.into_existing.unwrap_or(false), overwrite_local: request.overwrite_local.unwrap_or(false), full: true };
    let (job, parsed, mapping) = app
        .run(move |app| {
            let (preview, parsed) = read_upload(app, &user, id, &request)?;

            if parsed.issues.is_empty() {
                return Err(ApiError::bad_request(format!("The file has no issues of {}", preview.project_key)));
            }

            let job = app.write(user.actor(), |tx| {
                refuse_without_room(tx, user.org, &preview.project_key)?;
                jobs::create(tx, "csv", &preview.project_key, &user)
            })?;

            Ok((job, parsed, request.mapping))
        })
        .await?;

    import::spawn(&app, Request { job_id: job.id, admin, project_key: job.project_key.clone(), options, mapping }, Source::Csv(Box::new(parsed)))?;

    Ok(Json(job))
}

/// A value of a conflict as a person reads it.
fn shown(connection: &Connection, field: &str, value: &str) -> ApiResult<String> {
    let value: serde_json::Value = serde_json::from_str(value).unwrap_or_default();
    let table = match field {
        "type" => Some("issue_type"),
        "status" | "sprint" | "version" => Some(field),
        "assignee" | "reporter" => Some("user"),
        _ => None,
    };
    let name = |table: &str, id: Id| query_one(connection, &format!("SELECT name FROM {table} WHERE id = ?1"), [id], |row| row.get::<_, String>(0));

    Ok(match (&value, table) {
        (serde_json::Value::Null, _) => String::new(),
        (value, Some(table)) if value.is_i64() => name(table, value.as_i64().unwrap_or_default())?.unwrap_or_default(),
        (value, _) if field == "parent" && value.is_i64() => {
            query_one(connection, "SELECT key FROM issue WHERE id = ?1", [value.as_i64()], |row| row.get(0))?.unwrap_or_default()
        }
        (serde_json::Value::Array(entries), _) => {
            let mut texts = Vec::new();

            for entry in entries {
                texts.push(match entry.as_i64() {
                    Some(id) => name("component", id)?.unwrap_or_default(),
                    None => entry.as_str().unwrap_or_default().to_string(),
                });
            }

            texts.join(", ")
        }
        (serde_json::Value::String(text), _) => text.clone(),
        (value @ serde_json::Value::Object(_), _) => value["text"].as_str().unwrap_or_default().to_string(),
        (value, _) => value.to_string(),
    })
}

/// Jira's issues of a project that wait to be read while an issue made here has their key: the
/// import leaves out an issue of Jira whose number an issue here has that did not come from Jira
/// (`Importer::store_issue`), and every read of Jira that leaves one out notes it among what waits
/// (`jira_pending`), a person's import as well as the worker's or a webhook's. Told by what holds
/// the key, not by the reason noted, which a later read may word otherwise.
fn clashes(connection: &Connection, project_id: Id) -> ApiResult<Vec<JiraClash>> {
    let waiting: Vec<(String, String)> = query_all(
        connection,
        "SELECT remote_key, since FROM jira_pending WHERE project_id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut clashes = Vec::new();

    for (remote_key, since) in waiting {
        let Some((_, number)) = hub_core::keys::parse_issue_key(&remote_key) else { continue };
        let here: Option<(String, String)> = query_one(
            connection,
            "SELECT i.key, i.summary FROM issue i
             WHERE i.project_id = ?1 AND i.number = ?2 AND NOT EXISTS (SELECT 1 FROM jira_issue j WHERE j.issue_id = i.id)",
            (project_id, number),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        if let Some((issue_key, summary)) = here {
            clashes.push((number, JiraClash { remote_key, issue_key, summary, since }));
        }
    }

    clashes.sort_by_key(|(number, _)| *number);

    Ok(clashes.into_iter().map(|(_, clash)| clash).collect())
}

/// The organization's projects imported from Jira, and what sending their changes there is at.
fn describe_write_back(app: &App, connection: &Connection, org_id: Id) -> ApiResult<Vec<JiraWriteBack>> {
    let freshness = write_back::freshness_in(app, connection, org_id)?;
    let mut projects: Vec<(Id, JiraWriteBack)> = query_all(
        connection,
        "SELECT p.id, p.key, p.name, j.remote_key, j.write_back, u.name, j.write_back_error, j.last_import_at,
                (SELECT count(*) FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.project_id = p.id)
         FROM jira_project j JOIN project p ON p.id = j.project_id LEFT JOIN user u ON u.id = j.write_back_by
         WHERE p.org_id = ?1 ORDER BY p.key",
        [org_id],
        |row| {
            Ok((
                row.get(0)?,
                JiraWriteBack {
                    project_key: row.get(1)?,
                    project_name: row.get(2)?,
                    remote_key: row.get(3)?,
                    on: row.get(4)?,
                    by: row.get(5)?,
                    error: row.get(6)?,
                    last_import_at: row.get(7)?,
                    waiting: row.get(8)?,
                    conflicts: Vec::new(),
                    problems: Vec::new(),
                    local_issues: Vec::new(),
                    clashes: Vec::new(),
                    // Switched off for the project, or the organization can only be read now: not read.
                    freshness: None,
                },
            ))
        },
    )?;

    for (id, project) in projects.iter_mut() {
        project.freshness = freshness.get(id).copied();

        // Not read any more: why a read failed once says nothing now.
        if project.freshness == Some(JiraFreshness::Never) {
            project.error = None;
        }
    }

    for (id, project) in projects.iter_mut() {
        project.clashes = clashes(connection, *id)?;
    }

    for (id, project) in projects.iter_mut().filter(|(_, project)| project.on) {
        let conflicts: Vec<JiraConflict> = query_all(
            connection,
            "SELECT i.key, c.field, c.local, c.remote, c.since FROM jira_conflict c JOIN issue i ON i.id = c.issue_id
             WHERE i.project_id = ?1 ORDER BY i.number, c.field",
            [*id],
            |row| Ok(JiraConflict { issue_key: row.get(0)?, field: row.get(1)?, here: row.get(2)?, in_jira: row.get(3)?, since: row.get(4)? }),
        )?;

        for mut conflict in conflicts {
            conflict.here = shown(connection, &conflict.field, &conflict.here)?;
            conflict.in_jira = shown(connection, &conflict.field, &conflict.in_jira)?;
            project.conflicts.push(conflict);
        }

        project.problems = query_all(
            connection,
            "SELECT b.id, i.key, b.subject, b.reason, b.since FROM jira_problem b LEFT JOIN issue i ON i.id = b.issue_id
             WHERE b.project_id = ?1 ORDER BY i.number, b.id",
            [*id],
            |row| Ok(JiraProblem { id: row.get(0)?, issue_key: row.get(1)?, subject: row.get(2)?, reason: row.get(3)?, since: row.get(4)? }),
        )?;
        project.local_issues = query_all(
            connection,
            "SELECT key FROM issue WHERE project_id = ?1 AND id NOT IN (SELECT issue_id FROM jira_issue) ORDER BY number",
            [*id],
            |row| row.get(0),
        )?;
    }

    Ok(projects.into_iter().map(|(_, project)| project).collect())
}

async fn list_write_back(State(app): State<App>, user: AuthUser) -> Reply<Vec<JiraWriteBack>> {
    user.require_owner()?;

    app.run(move |app| app.read(|connection| describe_write_back(app, connection, user.org))).await.map(Json)
}

/// Switches sending a project's changes to Jira on or off. Switched on, the whole project is
/// read once, which says what each side has.
async fn switch_write_back(
    State(app): State<App>,
    user: AuthUser,
    Path(key): Path<String>,
    Json(update): Json<JiraWriteBackUpdate>,
) -> Reply<Vec<JiraWriteBack>> {
    user.require_owner()?;

    app.run_blocking(move |app| {
        let (project_id, remote_key): (Id, String) = app
            .read(|connection| {
                query_one(
                    connection,
                    "SELECT p.id, j.remote_key FROM jira_project j JOIN project p ON p.id = j.project_id
                     WHERE p.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
                    (&key, user.org),
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })?
            .ok_or_else(|| ApiError::conflict("Import the project from Jira first"))?;

        if update.on {
            let mut client = client::connect(app, user.org)?;
            let came_from = app.read(|connection| write_back::came_from(connection, project_id))?;

            // Not even switched on toward another site: its issues would be made there.
            write_back::same_site(&came_from, client.site())?;
            client.detect()?;

            if !client.cloud {
                return Err(ApiError::conflict("Changes can be sent to Jira Cloud only"));
            }

            let _exclusive = write_back::exclusive();
            let job = app.write(user.actor(), |tx| {
                let before = write_back::audited_state(tx, project_id)?;
                write_back::switch_on(tx, project_id, &user)?;
                write_back::audit_switch(tx, project_id, &before)?;
                let job = jobs::create(tx, "api", &remote_key, &user)?;
                jobs::attach(tx, job.id, project_id)?;

                Ok(job)
            })?;
            let options = Options { into_existing: true, overwrite_local: false, full: true };
            let request = Request { job_id: job.id, admin: user.clone(), project_key: remote_key, options, mapping: None };

            import::spawn(app, request, Source::Api)?;
        } else {
            let _exclusive = write_back::exclusive();

            app.write(user.actor(), |tx| {
                let before = write_back::audited_state(tx, project_id)?;
                write_back::switch_off(tx, project_id)?;
                write_back::audit_switch(tx, project_id, &before)
            })?;
        }

        app.read(|connection| describe_write_back(app, connection, user.org))
    })
    .await
    .map(Json)
}

/// Does not wait for the worker to get there by itself.
async fn sync_now(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Vec<JiraWriteBack>> {
    user.require_owner()?;

    app.run_blocking(move |app| {
        let mut sessions = std::collections::HashMap::new();
        let wanted: Vec<Id> = app.read(|connection| {
            let mut wanted = Vec::new();

            for (id, known, _) in write_back::projects(app, connection)? {
                if known.eq_ignore_ascii_case(&key) && project_org(connection, id)? == user.org {
                    wanted.push(id);
                }
            }

            Ok(wanted)
        })?;

        if wanted.is_empty() {
            return Err(ApiError::conflict("Changes of this project do not go to Jira"));
        }

        push::round_of(app, &mut sessions, &wanted)?;
        app.read(|connection| describe_write_back(app, connection, user.org))
    })
    .await
    .map(Json)
}

async fn decide_conflict(State(app): State<App>, user: AuthUser, Json(decision): Json<JiraDecision>) -> Reply<Vec<JiraWriteBack>> {
    user.require_owner()?;

    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let issue_id: Id = query_one(
                tx,
                "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
                (&decision.issue_key, user.org),
                |row| row.get(0),
            )?
            .ok_or_else(|| ApiError::not_found("Issue"))?;

            write_back::decide(tx, issue_id, &decision.field, decision.keep_here)
        })?;
        write_back::wake();
        app.read(|connection| describe_write_back(app, connection, user.org))
    })
    .await
    .map(Json)
}

async fn retry_problem(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Vec<JiraWriteBack>> {
    user.require_owner()?;

    app.run(move |app| {
        app.write(user.actor(), |tx| write_back::try_again(tx, user.org, id))?;
        write_back::wake();
        app.read(|connection| describe_write_back(app, connection, user.org))
    })
    .await
    .map(Json)
}
