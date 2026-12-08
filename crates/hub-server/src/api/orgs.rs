//! The organization the caller acts in, the ones they belong to, and switching a browser session
//! between them (TEAM-62).

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::auth;
use hub_app::services::orgs;
use hub_app::{App, AuthUser};
use hub_core::{Id, MyOrganization, Organization};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me/orgs", get(mine))
        .route("/org", get(current).patch(rename))
        .route("/session/org", post(switch))
}

/// The organizations the caller is an active member of, with their role in each.
async fn mine(State(app): State<App>, user: AuthUser) -> Reply<Vec<MyOrganization>> {
    app.run(move |app| app.read(|connection| orgs::memberships(connection, user.id))).await.map(Json)
}

/// The organization the request acts in.
async fn current(State(app): State<App>, user: AuthUser) -> Reply<Organization> {
    app.run(move |app| app.read(|connection| orgs::organization(connection, user.org))).await.map(Json)
}

#[derive(Deserialize)]
struct RenameRequest {
    #[serde(default)]
    name: String,
}

/// Its owners rename the organization.
async fn rename(State(app): State<App>, user: AuthUser, Json(request): Json<RenameRequest>) -> Reply<Organization> {
    user.require_owner()?;
    app.run(move |app| app.write(user.actor(), |tx| orgs::rename(tx, user.org, &request.name))).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchRequest {
    org_id: Id,
}

/// The browser session that asks acts in another organization of the caller's from now on, under
/// the CSRF token the answer carries (`orgs::switch`). The person's other sessions stay where they
/// are; a tab of this browser still showing the old organization is told to load again (`X-Org`).
async fn switch(State(app): State<App>, user: AuthUser, headers: HeaderMap, Json(request): Json<SwitchRequest>) -> Reply<Value> {
    let session = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    let csrf = app.run(move |app| app.db.write(|tx| orgs::switch(tx, &user, request.org_id, session.as_deref()))).await?;

    Ok(Json(json!({ "csrf": csrf })))
}
