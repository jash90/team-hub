//! Invitations into an organization, which its owners send to its people or to an address and
//! the invited accept, links to set a new password, and the settings of e-mail, which are the
//! instance's and its administrator's.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::{self, Account, EvenFrozen, MaybeUser};
use hub_app::client::ClientIp;
use hub_app::services::invitations::{self, Accepted, AddressInput, Delivery, InvitationInput};
use hub_app::services::mail::{self, MailPatch};
use hub_app::services::{orgs, signup};
use hub_app::services::users;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::{Id, Invitation, InvitationOffer, MailSettings, PendingInvitation, PersonAccess, ReceivedInvitation};
use serde::Deserialize;
use serde_json::{json, Value};

use super::session::signed_in;
use super::shared::{Reply, OK};

/// The least time inviting an address takes. Making an account for a new address takes a little longer
/// than finding the one an address has, and an owner could time it.
pub(super) const INVITING_TAKES: Duration = Duration::from_millis(50);

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/mail", get(mail_settings).put(save_mail_settings))
        .route("/admin/mail/test", post(test_mail))
        .route("/admin/mail/suppressed/{email}", delete(lift_suppression))
        .route("/admin/access", get(list_access))
        .route("/invitations/ready", get(invitations_ready))
        .route("/invitations", get(list_pending).post(invite_address))
        .route("/invitations/pending/{email}", delete(withdraw_pending))
        .route("/me/invitations", get(received))
        .route("/me/invitations/{org_id}/accept", post(accept_received))
        .route("/me/invitations/{org_id}", delete(decline_received))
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
    app.run(move |app| mail::save_settings(app, &patch)).await.map(Json)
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
/// are the instance's. `invitesOnly`: the caller adds new people only by invitation, typing no
/// password for them (`signup::invites_only`), as adding one (`POST /users`) holds them to.
async fn invitations_ready(State(app): State<App>, user: AuthUser) -> Reply<Value> {
    user.require_owner()?;
    let (ready, invites_only) = app
        .run(move |app| app.read(|connection| Ok((mail::ready(connection)?, signup::invites_only(connection, &user)?))))
        .await?;

    Ok(Json(json!({ "ready": ready, "invitesOnly": invites_only })))
}

async fn list_access(State(app): State<App>, user: AuthUser) -> Reply<Vec<PersonAccess>> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| invitations::list_access(connection, user.org))).await.map(Json)
}

async fn invite(State(app): State<App>, user: AuthUser, client: ClientIp, Path(id): Path<Id>, Json(input): Json<InvitationInput>) -> Reply<Invitation> {
    user.require_owner()?;
    app.run(move |app| invitations::invite(app, &user, id, &input, &client)).await.map(Json)
}

#[derive(Deserialize)]
struct LinkRequest {
    #[serde(default)]
    language: String,
}

/// Mails a link to set a new password to the person's own address; the response does not carry it.
async fn password_link(State(app): State<App>, user: AuthUser, client: ClientIp, Path(id): Path<Id>, Json(request): Json<LinkRequest>) -> Reply<Invitation> {
    user.require_owner()?;
    app.run(move |app| invitations::password_link(app, &user, id, &request.language, &client)).await.map(Json)
}

/// Withdraws what the caller's organization sent one of its people: its invitation, or a link to
/// set a new password one of its owners sent.
async fn withdraw(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    user.require_owner()?;
    app.run(move |app| {
        app.db.write(|tx| {
            orgs::require_member(tx, user.org, id)?;
            invitations::withdraw(tx, &user.actor(), user.org, id)
        })
    })
    .await?;

    Ok(OK)
}

/// The invitations the caller's organization sent to addresses, for its owners alone.
async fn list_pending(State(app): State<App>, user: AuthUser) -> Reply<Vec<PendingInvitation>> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| invitations::pending(connection, user.org))).await.map(Json)
}

/// An owner invites an address into their organization; the answer is the same whoever the
/// address belongs to (`invitations::invite_address`). Sent again, the link sent before stops working.
/// While the instance sends no mail, the answer carries the link for the owner to hand over. It comes
/// after the same time for every address too (`INVITING_TAKES`).
async fn invite_address(State(app): State<App>, user: AuthUser, client: ClientIp, Json(input): Json<AddressInput>) -> Reply<Value> {
    user.require_owner()?;
    let earliest = tokio::time::Instant::now() + INVITING_TAKES;
    let answer = app.run(move |app| invited(invitations::invite_address(app, &user, &input, None, Delivery::Mail, &client)?)).await;
    tokio::time::sleep_until(earliest).await;

    answer.map(Json)
}

