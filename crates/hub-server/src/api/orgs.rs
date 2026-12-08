//! The organization the caller acts in, the ones they belong to, switching a browser session
//! between them (TEAM-62), and founding a new one (TEAM-64).

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::auth::{self, Account};
use hub_app::client::ClientIp;
use hub_app::services::audit::{self, AuditQuery};
use hub_app::services::{orgs, signup, storage};
use hub_app::{ApiError, App, AuthUser};
use hub_core::{AuditPage, Id, MyOrganization, OrgStorage, Organization};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me/orgs", get(mine))
        .route("/org", get(current).patch(rename))
        .route("/org/storage", get(org_storage))
        .route("/org/audit", get(audit_log))
        .route("/session/org", post(switch))
        .route("/orgs", post(found))
}

#[derive(Deserialize)]
struct FoundRequest {
    #[serde(default)]
    name: String,
    /// Founding instead of waiting: the caller's requests to join that still wait are withdrawn.
    #[serde(default, rename = "withdrawRequests")]
    withdraw_requests: bool,
}

/// The caller founds an organization and becomes its owner; the browser session that asks acts
/// in it from now on, under the CSRF token the answer carries (`signup::found`). A newcomer in no
/// organization does this to get into one; so may a member, once.
async fn found(State(app): State<App>, caller: Account, client: ClientIp, headers: HeaderMap, Json(request): Json<FoundRequest>) -> Reply<Value> {
    let session = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    let founded = app.run(move |app| signup::found(app, &caller, &request.name, &client, session.as_deref(), request.withdraw_requests)).await?;

    Ok(Json(json!({ "organization": founded.organization, "csrf": founded.csrf })))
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

/// What the organization's files take against its quota (TEAM-63), for its owners.
async fn org_storage(State(app): State<App>, user: AuthUser) -> Reply<OrgStorage> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| storage::organization(connection, app, user.org))).await.map(Json)
}

/// The audit log of the organization the request acts in, newest first (`audit::list`): for its
/// owners and the instance's administrator acting in it. Another organization's is nobody's here.
async fn audit_log(State(app): State<App>, user: AuthUser, Query(query): Query<AuditQuery>) -> Reply<AuditPage> {
    if !user.is_owner() && !user.is_operator() {
        return Err(ApiError::forbidden("Only an owner of the organization or the administrator of this instance can read its audit log"));
    }

    app.run(move |app| app.read(|connection| audit::list(connection, user.org, &query))).await.map(Json)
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
