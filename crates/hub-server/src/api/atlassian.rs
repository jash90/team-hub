//! An organization's connection to Atlassian Cloud (TEAM-56), which its owners make and end, and
//! the instance's OAuth app it goes through, which the instance's administrator sets up.
//!
//! | Route | |
//! |---|---|
//! | `GET/PUT /admin/atlassian` | the app's client id and secret (only its hint is returned); the administrator |
//! | `GET /atlassian` | the organization's connection, without its tokens; owners |
//! | `POST /atlassian/connect` | where the owner's browser goes to give consent |
//! | `GET /atlassian/callback` | where Atlassian sends them back; answers with a redirect to the settings |
//! | `PUT /atlassian/site` | the site, when the access reaches several |
//! | `DELETE /atlassian` | ends the connection |

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hub_app::auth::{cookie_value, digest, MaybeUser, SESSION_COOKIE};
use hub_app::services::atlassian::{self, AppPatch, Finished, SETTINGS_PAGE, SIGNED_OUT};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{AtlassianApp, AtlassianConnection};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/atlassian", get(app_settings).put(save_app_settings))
        .route("/atlassian", get(connection).delete(disconnect))
        .route("/atlassian/connect", post(connect))
        .route("/atlassian/callback", get(callback))
        .route("/atlassian/site", put(choose_site))
}

async fn app_settings(State(app): State<App>, user: AuthUser) -> Reply<AtlassianApp> {
    user.require_operator()?;
    app.run(|app| app.read(|connection| atlassian::app_settings(app, connection))).await.map(Json)
}

async fn save_app_settings(State(app): State<App>, user: AuthUser, Json(patch): Json<AppPatch>) -> Reply<AtlassianApp> {
    user.require_operator()?;
    app.run(move |app| app.db.write(|tx| atlassian::save_app_settings(app, tx, &patch))).await.map(Json)
}

async fn connection(State(app): State<App>, user: AuthUser) -> Reply<AtlassianConnection> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| atlassian::status(app, connection, user.org))).await.map(Json)
}

/// The browser session a request comes from, as the trip to Atlassian is bound to it: a digest of
/// its id, never the cookie itself.
fn session_hash(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, SESSION_COOKIE).map(|token| digest(&digest(&token)))
}

async fn connect(State(app): State<App>, user: AuthUser, headers: HeaderMap) -> Reply<Value> {
    user.require_owner()?;
    let session = session_hash(&headers)
        .filter(|_| !user.via_token)
        .ok_or_else(|| ApiError::forbidden("An organization is connected to Atlassian in the browser, signed in, not with an API token"))?;

    app.run(move |app| atlassian::start(app, &user, &session)).await.map(|url| Json(json!({ "url": url })))
}

/// Back to the settings page of this instance, never anywhere the request names.
fn back(parameter: &str, value: &str) -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, format!("{SETTINGS_PAGE}?{parameter}={value}"))]).into_response()
}

/// Atlassian sends the owner's browser back here. Whatever happens, the browser goes on to the
/// settings page, with a fixed code for what came of it.
async fn callback(State(app): State<App>, user: MaybeUser, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    let session = session_hash(&headers);
    let outcome: ApiResult<Finished> = app
        .run(move |app| {
            let user = user.user.ok_or_else(|| ApiError::forbidden(SIGNED_OUT))?;
            let session = session.ok_or_else(|| ApiError::forbidden(SIGNED_OUT))?;

            atlassian::finish(app, &user, &session, &query)
        })
        .await;

    match outcome {
        Ok(Finished::Connected) => back("atlassian", "connected"),
        Ok(Finished::Choosing) => back("atlassian", "choose"),
        Err(error) => back("error", atlassian::return_code(&error)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SiteChoice {
    cloud_id: String,
}

async fn choose_site(State(app): State<App>, user: AuthUser, Json(choice): Json<SiteChoice>) -> Reply<AtlassianConnection> {
    user.require_owner()?;
    app.run(move |app| {
        app.db.write(|tx| atlassian::choose_site(tx, &user.actor(), user.org, choice.cloud_id.trim()))?;
        app.read(|connection| atlassian::status(app, connection, user.org))
    })
    .await
    .map(Json)
}

async fn disconnect(State(app): State<App>, user: AuthUser) -> Reply<AtlassianConnection> {
    user.require_owner()?;
    app.run(move |app| {
        // What the modules registered through the connection goes first, while its tokens work:
        // Jira's webhooks. Each holds what it answers until the connection is gone.
        let _held: Vec<Box<dyn std::any::Any>> = app.modules.iter().filter_map(|module| module.atlassian_disconnecting(app, user.org)).collect();
        app.db.write(|tx| atlassian::disconnect(tx, &user.actor(), user.org))?;
        app.read(|connection| atlassian::status(app, connection, user.org))
    })
    .await
    .map(Json)
}
