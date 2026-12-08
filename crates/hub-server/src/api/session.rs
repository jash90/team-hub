//! Signing in and out, the first-run setup, registration, and the caller's API tokens.

use axum::extract::{Path, State};
use axum::http::header::SET_COOKIE;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::{self, MaybeUser};
use hub_app::client::ClientIp;
use hub_app::services::orgs::{self, OrgRole, FIRST_ORG};
use hub_app::services::users::NewUser;
use hub_app::services::{notifications, projects, users};
use hub_app::{seed, ApiError, ApiResult, App, AuthUser};
use hub_core::{ApiToken, Bootstrap, DemoLanguage, Id, Role, User};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/bootstrap", get(bootstrap))
        .route("/setup", post(setup))
        .route("/register", post(register))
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

            Ok(Bootstrap {
                setup_required,
                setup_token_required: setup_required && app.config.setup_token.is_some(),
                registration_open: app.config.registration && !setup_required,
                csrf: caller.csrf.clone(),
                users: signed_in.map(|user| users::list_users(connection, user.org)).transpose()?.unwrap_or_default(),
                former_users: signed_in.map(|user| users::former_members(connection, user.org)).transpose()?.unwrap_or_default(),
                projects: signed_in.map(|user| projects::list_projects(connection, user)).transpose()?.unwrap_or_default(),
                modules: if signed_in.is_some() { app.module_infos() } else { Vec::new() },
                version: env!("CARGO_PKG_VERSION").to_string(),
                unread_notifications: signed_in.map(|user| notifications::unread_count(connection, user)).transpose()?.unwrap_or(0),
                org: signed_in.map(|user| orgs::organization(connection, user.org)).transpose()?,
                orgs: signed_in.map(|user| orgs::memberships(connection, user.id)).transpose()?.unwrap_or_default(),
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
/// organization. Works exactly once.
async fn setup(State(app): State<App>, Json(request): Json<SetupRequest>) -> ApiResult<Response> {
    let language = demo_language(request.demo_language.as_deref())?;
    let (user, session) = app
        .run(move |app| {
            let user = app.db.write(|tx| {
                if !users::setup_required(tx)? {
                    return Err(ApiError::conflict("This instance is already set up"));
                }

                // Compared by digest, so that the time it takes says nothing about the token.
                if app.config.setup_token.as_deref().is_some_and(|wanted| auth::digest(wanted) != auth::digest(request.setup_token.trim())) {
                    return Err(ApiError::forbidden("The setup token is not right"));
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

            let session = app.db.write(|tx| auth::create_session(tx, user.id))?;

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
}

/// Anybody creates an account of their own, a member, and is signed in to it. Only where the
/// operator has opened registration (`TEAM_HUB_REGISTRATION`), and once the instance has its
/// administrator: before that, the first account comes from the setup.
async fn register(State(app): State<App>, client: ClientIp, Json(request): Json<RegisterRequest>) -> ApiResult<Response> {
    if !app.config.registration {
        return Err(ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            "registration_closed",
            "This instance does not take new accounts; ask an administrator for an invitation",
        ));
    }

    auth::count_registration(&app.sign_in_limits, &client)?;

    let (user, session) = app
        .run(move |app| {
            app.db.write(|tx| {
                if users::setup_required(tx)? {
                    return Err(ApiError::conflict("This instance is not set up yet"));
                }

                // An account somebody added or imported without a password keeps its address:
                // it is claimed through an invitation, and here it is a conflict like any other.
                let new = NewUser {
                    name: request.name,
                    email: request.email,
                    password: Some(request.password),
                    role: Some(Role::Member),
                };
                // Into the first organization until registration founds or joins one (TEAM-64).
                let user = users::create_user(tx, FIRST_ORG, OrgRole::Member, &new)?;
                let session = auth::create_session(tx, user.id)?;

                Ok((user, session))
            })
        })
        .await?;

    Ok(signed_in(&app, user, session))
}

#[derive(Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
}

async fn login(State(app): State<App>, client: ClientIp, Json(request): Json<LoginRequest>) -> ApiResult<Response> {
    let (user, session) = app.run(move |app| users::login(app, &request.email, &request.password, &client)).await?;

    Ok(signed_in(&app, user, session))
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(token) = auth::cookie_value(&headers, auth::SESSION_COOKIE) {
        app.run(move |app| app.db.write(|tx| auth::destroy_session(tx, &token))).await?;
    }

    Ok(([(SET_COOKIE, auth::clear_session_cookie())], OK).into_response())
}

async fn list_tokens(State(app): State<App>, user: AuthUser) -> Reply<Vec<ApiToken>> {
    app.run(move |app| app.read(|connection| users::list_tokens(connection, user.id))).await.map(Json)
}

#[derive(Deserialize)]
struct NameRequest {
    name: String,
}

async fn create_token(State(app): State<App>, user: AuthUser, Json(request): Json<NameRequest>) -> Reply<Value> {
    let token = app.run(move |app| app.db.write(|tx| users::create_token(tx, user.id, user.org, &request.name))).await?;

    Ok(Json(json!({ "token": token })))
}

async fn delete_token(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.db.write(|tx| users::delete_token(tx, user.id, id))).await?;

    Ok(OK)
}
