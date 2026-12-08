//! The routes under `/api/m/confluence`. Settings, imports and two-way sync use the
//! organization's token, or its Atlassian connection, so they are for its owners; the list of
//! imports, and the conflict of a page, are for everyone who may see the spaces, and resolving
//! a conflict is for owners again. An import or sync goes on to its end when the request that
//! started it is dropped, and the space counts as being synced until then (`running`), so that
//! nobody lets go of it, or resolves a conflict of one of its pages, meanwhile.

use std::future::Future;

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hub_app::app::set_org_setting;
use hub_app::secrets::{clear_org_secret, org_secret_hint, set_org_secret};
use hub_app::services::audit;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;

use crate::client::{self, clean_base_url, load_settings, origin, Client, Reach, BASE_URL_SETTING, EMAIL_SETTING, TOKEN_SECRET};
use crate::conflicts;
use crate::import::{self, ImportConfig};
use crate::link::{self, Start};
use crate::push;
use crate::running::{self, Claim};
use crate::types::{
    ConfluenceImport, ConfluenceImportReport, ConfluenceImportRequest, ConfluenceRemoteSpace, ConfluenceSettings, ConfluenceSettingsUpdate,
    ConfluenceConflict, ConfluenceResolution, ConfluenceResolved, ConfluenceTestResult, ConfluenceTwoWay,
};

type Reply<T> = ApiResult<Json<T>>;

pub fn router() -> Router<App> {
    Router::new()
        .route("/settings", get(get_settings).put(put_settings))
        .route("/test", post(test_connection))
        .route("/spaces", get(remote_spaces))
        .route("/import", post(start_import))
        .route("/imports", get(list_imports))
        .route("/imports/{wiki_space_key}/sync", post(sync_import))
        .route("/imports/{wiki_space_key}/two-way", put(set_two_way))
        .route("/imports/{wiki_space_key}/release", post(release_import))
        .route("/pages/{page_id}/conflict", get(get_conflict).post(resolve_conflict))
}

fn read_settings(app: &App, org_id: Id) -> ApiResult<ConfluenceSettings> {
    app.read(|connection| {
        let settings = load_settings(connection, &app.config.secret_key, org_id)?;
        let with_token = !settings.base_url.is_empty() && settings.token.is_some();
        let (source, atlassian_state, site_url, missing) = match client::reach(connection, &app.config.secret_key, org_id)? {
            Reach::Server(_) => ("server", None, None, Vec::new()),
            Reach::Atlassian(linked) => ("atlassian", Some(linked.state), linked.site_url, Vec::new()),
            Reach::Token { missing, .. } if with_token => ("token", None, None, missing),
            Reach::Token { missing, .. } => ("none", None, None, missing),
        };

        Ok(ConfluenceSettings {
            configured: with_token || source == "atlassian",
            base_url: settings.base_url,
            email: settings.email,
            token_hint: org_secret_hint(connection, org_id, TOKEN_SECRET)?,
            source: source.to_string(),
            atlassian_state,
            site_url,
            missing_scopes: missing.into_iter().map(String::from).collect(),
        })
    })
}

async fn get_settings(State(app): State<App>, user: AuthUser) -> Reply<ConfluenceSettings> {
    user.require_owner()?;

    app.run(move |app| read_settings(app, user.org)).await.map(Json)
}

