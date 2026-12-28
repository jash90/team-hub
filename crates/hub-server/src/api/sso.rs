//! An organization's single sign-on (TEAM-220): its owners set it up, its people sign in through it. These routes
//! are there only while the instance has it on (`TEAM_HUB_SSO`).
//!
//! | Route | |
//! |---|---|
//! | `GET /org/sso` | the identity provider, without its secret, and the domains; owners |
//! | `PUT /org/sso` | enters or changes the provider (`issuer`, `clientId`, `clientSecret`); another issuer ends what the previous one let in |
//! | `PATCH /org/sso` | lets the organization's people sign in there (`enabled`), whoever comes from there join (`jit`), and its members in only from there (`required`, with the owner's `currentPassword`) |
//! | `DELETE /org/sso` | forgets the provider and ends what it let in; the domains stay |
//! | `POST /org/sso/test` | where the owner's browser goes to try the provider out |
//! | `POST /sso/start` | public: where the browser of whoever has an address (`email`) goes to sign in |
//! | `POST /sso/required` | public: the same for whoever has an account (`email`, `password`) that their password alone does not let into an organization (`orgId`) |
//! | `GET /sso/callback` | where the provider sends everybody back; answers with a redirect to a fixed page |
//! | `GET /sso/finish` | public: what whoever has just come back still has to say yes to |
//! | `POST /sso/finish` | public: they said yes (`acceptTerms`); signs them in |
//! | `GET /me/sso` | the caller's own company account, for their profile |
//! | `POST /me/sso` | where their browser goes to connect it (`currentPassword`) |
//! | `DELETE /me/sso` | disconnects it and ends what it let in |
//! | `POST /org/sso/domains` | enters a domain and gives the record that proves it |
//! | `POST /org/sso/domains/verify` | proves a domain by its record; the instance's administrator may vouch for it (`vouch`) |
//! | `DELETE /org/sso/domains/{domain}` | gives a domain up |
//!
//! Every route of the organization but the first is for an owner who signed in in the browser with a password
//! (`sso::may_set_up`). Between the public ones a cookie of their own says whose browser it is ([`BROWSER_COOKIE`]).

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::auth::{cookie_value, session_cookie, session_hash, EvenFrozen, MaybeUser};
use hub_app::client::ClientIp;
use hub_app::services::sso::link::{self, Connected, PROFILE_PAGE};
use hub_app::services::sso::sign_in::{self, Arrived, Started, FINISH_PAGE};
use hub_app::services::sso::{self, domains, required, Finished, ProviderInput, Purpose, Switches, SETTINGS_PAGE};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{Id, OwnSso, SsoFinish, SsoSettings};
use serde::Deserialize;
use serde_json::{json, Value};

use super::session::signed_in;
use super::shared::{Reply, OK};

/// Holds the secret of the browser a sign-in was started in, for as long as the sign-in may take. A session comes only
/// after it.
const BROWSER_COOKIE: &str = "th_sso";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/org/sso", get(settings).put(save).patch(switch).delete(remove))
        .route("/org/sso/test", post(test))
        .route("/org/sso/domains", post(add_domain))
        .route("/org/sso/domains/verify", post(verify_domain))
        .route("/org/sso/domains/{domain}", delete(remove_domain))
        .route("/sso/start", post(start))
        .route("/sso/required", post(start_required))
        .route("/sso/callback", get(callback))
        .route("/sso/finish", get(offer).post(finish))
        .route("/me/sso", get(own).post(connect).delete(disconnect))
}

async fn settings(State(app): State<App>, user: AuthUser) -> Reply<SsoSettings> {
    user.require_owner()?;
    app.run(move |app| app.read(|connection| sso::settings(app, connection, user.org))).await.map(Json)
}

async fn save(State(app): State<App>, user: AuthUser, Json(input): Json<ProviderInput>) -> Reply<SsoSettings> {
    app.run(move |app| sso::save(app, &user, &input)).await.map(Json)
}

