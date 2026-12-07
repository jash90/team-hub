//! Invitations to people whose accounts are already here, which an organization's owners send,
//! and the settings of e-mail, which are the instance's and its administrator's.

use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::services::invitations::{self, InvitationInput};
use hub_app::services::mail::{self, MailPatch};
use hub_app::services::orgs;
use hub_app::services::users;
use hub_app::{ApiResult, App, AuthUser};
use hub_core::{Id, Invitation, InvitationOffer, MailSettings, PersonAccess};
use serde::Deserialize;
use serde_json::{json, Value};

use super::session::signed_in;
use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/mail", get(mail_settings).put(save_mail_settings))
        .route("/admin/mail/test", post(test_mail))
        .route("/admin/mail/suppressed/{email}", delete(lift_suppression))
        .route("/admin/access", get(list_access))
        .route("/invitations/ready", get(invitations_ready))
        .route("/users/{id}/invitation", post(invite).delete(withdraw))
        .route("/users/{id}/password-link", post(password_link))
        .route("/invitations/offer", post(offer))
        .route("/invitations/accept", post(accept))
}

async fn mail_settings(State(app): State<App>, user: AuthUser) -> Reply<MailSettings> {
    user.require_operator()?;
    app.run(|app| app.read(|connection| mail::settings(app, connection))).await.map(Json)
}

async fn save_mail_settings(State(app): State<App>, user: AuthUser, Json(patch): Json<MailPatch>) -> Reply<MailSettings> {
    user.require_operator()?;
    app.run(move |app| app.db.write(|tx| mail::save_settings(app, tx, &patch))).await.map(Json)
}

async fn lift_suppression(State(app): State<App>, user: AuthUser, Path(email): Path<String>) -> Reply<MailSettings> {
    user.require_operator()?;
    app.run(move |app| {
        app.db.write(|tx| mail::lift_suppression(tx, &email))?;
        app.read(|connection| mail::settings(app, connection))
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct TestRequest {
    #[serde(default)]
    language: String,
}

/// Goes to the caller's own address, so it cannot be used to write to others.
async fn test_mail(State(app): State<App>, user: AuthUser, Json(request): Json<TestRequest>) -> Reply<Value> {
    user.require_operator()?;
    app.run(move |app| mail::send_test(app, &user.email, &request.language)).await?;

    Ok(OK)
}

/// Whether invitations can go out, for an organization's owners: the rest of the mail settings
/// are the instance's.
async fn invitations_ready(State(app): State<App>, user: AuthUser) -> Reply<Value> {
    user.require_owner()?;
    let ready = app.run(|app| app.read(|connection| mail::settings(app, connection))).await?.ready;

    Ok(Json(json!({ "ready": ready })))
}

async fn list_access(State(app): State<App>, user: AuthUser) -> Reply<Vec<PersonAccess>> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| invitations::list_access(connection, user.org))).await.map(Json)
}

async fn invite(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<InvitationInput>) -> Reply<Invitation> {
    user.require_owner()?;
    app.run(move |app| invitations::invite(app, &user, id, &input)).await.map(Json)
}

#[derive(Deserialize)]
struct LinkRequest {
    #[serde(default)]
    language: String,
}

/// Mails a link to set a new password to the person's own address; the response does not carry it.
async fn password_link(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<LinkRequest>) -> Reply<Invitation> {
    user.require_owner()?;
    app.run(move |app| invitations::password_link(app, &user, id, &request.language)).await.map(Json)
}

async fn withdraw(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    user.require_owner()?;
    app.run(move |app| {
        app.db.write(|tx| {
            orgs::require_member(tx, user.org, id)?;
            invitations::forget(tx, id)
        })
    })
    .await?;

    Ok(OK)
}

#[derive(Deserialize)]
struct OfferRequest {
    token: String,
}

async fn offer(State(app): State<App>, Json(request): Json<OfferRequest>) -> Reply<InvitationOffer> {
    app.run(move |app| app.read(|connection| invitations::offer(connection, &request.token))).await.map(Json)
}

#[derive(Deserialize)]
struct AcceptRequest {
    token: String,
    password: String,
}

async fn accept(State(app): State<App>, Json(request): Json<AcceptRequest>) -> ApiResult<Response> {
    let (user, session) = app
        .run(move |app| {
            app.db.write(|tx| {
                let (id, session) = invitations::accept(tx, &request.token, &request.password)?;

                Ok((users::get_user(tx, id)?, session))
            })
        })
        .await?;

    Ok(signed_in(&app, user, session))
}
