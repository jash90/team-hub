//! Signing in and out, the first-run setup, registration and confirming an address, asking for a
//! new password, and the caller's API tokens.

use axum::extract::{Path, State};
use axum::http::header::SET_COOKIE;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::{self, Account, EvenFrozen, MaybeUser};
use hub_app::client::ClientIp;
use hub_app::services::orgs::{self, OrgRole, FIRST_ORG};
use hub_app::services::signup::{self, Registered, Registration};
use hub_app::services::users::NewUser;
use hub_app::services::{invitations, joining, limits, mail, membership, notifications, projects, sso, storage, users};
use hub_app::{seed, Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::{ApiToken, Bootstrap, DemoLanguage, Id, Legal, Lobby, NamedOrganization, Role, User};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::{Reply, OK};
use crate::{landing, web_build};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/bootstrap", get(bootstrap))
        .route("/setup", post(setup))
        .route("/register", post(register))
        .route("/confirm-address", post(confirm_address))
        .route("/me/confirm-address", post(request_confirmation))
        .route("/password-reset", post(request_password_reset))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/me/tokens", get(list_tokens).post(create_token))
        .route("/me/tokens/{id}", delete(delete_token))
}

async fn bootstrap(State(app): State<App>, caller: MaybeUser) -> Reply<Bootstrap> {
    app.run(move |app| {
        app.read(|connection| {
            // With their role in the organization the session acts in.
            let user = caller.user.as_ref().map(|user| users::get_member(connection, user.org, user.id)).transpose()?;
            let signed_in = caller.user.as_ref();

            let setup_required = users::setup_required(connection)?;
            // An account in no organization yet sees nothing of any: only itself, its requests
            // to join, and what it still has to do before founding or joining one.
            let lobby = caller
                .newcomer
                .as_ref()
                .map(|newcomer| -> ApiResult<Lobby> {
                    let can_found = signup::can_found(app, connection, newcomer.id, false)?;
                    let company_only = sso::required::closed_to(app, connection, newcomer.id, None)?;
                    let opens = sso::required::open_org(app, connection, newcomer.id)?;
                    // Somebody new says yes with the link in the letter; whoever is in an organization reads them in
                    // the profile, which this session has none of.
                    let is_new = membership::is_newcomer(connection, newcomer.id)?;

                    Ok(Lobby {
                        user: users::get_user(connection, newcomer.id)?,
                        needs_confirmation: signup::needs_confirmation(connection, newcomer.id)?,
                        pending_join: is_new && signup::has_pending_join(connection, newcomer.id)?,
                        can_found,
                        org_quota_bytes: can_found.then(|| storage::default_quota(connection, &app.config)).transpose()?,
                        join_requests: joining::own(connection, newcomer.id)?,
                        declined_requests: joining::declined(connection, newcomer.id)?,
                        company_only,
                        opens: opens.map(|org_id| orgs::organization(connection, org_id)).transpose()?.map(|org| NamedOrganization { id: org.id, name: org.name }),
                        invitations: if is_new { Vec::new() } else { invitations::received(connection, newcomer.id)? },
                    })
                })
                .transpose()?;
            let member_founds = signed_in.filter(|user| !user.confined).map(|user| signup::can_found(app, connection, user.id, user.is_operator())).transpose()?.unwrap_or(false);

            Ok(Bootstrap {
                setup_required,
                setup_token_required: setup_required && app.config.setup_token.is_some(),
                landing_shown: if setup_required { landing::whatever_registration(&app.config) } else { None },
                registration_open: limits::registration(connection, &app.config)? && !setup_required,
                mail_ready: mail::ready(connection)?,
                legal: Legal {
                    terms: app.config.legal.terms.is_some(),
                    privacy: app.config.legal.privacy.is_some(),
                    contact: app.config.contact.clone(),
                },
                csrf: caller.csrf.clone(),
                users: signed_in.map(|user| users::list_users(connection, user.org)).transpose()?.unwrap_or_default(),
                former_users: signed_in.map(|user| users::former_members(connection, user.org)).transpose()?.unwrap_or_default(),
                projects: signed_in.map(|user| projects::list_projects(connection, user)).transpose()?.unwrap_or_default(),
                modules: signed_in.map(|user| app.module_infos_in(connection, user.org)).transpose()?.unwrap_or_default(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                web_build: web_build::served(&app.config.web_dir),
                unread_notifications: signed_in.map(|user| notifications::unread_count(connection, user)).transpose()?.unwrap_or(0),
                org: signed_in.map(|user| orgs::organization(connection, user.org)).transpose()?,
                orgs: signed_in.map(|user| orgs::memberships(connection, user)).transpose()?.unwrap_or_default(),
                // Before `lobby` goes: a newcomer is signed in too.
                sso: (if signed_in.is_some() { app.config.sso } else { lobby.is_none() && !setup_required && sso::offered(app, connection)? }).then_some(true),
                lobby,
                new_org_quota_bytes: member_founds.then(|| storage::default_quota(connection, &app.config)).transpose()?,
                user,
            })
        })
    })
    .await
    .map(Json)
}

pub(super) fn signed_in(app: &App, user: User, session: auth::Session) -> Response {
    let secure = app.config.base_url.starts_with("https://");

    ([(SET_COOKIE, auth::session_cookie(&session.token, secure))], Json(json!({ "user": user, "csrf": session.csrf }))).into_response()
}

#[derive(Deserialize)]
struct SetupRequest {
    name: String,
    email: String,
    password: String,
    #[serde(default)]
    demo: bool,
    /// The language of the example data: "en" or "pl".
    #[serde(default, rename = "demoLanguage")]
    demo_language: Option<String>,
    #[serde(default, rename = "setupToken")]
    setup_token: String,
    /// The name of the first organization; without it, the one every instance starts with stays.
    #[serde(default)]
    organization: Option<String>,
    /// Whom the instance is for: others too, who may register, or only the people somebody lets in.
    /// Without it, registration is what the environment says.
    #[serde(default, rename = "openToOthers")]
    open_to_others: Option<bool>,
}

/// The language the example data is written in. A request that does not say gets Polish,
/// which is what the demo was before it had a second language.
fn demo_language(code: Option<&str>) -> ApiResult<DemoLanguage> {
    match code {
        None => Ok(DemoLanguage::Pl),
        Some(code) => DemoLanguage::parse(code).ok_or_else(|| ApiError::bad_request("The example data comes in English (en) or Polish (pl)")),
    }
}

/// Creates the first account: the administrator of the instance, and the owner of its first
/// organization, which it may name. It may also say whether the instance is open to others, which
/// is kept as the registration of Settings → Limits (`limits::answer_registration`). Works exactly
/// once, and a refusal keeps nothing of the request.
async fn setup(State(app): State<App>, Json(request): Json<SetupRequest>) -> ApiResult<Response> {
    let language = demo_language(request.demo_language.as_deref())?;
    let (user, session) = app
        .run(move |app| {
            let user = app.write(Actor::default(), |tx| {
                if !users::setup_required(tx)? {
                    return Err(ApiError::conflict("This instance is already set up"));
                }

                // Compared by digest, so that the time it takes says nothing about the token.
                if app.config.setup_token.as_deref().is_some_and(|wanted| auth::digest(wanted) != auth::digest(request.setup_token.trim())) {
                    return Err(ApiError::forbidden("The setup token is not right"));
                }

                if let Some(name) = &request.organization {
                    orgs::name_first(tx, name)?;
                }

                if let Some(open) = request.open_to_others {
                    limits::answer_registration(tx, &app.config, open)?;
                }

                let new = NewUser {
                    name: request.name,
                    email: request.email,
                    password: Some(request.password),
                    role: Some(Role::Admin),
                };

                users::create_user(tx, FIRST_ORG, OrgRole::Owner, &new)
            })?;

            if request.demo {
                seed::seed_demo(app, user.id, language)?;
            }

            let session = app.db.write(|tx| auth::create_session(app, tx, user.id))?;

            Ok((user, session))
        })
        .await?;

    Ok(signed_in(&app, user, session))
}

#[derive(Deserialize)]
struct RegisterRequest {
    name: String,
    email: String,
    password: String,
    /// The language of the mail registering sends: "pl", or English.
    #[serde(default)]
    language: String,
    /// The code, or the link, of an organization to ask to join once the account is ready.
    #[serde(default, rename = "joinCode")]
    join_code: String,
    /// The person accepts the terms of whoever runs the instance; needed while it has any.
    #[serde(default, rename = "acceptTerms")]
    accept_terms: bool,
}

/// Anybody creates an account of their own, in no organization until they found one or are let
/// into one (`signup::register`). Only where the operator has opened registration
/// (`TEAM_HUB_REGISTRATION`), and once the instance has its administrator: before that, the first
/// account comes from the setup. Without mail the account is signed in at once; with mail the
/// answer is `{ "confirmationSent": true }` whether the address had an account or not, and nobody
/// is signed in.
///
/// With `joinCode`, the request to join that organization goes out by itself once the new account
/// may ask (`signup::ask_pending`): at once without mail, otherwise when its address is confirmed.
/// The answer is the same with a code or without, and whatever the code is.
///
/// While the instance has terms, nobody registers without `acceptTerms` (`signup::check_terms`).
async fn register(State(app): State<App>, client: ClientIp, Json(request): Json<RegisterRequest>) -> ApiResult<Response> {
    if !app.read(|connection| limits::registration(connection, &app.config))? {
        return Err(ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            "registration_closed",
            "This instance does not take new accounts; ask an administrator for an invitation",
        ));
    }

    // Before the attempt is counted and before the address is looked at: the refusal takes nothing
    // from what the caller may still try, and says nothing about who has an account.
    signup::check_terms(&app, request.accept_terms)?;
    app.signup_limits.count_registration(&client)?;

    // An account somebody added or imported without a password keeps its address: it is claimed
    // through an invitation, and here it is taken like any other.
    let registration = Registration {
        name: request.name,
        email: request.email,
        password: request.password,
        language: request.language,
        join_code: request.join_code,
    };

    match app.run(move |app| signup::register(app, &registration)).await? {
        Registered::SignedIn(user, session) => Ok(signed_in(&app, user, session)),
        Registered::Mailed => Ok(Json(json!({ "confirmationSent": true })).into_response()),
    }
}

