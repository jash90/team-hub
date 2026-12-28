//! Joining an organization with its code: the code its owners share, the requests people make
//! with it, and the owners' answers (`hub_app::services::joining`).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::Account;
use hub_app::client::ClientIp;
use hub_app::services::joining;
use hub_app::{ApiError, App, AuthUser};
use hub_core::{Id, JoinRequest, OrgRole, OwnJoinRequest};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/org/join-code", get(join_code).post(new_join_code))
        .route("/org/join", post(ask))
        .route("/org/join-requests", get(waiting))
        .route("/org/join-requests/{id}/approve", post(approve))
        .route("/org/join-requests/{id}/reject", post(reject))
        .route("/me/join-requests", get(own))
        .route("/me/join-requests/{id}", delete(withdraw))
}

/// The organization's code, for its owners to share as it is or as the link `/join#<code>`.
async fn join_code(State(app): State<App>, user: AuthUser) -> Reply<Value> {
    user.require_owner()?;
    let code = app.run(move |app| app.read(|connection| joining::join_code(connection, user.org))).await?;

    Ok(Json(json!({ "code": code })))
}

/// A new code; the old one, and every link with it, stops working.
async fn new_join_code(State(app): State<App>, user: AuthUser) -> Reply<Value> {
    user.require_owner()?;
    let code = app.run(move |app| app.db.write(|tx| joining::new_join_code(tx, &user.actor(), user.org))).await?;

    Ok(Json(json!({ "code": code })))
}

#[derive(Deserialize)]
struct AskRequest {
    #[serde(default)]
    code: String,
}

/// The caller asks to join the organization of a code. The answer is the same whatever the code
/// is (`joining::ask`); every try counts against the caller's account and address. A newcomer in
/// no organization yet asks too (TEAM-64): it is their way into one.
async fn ask(State(app): State<App>, user: Account, client: ClientIp, Json(request): Json<AskRequest>) -> Reply<Value> {
    joining::in_person(&user)?;
    app.join_limits.count(user.id(), &client)?;
    app.run(move |app| app.write(user.actor(), |tx| joining::ask(tx, &user, &request.code))).await?;

    Ok(OK)
}

/// The requests waiting in the caller's organization, for its owners.
async fn waiting(State(app): State<App>, user: AuthUser) -> Reply<Vec<JoinRequest>> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| joining::waiting(connection, user.org))).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApproveRequest {
    /// The role the person joins with; a member when it is left out (or `null`), as before there
    /// was a choice.
    #[serde(default)]
    role: Option<OrgRole>,
}

/// An owner says yes, with the role they choose. The body may be empty: a client that sends none,
/// or `{}`, makes the person a member.
async fn approve(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, body: Bytes) -> Reply<Value> {
    let request: ApproveRequest = if body.iter().all(u8::is_ascii_whitespace) {
        ApproveRequest { role: None }
    } else {
        serde_json::from_slice(&body).map_err(|_| ApiError::bad_request("The role is either owner or member"))?
    };

    decide(app, user, id, Some(request.role.unwrap_or(OrgRole::Member))).await
}

async fn reject(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    decide(app, user, id, None).await
}

async fn decide(app: App, user: AuthUser, id: Id, approve: Option<OrgRole>) -> Reply<Value> {
    user.require_owner()?;
    app.run(move |app| app.write(user.actor(), |tx| joining::decide(tx, &user, id, approve))).await?;

    Ok(OK)
}

/// The caller's own requests still waiting, a newcomer's too. A confined caller, who answers for
/// one organization alone, is told of none.
async fn own(State(app): State<App>, user: Account) -> Reply<Vec<OwnJoinRequest>> {
    if user.refuse_confined().is_err() {
        return Ok(Json(Vec::new()));
    }

    app.run(move |app| app.read(|connection| joining::own(connection, user.id()))).await.map(Json)
}

async fn withdraw(State(app): State<App>, user: Account, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| joining::withdraw(tx, &user, id))).await?;

    Ok(OK)
}