/// The invitation an owner made, with its `link` when no letter carried it (`invitations::invite_address`).
pub(super) fn invited((pending, link): (PendingInvitation, Option<String>)) -> ApiResult<Value> {
    let mut answer = serde_json::to_value(pending)?;

    if let (Some(link), Some(fields)) = (link, answer.as_object_mut()) {
        fields.insert("link".to_string(), Value::String(link));
    }

    Ok(answer)
}

async fn withdraw_pending(State(app): State<App>, user: AuthUser, Path(email): Path<String>) -> Reply<Value> {
    user.require_owner()?;
    app.run(move |app| app.db.write(|tx| invitations::withdraw_pending(tx, &user.actor(), user.org, &email))).await?;

    Ok(OK)
}

/// The caller's own invitations into other organizations. A confined caller, who answers none of
/// them, is told of none.
async fn received(State(app): State<App>, user: AuthUser) -> Reply<Vec<ReceivedInvitation>> {
    if user.confined {
        return Ok(Json(Vec::new()));
    }

    app.run(move |app| app.read(|connection| invitations::received(connection, user.id))).await.map(Json)
}

/// The caller accepts an invitation: they join the organization, and the browser session that
/// accepted acts in it from now on, under the CSRF token the answer carries. Only in the browser,
/// and only one sent to an address the account has proven (`invitations::accept_received`).
/// Taken from an organization that is to be deleted too (TEAM-63): the invitation is another one's.
async fn accept_received(State(app): State<App>, EvenFrozen(user): EvenFrozen, headers: HeaderMap, Path(org_id): Path<Id>) -> Reply<Value> {
    let session = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    let csrf = app
        .run(move |app| {
            app.write(user.actor(), |tx| {
                let csrf = invitations::accept_received(tx, &user, org_id, session.as_deref())?;

                Ok(csrf)
            })
        })
        .await?;

    Ok(Json(json!({ "csrf": csrf })))
}

async fn decline_received(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(org_id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.db.write(|tx| invitations::decline_received(tx, &user, org_id))).await?;

    Ok(OK)
}

#[derive(Deserialize)]
struct OfferRequest {
    token: String,
}

/// Whom a link is for. A page whose session has gone stale reads it all the same, as somebody
/// signed out.
async fn offer(State(app): State<App>, caller: Result<MaybeUser, ApiError>, Json(request): Json<OfferRequest>) -> Reply<InvitationOffer> {
    let caller = caller.ok().and_then(|caller| caller.user.map(|user| user.id).or(caller.newcomer.map(|newcomer| newcomer.id)));

    app.run(move |app| app.read(|connection| invitations::offer(connection, &request.token, caller))).await.map(Json)
}

#[derive(Deserialize)]
struct AcceptRequest {
    token: String,
    /// Needed when answering sets the account's password; an account that can sign in accepts
    /// with its session instead.
    #[serde(default)]
    password: String,
    /// The person accepts the terms of whoever runs the instance; needed while it has any and the
    /// invitation sets the account's password.
    #[serde(default, rename = "acceptTerms")]
    accept_terms: bool,
}

async fn accept(State(app): State<App>, caller: MaybeUser, headers: HeaderMap, Json(request): Json<AcceptRequest>) -> ApiResult<Response> {
    let session = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    // A newcomer in no organization yet accepts with their session too.
    let caller = caller.user.map(Account::Member).or(caller.newcomer.map(Account::Newcomer));
    // Whoever answers without a session is nobody yet: the link speaks for them.
    let actor = caller.as_ref().map_or_else(|| Actor::system("Invitation"), Account::actor);
    let AcceptRequest { token, password, accept_terms } = request;
    let accepted = app
        .run(move |app| {
            app.write(actor, |tx| match invitations::accept(tx, &token, &password, accept_terms, caller.as_ref(), session.as_deref())? {
                Accepted::SignedIn(id, session) => Ok((users::get_user(tx, id)?, Some(session), None)),
                Accepted::Joined { user_id, csrf } => Ok((users::get_user(tx, user_id)?, None, csrf)),
            })
        })
        .await?;

    Ok(match accepted {
        (user, Some(session), _) => signed_in(&app, user, session),
        (user, None, csrf) => Json(json!({ "user": user, "csrf": csrf })).into_response(),
    })
}