#[derive(Deserialize)]
struct ConfirmRequest {
    #[serde(default)]
    token: String,
}

/// The caller confirms their address with the link mailed to it (`signup::confirm`): signed in
/// to the account it was made for, a newcomer or a member. The link signs nobody in.
///
/// A request to join they asked for while registering goes out now (`signup::ask_pending`):
/// `joinAsked` says that one was waiting, not whether its code is anybody's.
async fn confirm_address(State(app): State<App>, caller: Account, Json(request): Json<ConfirmRequest>) -> Reply<Value> {
    let asked = app
        .run(move |app| {
            app.db.write(|tx| signup::confirm(tx, &request.token, caller.id()))?;

            signup::ask_pending(app, &caller)
        })
        .await?;

    Ok(Json(json!({ "confirmed": true, "joinAsked": asked })))
}

#[derive(Deserialize)]
struct LanguageRequest {
    #[serde(default)]
    language: String,
}

/// Mails the caller a new link to confirm their address; `{ "sent": false }` when there is nothing
/// to confirm (`signup::request_confirmation`).
async fn request_confirmation(State(app): State<App>, caller: Account, client: ClientIp, Json(request): Json<LanguageRequest>) -> Reply<Value> {
    let sent = app.run(move |app| signup::request_confirmation(app, caller.id(), &request.language, &client)).await?;

    Ok(Json(json!({ "sent": sent })))
}

