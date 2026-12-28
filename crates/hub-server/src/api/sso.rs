//! An organization's single sign-on (TEAM-220), which its owners set up. These routes are there only while the
//! instance has it on (`TEAM_HUB_SSO`).
//!
//! | Route | |
//! |---|---|
//! | `GET /org/sso` | the identity provider, without its secret, and the domains; owners |
//! | `PUT /org/sso` | enters or changes the provider (`issuer`, `clientId`, `clientSecret`); another issuer ends what the previous one let in |
//! | `DELETE /org/sso` | forgets the provider and ends what it let in; the domains stay |
//! | `POST /org/sso/test` | where the owner's browser goes to try the provider out |
//! | `GET /sso/callback` | where the provider sends them back; answers with a redirect to the settings |
//! | `POST /org/sso/domains` | enters a domain and gives the record that proves it |
//! | `POST /org/sso/domains/verify` | proves a domain by its record; the instance's administrator may vouch for it (`vouch`) |
//! | `DELETE /org/sso/domains/{domain}` | gives a domain up |
//!
//! Every route but the first is for an owner who signed in in the browser with a password (`sso::may_set_up`).

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::{session_hash, MaybeUser};
use hub_app::services::sso::{self, domains, Finished, ProviderInput, SETTINGS_PAGE};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::SsoSettings;
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/org/sso", get(settings).put(save).delete(remove))
        .route("/org/sso/test", post(test))
        .route("/org/sso/domains", post(add_domain))
        .route("/org/sso/domains/verify", post(verify_domain))
        .route("/org/sso/domains/{domain}", delete(remove_domain))
        .route("/sso/callback", get(callback))
}

async fn settings(State(app): State<App>, user: AuthUser) -> Reply<SsoSettings> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| sso::settings(app, connection, user.org))).await.map(Json)
}

async fn save(State(app): State<App>, user: AuthUser, Json(input): Json<ProviderInput>) -> Reply<SsoSettings> {
    app.run(move |app| sso::save(app, &user, &input)).await.map(Json)
}

async fn remove(State(app): State<App>, user: AuthUser) -> Reply<SsoSettings> {
    app.run(move |app| sso::remove(app, &user)).await.map(Json)
}

async fn test(State(app): State<App>, user: AuthUser, headers: HeaderMap) -> Reply<Value> {
    app.run(move |app| {
        sso::may_set_up(&user)?;
        let session = session_hash(&headers).ok_or_else(ApiError::unauthorized)?;

        sso::start_test(app, &user, &session)
    })
    .await
    .map(|url| Json(json!({ "url": url })))
}

/// The provider sends the owner's browser back here. Whatever happens, the browser goes on to the settings page
/// of this instance, never anywhere the request names, with a fixed code for what came of it.
async fn callback(State(app): State<App>, user: MaybeUser, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    let outcome: ApiResult<Option<Finished>> = app
        .run(move |app| {
            let Some((user, session)) = user.user.zip(session_hash(&headers)) else { return Ok(None) };

            sso::finish_test(app, &user, &session, &query).map(Some)
        })
        .await;
    let answer = match outcome {
        Ok(Some(Finished::Tested)) => "sso=tested",
        Ok(Some(Finished::Problem)) => "sso=problem",
        Ok(Some(Finished::NotStartedHere)) => "error=state",
        Ok(Some(Finished::OtherOrganization)) => "error=organization",
        Ok(None) => "error=signed-out",
        Err(_) => "error=failed",
    };

    (StatusCode::SEE_OTHER, [(header::LOCATION, format!("{SETTINGS_PAGE}?{answer}"))]).into_response()
}

#[derive(Deserialize)]
struct DomainInput {
    domain: String,
    #[serde(default)]
    vouch: bool,
}

async fn add_domain(State(app): State<App>, user: AuthUser, Json(input): Json<DomainInput>) -> Reply<SsoSettings> {
    changed(&app, user, move |app, user| domains::add(app, user, &input.domain)).await
}

async fn verify_domain(State(app): State<App>, user: AuthUser, Json(input): Json<DomainInput>) -> Reply<SsoSettings> {
    changed(&app, user, move |app, user| domains::verify(app, user, &input.domain, input.vouch)).await
}

async fn remove_domain(State(app): State<App>, user: AuthUser, Path(domain): Path<String>) -> Reply<SsoSettings> {
    changed(&app, user, move |app, user| domains::remove(app, user, &domain)).await
}

/// Does `work` and answers the settings as they are then.
async fn changed(app: &App, user: AuthUser, work: impl FnOnce(&App, &AuthUser) -> ApiResult<()> + Send + 'static) -> Reply<SsoSettings> {
    app.run(move |app| {
        work(app, &user)?;
        app.read(|connection| sso::settings(app, connection, user.org))
    })
    .await
    .map(Json)
}
