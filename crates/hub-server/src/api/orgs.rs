//! The organization the caller acts in, the ones they belong to, switching a browser session
//! between them (TEAM-62), founding a new one (TEAM-64), and the archive of its data that its
//! owners download (TEAM-63).

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use hub_app::auth::{self, Account, EvenFrozen};
use hub_app::client::ClientIp;
use hub_app::services::audit::{self, AuditQuery};
use hub_app::services::{exports, org_deletion, orgs, signup, storage};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{AuditPage, Id, MyOrganization, OrgDeletion, OrgExport, OrgStorage, Organization};
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me/orgs", get(mine))
        .route("/org", get(current).patch(rename))
        .route("/org/storage", get(org_storage))
        .route("/org/audit", get(audit_log))
        .route("/org/export", get(latest_export).post(start_export))
        .route("/org/export/{id}/download", get(download_export))
        .route("/org/deletion", post(request_deletion).delete(cancel_deletion))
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
/// organization does this to get into one; so may a member, once; and the instance's administrator,
/// for somebody else to run it, as often as they need to, also while nobody may register.
async fn found(State(app): State<App>, caller: Account, client: ClientIp, headers: HeaderMap, Json(request): Json<FoundRequest>) -> Reply<Value> {
    let session = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    let founded = app.run(move |app| signup::found(app, &caller, &request.name, &client, session.as_deref(), request.withdraw_requests)).await?;

    Ok(Json(json!({ "organization": founded.organization, "csrf": founded.csrf })))
}

/// The organizations the caller is an active member of, with their role in each (`orgs::memberships`).
async fn mine(State(app): State<App>, user: AuthUser) -> Reply<Vec<MyOrganization>> {
    app.run(move |app| app.read(|connection| orgs::memberships(connection, &user))).await.map(Json)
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

/// Its owners ask for an archive of the organization's data and files (TEAM-63). It is made in the
/// background; the answer is the archive as it starts. Refused (409) while one is being made, and
/// (423) while the organization is to be deleted, but not while it is suspended (TEAM-178).
async fn start_export(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> Reply<OrgExport> {
    app.run(move |app| {
        let export = exports::request(app, &user)?;
        exports::spawn(app, export.id);

        Ok(export)
    })
    .await
    .map(Json)
}

/// The organization's newest archive, being made, ready or failed, or none; for its owners.
async fn latest_export(State(app): State<App>, user: AuthUser) -> Reply<Option<OrgExport>> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| exports::latest(connection, user.org, Utc::now()))).await.map(Json)
}

/// Streams a ready archive to an owner of its organization, for seven days after it was made.
async fn download_export(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, request: Request) -> ApiResult<Response> {
    let (file, name) = app.run(move |app| app.read(|connection| exports::download(app, connection, &user, id, Utc::now()))).await?;
    // `ServeFile` streams from disk and answers `Range`, so a broken download can go on.
    let answer = ServeFile::new(&file).oneshot(request).await.map_err(|error| ApiError::internal(format!("export: {error}")))?;

    if answer.status() == StatusCode::NOT_FOUND {
        return Err(ApiError::not_found("Export"));
    }

    let mut answer = answer.map(Body::new).into_response();
    let disposition = format!("attachment; filename=\"{name}\"");
    let headers = answer.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    headers.insert(CONTENT_DISPOSITION, HeaderValue::from_str(&disposition).map_err(|_| ApiError::internal("the name of an archive is not a header value"))?);
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));

    Ok(answer)
}

#[derive(Deserialize)]
struct DeletionRequest {
    /// The organization's name, as the owner typed it.
    #[serde(default)]
    confirm: String,
}

/// An owner asks to delete the organization with everything in it (`org_deletion::request`): it is
/// frozen for a week, during which any owner can take the request back, and then deleted. The owners
/// of a suspended organization may ask too (TEAM-178).
async fn request_deletion(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(request): Json<DeletionRequest>) -> Reply<OrgDeletion> {
    user.require_owner()?;
    app.run(move |app| app.write(user.actor(), |tx| org_deletion::request(tx, &user, &request.confirm, chrono::Utc::now()))).await.map(Json)
}

/// An owner takes the request to delete the organization back, while it waits: what the frozen
/// organization still takes.
async fn cancel_deletion(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> Reply<Organization> {
    user.require_owner()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            org_deletion::cancel(tx, &user)?;
            orgs::organization(tx, user.org)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchRequest {
    org_id: Id,
}

/// The browser session that asks acts in another organization of the caller's from now on, under
/// the CSRF token the answer carries (`orgs::switch`). The person's other sessions stay where they
/// are; a tab of this browser still showing the old organization is told to load again (`X-Org`).
///
/// A session in an organization that is to be deleted switches away from it too (TEAM-63), and one in none goes into
/// an organization that lets its person in with a password by now.
async fn switch(State(app): State<App>, user: Account, headers: HeaderMap, Json(request): Json<SwitchRequest>) -> Reply<Value> {
    let session = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    let csrf = app.run(move |app| app.db.write(|tx| orgs::switch(app, tx, &user, request.org_id, session.as_deref()))).await?;

    Ok(Json(json!({ "csrf": csrf })))
}