#[derive(Deserialize)]
struct PasswordResetRequest {
    email: String,
    /// The language of the mail: "pl", or English.
    #[serde(default)]
    language: String,
}

/// Somebody who forgot their password asks for a way back in, with the address of their account
/// (`invitations::forgotten_password`). The answer is the same whoever the address belongs to, or
/// nobody, and it does not wait for the lookup or the mail, so its time tells nothing either. A
/// session is not asked for, nor in the way when the browser still holds one that has ended.
///
/// Without mail nothing could reach the person: refused, and whoever runs the server prints them a
/// link (`team-hub reset-password`).
async fn request_password_reset(State(app): State<App>, client: ClientIp, Json(request): Json<PasswordResetRequest>) -> Reply<Value> {
    if !app.read(mail::ready)? {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "no_mail",
            "This instance sends no e-mail; ask whoever runs the server for a link to set a new password",
        ));
    }

    let email = users::clean_email(&request.email)?;
    app.signup_limits.count_password_reset(&client)?;

    tokio::task::spawn_blocking(move || {
        if let Err(error) = invitations::forgotten_password(&app, &email, &request.language) {
            tracing::warn!("a mail about a new password did not go out: {}", error.for_log());
        }
    });

    Ok(OK)
}

#[derive(Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
    /// Where every organization of theirs lets its members in only with a company account, the person asks for a
    /// session of their own account alone. Without it they are refused with `sso_required`.
    #[serde(default, rename = "ownAccount")]
    own_account: bool,
}

async fn login(State(app): State<App>, client: ClientIp, Json(request): Json<LoginRequest>) -> ApiResult<Response> {
    let (user, session) = app.run(move |app| users::login(app, &request.email, &request.password, request.own_account, &client)).await?;

    Ok(signed_in(&app, user, session))
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(token) = auth::cookie_value(&headers, auth::SESSION_COOKIE) {
        app.run(move |app| app.db.write(|tx| auth::destroy_session(tx, &token))).await?;
    }

    Ok(([(SET_COOKIE, auth::clear_session_cookie())], OK).into_response())
}

async fn list_tokens(State(app): State<App>, user: AuthUser) -> Reply<Vec<ApiToken>> {
    app.run(move |app| app.read(|connection| users::list_tokens(connection, &user))).await.map(Json)
}

#[derive(Deserialize)]
struct NameRequest {
    name: String,
}

async fn create_token(State(app): State<App>, user: AuthUser, Json(request): Json<NameRequest>) -> Reply<Value> {
    let token = app.run(move |app| app.db.write(|tx| users::create_token_let_in(tx, user.id, user.org, &request.name, user.confined))).await?;

    Ok(Json(json!({ "token": token })))
}

/// Revoking a token takes access away, which an organization that is to be deleted allows too (TEAM-63).
async fn delete_token(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.db.write(|tx| users::delete_token(tx, &user, id))).await?;

    Ok(OK)
}