async fn switch(State(app): State<App>, client: ClientIp, user: AuthUser, Json(wanted): Json<Switches>) -> Reply<SsoSettings> {
    app.run(move |app| sso::switch(app, &user, &wanted, &client)).await.map(Json)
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

/// The browser's cookie for a sign-in under way, or with no `secret` the end of it.
fn browser_cookie(app: &App, secret: Option<&str>) -> String {
    let secure = if is_https(app) { "; Secure" } else { "" };
    let (value, lasts) = secret.map_or(("", 0), |secret| (secret, sso::STATE_MINUTES * 60));

    format!("{BROWSER_COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/api/sso; Max-Age={lasts}{secure}")
}

fn is_https(app: &App) -> bool {
    app.config.base_url.starts_with("https://")
}

#[derive(Deserialize)]
struct StartInput {
    email: String,
}

async fn start(State(app): State<App>, client: ClientIp, Json(input): Json<StartInput>) -> ApiResult<Response> {
    let started = app.run(move |app| sign_in::start(app, &client, &input.email)).await?;

    Ok(go_there(&app, started))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequiredInput {
    email: String,
    password: String,
    org_id: Id,
}

async fn start_required(State(app): State<App>, client: ClientIp, Json(input): Json<RequiredInput>) -> ApiResult<Response> {
    let started = app.run(move |app| required::start(app, &client, &input.email, &input.password, input.org_id)).await?;

    Ok(go_there(&app, started))
}

/// Tells the browser where to go, and has it keep its secret for the way back.
fn go_there(app: &App, started: Started) -> Response {
    ([(header::SET_COOKIE, browser_cookie(app, Some(&started.browser)))], Json(json!({ "url": started.url }))).into_response()
}

/// The provider sends everybody's browser back here: somebody signing in, an owner testing it, a person connecting
/// their account. Which it is, the browser's cookie and the state say. Whatever happens, the browser goes on to a fixed
/// page of this instance, never anywhere the request names, with a fixed code for what came of it.
async fn callback(
    State(app): State<App>,
    client: ClientIp,
    user: MaybeUser,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let query = std::sync::Arc::new(query);

    if let Some(browser) = cookie_value(&headers, BROWSER_COOKIE).filter(|secret| !secret.is_empty()) {
        let (secret, query) = (browser.clone(), query.clone());
        let arrived = app.run(move |app| sign_in::arrive(app, &client, &secret, &query)).await;
        let failed = |code: &str| go(format!("{}?error={code}", sign_in::PAGE), vec![browser_cookie(&app, None)]);

        match arrived {
            Ok(Some(Arrived::In(session))) => {
                return go("/".to_string(), vec![session_cookie(&session.token, is_https(&app)), browser_cookie(&app, None)]);
            }
            // As long again: they have only now come to the page that asks them.
            Ok(Some(Arrived::Asked)) => return go(FINISH_PAGE.to_string(), vec![browser_cookie(&app, Some(&browser))]),
            Ok(Some(Arrived::Turned(why))) => return failed(why.code()),
            Err(error) => return failed(if error.status == StatusCode::TOO_MANY_REQUESTS { "busy" } else { "failed" }),
            // Not a sign-in of this browser, so perhaps a trip from the settings.
            Ok(None) => {}
        }
    }

    let is_signed_in = user.user.is_some();
    let outcome: ApiResult<String> = app
        .run(move |app| {
            let state = query.get("state").cloned().unwrap_or_default();
            let Some(purpose) = app.read(|connection| sso::purpose(connection, &state))? else {
                return Ok(format!("{}?error=state", if is_signed_in { SETTINGS_PAGE } else { sign_in::PAGE }));
            };
            let person = user.user.zip(session_hash(&headers));

            match purpose {
                Purpose::Test => {
                    let finished = person.map(|(user, session)| sso::finish_test(app, &user, &session, &query)).transpose();

                    Ok(format!("{SETTINGS_PAGE}?{}", tested(finished)))
                }
                Purpose::Connect => {
                    let finished = person.map(|(user, session)| link::finish(app, &user, &session, &query)).transpose();

                    Ok(format!("{PROFILE_PAGE}?sso={}", connected(finished)))
                }
            }
        })
        .await;

    go(outcome.unwrap_or_else(|_| format!("{}?error=failed", if is_signed_in { SETTINGS_PAGE } else { sign_in::PAGE })), Vec::new())
}

/// Sends the browser to a page of this instance.
fn go(page: String, cookies: Vec<String>) -> Response {
    let cookies = axum::response::AppendHeaders(cookies.into_iter().map(|cookie| (header::SET_COOKIE, cookie)).collect::<Vec<_>>());

    (StatusCode::SEE_OTHER, cookies, [(header::LOCATION, page)]).into_response()
}

fn tested(finished: ApiResult<Option<Finished>>) -> &'static str {
    match finished {
        Ok(Some(Finished::Tested)) => "sso=tested",
        Ok(Some(Finished::Problem)) => "sso=problem",
        Ok(Some(Finished::NotStartedHere)) => "error=state",
        Ok(Some(Finished::OtherOrganization)) => "error=organization",
        Ok(None) => "error=signed-out",
        Err(_) => "error=failed",
    }
}

fn connected(finished: ApiResult<Option<Connected>>) -> &'static str {
    match finished {
        Ok(Some(Connected::Done)) => "connected",
        Ok(Some(Connected::State)) => "state",
        Ok(Some(Connected::Organization)) => "organization",
        Ok(Some(Connected::Declined)) => "declined",
        Ok(Some(Connected::Provider)) => "provider",
        Ok(Some(Connected::Foreign)) => "foreign",
        Ok(Some(Connected::Taken)) => "taken",
        Ok(None) => "signed-out",
        Err(_) => "failed",
    }
}

