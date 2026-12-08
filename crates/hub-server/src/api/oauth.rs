//! The person's side of OAuth (TEAM-83, `docs/oauth.md`): the page an app sends them to shows what
//! asks and sends their answer, and Settings lists the apps they connected. The app's side is in
//! `crate::oauth`.

use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::EvenFrozen;
use hub_app::services::oauth;
use hub_app::{App, AuthUser};
use hub_core::{ConnectedApp, Id, OAuthConsent};
use serde_json::{json, Value};

use super::shared::{Reply, OK};
use crate::oauth::issuer;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/oauth/requests/{id}", get(show))
        .route("/oauth/requests/{id}/approve", post(approve))
        .route("/oauth/requests/{id}/decline", post(decline))
        .route("/me/apps", get(list))
        .route("/me/apps/{id}", delete(disconnect))
}

async fn show(State(app): State<App>, user: AuthUser, Path(id): Path<String>) -> Reply<OAuthConsent> {
    app.run(move |app| app.read(|connection| oauth::show(connection, &user, &id))).await.map(Json)
}

/// Not while the caller's organization is to be deleted (TEAM-63): the app would get tokens acting
/// in it, which `POST /api/me/tokens` does not make either. The answer is where the browser goes.
async fn approve(State(app): State<App>, user: AuthUser, Path(id): Path<String>) -> Reply<Value> {
    let redirect = app.run(move |app| app.db.write(|tx| oauth::approve(tx, &user, &id, &issuer(app)))).await?;

    Ok(Json(json!({ "redirect": redirect })))
}

/// Also while the caller's organization is to be deleted: saying no gives nobody access.
async fn decline(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<String>) -> Reply<Value> {
    let redirect = app.run(move |app| app.db.write(|tx| oauth::decline(tx, &user, &id, &issuer(app)))).await?;

    Ok(Json(json!({ "redirect": redirect })))
}

async fn list(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> Reply<Vec<ConnectedApp>> {
    app.run(move |app| app.read(|connection| oauth::connected_apps(connection, &user))).await.map(Json)
}

/// Also while the caller's organization is to be deleted, as revoking an API token is.
async fn disconnect(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.db.write(|tx| oauth::disconnect(tx, &user, id))).await?;

    Ok(OK)
}