async fn put_settings(State(app): State<App>, user: AuthUser, Json(update): Json<ConfluenceSettingsUpdate>) -> Reply<ConfluenceSettings> {
    user.require_owner()?;

    app.run(move |app| {
        let base_url = if update.base_url.trim().is_empty() { String::new() } else { clean_base_url(&update.base_url)? };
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

            let before = audit::Snapshot::take(tx, user.org, "confluence")?;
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
    tokio::task::spawn_blocking(work).await.map_err(|error| ApiError::internal(format!("the request to Confluence stopped: {error}")))?
}

/// Runs an import or sync to its end, also when the request that started it is dropped, with the
/// space claimed as being synced until then.
async fn to_the_end<T: Send + 'static>(claim: Claim, work: impl Future<Output = ApiResult<T>> + Send + 'static) -> ApiResult<T> {
    tokio::spawn(async move {
        let _claim = claim;

        work.await
    })
    .await
    .map_err(|error| ApiError::internal(format!("the work with Confluence stopped: {error}")))?
}

/// Tries the stored address and token. A refusal by Confluence is an answer, not an error.
async fn test_connection(State(app): State<App>, user: AuthUser) -> Reply<ConfluenceTestResult> {
    user.require_owner()?;

    let client = client(&app, user.org).await?;
    let site = client.site().to_string();
    let result = match blocking(move || client.check()).await {
        Ok(()) => ConfluenceTestResult { ok: true, message: format!("Connected to {site}") },
        Err(error) => ConfluenceTestResult { ok: false, message: error.message },
    };

    Ok(Json(result))
}

async fn remote_spaces(State(app): State<App>, user: AuthUser) -> Reply<Vec<ConfluenceRemoteSpace>> {
    user.require_owner()?;

    let client = client(&app, user.org).await?;
    let spaces = blocking(move || client.spaces()).await?;

    Ok(Json(spaces.into_iter().map(|space| ConfluenceRemoteSpace { key: space.key, name: space.name }).collect()))
}

async fn start_import(State(app): State<App>, user: AuthUser, Json(request): Json<ConfluenceImportRequest>) -> Reply<ConfluenceImportReport> {
    user.require_owner()?;

    let target = request.target_space_key.as_deref().map(str::trim).filter(|key| !key.is_empty()).unwrap_or(&request.space_key).to_string();
    let config = ImportConfig {
        space_key: request.space_key,
        root_page_id: request.root_page_id.map(|root| root.trim().to_string()).filter(|root| !root.is_empty()),
        exclude: request.exclude.unwrap_or_default().iter().map(|entry| entry.trim().to_string()).filter(|entry| !entry.is_empty()).collect(),
        base_url: String::new(),
    };
    let claim = running::claim(&app, user.org, &target)?;
    let start = request.mode.map(|mode| Start { mode, requester: user.clone() });

    to_the_end(claim, async move {
        match start {
            Some(start) => import::run_new(&app, user.org, config, target, start).await,
            None => import::run(&app, user.org, config, target).await,
        }
    })
    .await
    .map(Json)
}

async fn list_imports(State(app): State<App>, user: AuthUser) -> Reply<Vec<ConfluenceImport>> {
    app.run(move |app| app.read(|connection| import::list(connection, &user))).await.map(Json)
}

/// "Sync with Confluence": sends the edits of a two-way space first, then fetches the space.
async fn sync_import(State(app): State<App>, user: AuthUser, Path(wiki_space_key): Path<String>) -> Reply<ConfluenceImportReport> {
    user.require_owner()?;

    let claim = running::claim(&app, user.org, &wiki_space_key)?;

    to_the_end(claim, async move { push::sync(&app, &user, wiki_space_key).await }).await.map(Json)
}

/// Lets go of the tie between a space of the organization and Confluence (`link::release_by_owner`),
/// and lists the imports left.
async fn release_import(State(app): State<App>, user: AuthUser, Path(wiki_space_key): Path<String>) -> Reply<Vec<ConfluenceImport>> {
    user.require_owner()?;

    app.run(move |app| {
        link::release_by_owner(app, &user, &wiki_space_key)?;

        app.read(|connection| import::list(connection, &user))
    })
    .await
    .map(Json)
}

async fn set_two_way(
    State(app): State<App>,
    user: AuthUser,
    Path(wiki_space_key): Path<String>,
    Json(request): Json<ConfluenceTwoWay>,
) -> Reply<ConfluenceImport> {
    user.require_owner()?;

    app.run(move |app| {
        app.write(user.actor(), |tx| import::set_two_way(tx, user.org, &wiki_space_key, request.two_way))?;

        app.read(|connection| {
            let (key, _) = import::stored_config(connection, user.org, &wiki_space_key)?;

            import::list(connection, &user)?.into_iter().find(|entry| entry.wiki_space_key == key).ok_or_else(|| ApiError::not_found("Import"))
        })
    })
    .await
    .map(Json)
}

/// The conflict of a page edited here and changed in Confluence too, with both versions; `null`
/// when the page has none. For everyone who may see the page.
async fn get_conflict(State(app): State<App>, user: AuthUser, Path(page_id): Path<Id>) -> Reply<Option<ConfluenceConflict>> {
    app.run(move |app| app.read(|connection| conflicts::conflict(connection, &user, page_id))).await.map(Json)
}

/// Keeps one side of a page's conflict, for owners.
async fn resolve_conflict(
    State(app): State<App>,
    user: AuthUser,
    Path(page_id): Path<Id>,
    Json(resolution): Json<ConfluenceResolution>,
) -> Reply<ConfluenceResolved> {
    conflicts::resolve(&app, &user, page_id, resolution).await.map(Json)
}