/// The secret of the browser that is in the middle of a sign-in.
fn browser_of(headers: &HeaderMap) -> ApiResult<String> {
    cookie_value(headers, BROWSER_COOKIE).filter(|secret| !secret.is_empty()).ok_or_else(sign_in::gone)
}

async fn offer(State(app): State<App>, client: ClientIp, headers: HeaderMap) -> Reply<SsoFinish> {
    let browser = browser_of(&headers)?;

    app.run(move |app| sign_in::offer(app, &client, &browser)).await.map(Json)
}

#[derive(Deserialize)]
struct FinishInput {
    #[serde(default, rename = "acceptTerms")]
    accept_terms: bool,
}

async fn finish(State(app): State<App>, client: ClientIp, headers: HeaderMap, Json(input): Json<FinishInput>) -> ApiResult<Response> {
    let browser = browser_of(&headers)?;
    let (user, session) = app.run(move |app| sign_in::finish(app, &client, &browser, input.accept_terms)).await?;
    let over = browser_cookie(&app, None);

    Ok((axum::response::AppendHeaders([(header::SET_COOKIE, over)]), signed_in(&app, user, session)).into_response())
}

async fn own(State(app): State<App>, user: AuthUser) -> Reply<OwnSso> {
    app.run(move |app| app.read(|connection| link::own(connection, &user))).await.map(Json)
}

#[derive(Deserialize)]
struct ConnectInput {
    #[serde(rename = "currentPassword")]
    current_password: String,
}

async fn connect(State(app): State<App>, client: ClientIp, user: AuthUser, headers: HeaderMap, Json(input): Json<ConnectInput>) -> Reply<Value> {
    app.run(move |app| {
        app.read(|connection| link::may_connect(app, connection, &user))?;
        let session = session_hash(&headers).ok_or_else(ApiError::unauthorized)?;

        link::start(app, &user, &session, &input.current_password, &client)
    })
    .await
    .map(|url| Json(json!({ "url": url })))
}

/// Also in an organization that can only be read: a way into the account is the person's own.
async fn disconnect(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> Reply<Value> {
    app.run(move |app| link::disconnect(app, &user)).await?;

    Ok(OK)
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
