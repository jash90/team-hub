//! An app asks to act as a person (`authorize`), the person sees what asks (`show`) and says yes
//! (`approve`) or no (`decline`). Each answer is an address to send the browser back to the app.

use axum::http::StatusCode;
use chrono::Duration;
use hub_core::OAuthConsent;
use rusqlite::Connection;
use serde::Deserialize;
use url::Url;

use super::{client, from_now, host_of, pkce_shaped, OAuthError, OAuthResult, SCOPES};
use crate::auth::{self, AuthUser};
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};

/// How long the person has to answer.
const REQUEST_MINUTES: i64 = 10;
/// How long the app has to exchange its code once the person said yes.
const CODE_SECONDS: i64 = 120;
/// Requests waiting at once in all: anybody with a registered app can ask.
pub const MAX_OPEN_REQUESTS: i64 = 500;
/// Requests of one app waiting at once: one app cannot fill the table for every other.
pub const MAX_OPEN_PER_CLIENT: i64 = 20;
const MAX_STATE: usize = 2000;

/// The query of `GET /oauth/authorize` (RFC 6749 §4.1.1, RFC 7636, RFC 8707).
#[derive(Debug, Default, Deserialize)]
pub struct AuthorizeParams {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub state: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub scope: Option<String>,
    pub resource: Option<String>,
}

/// What `GET /oauth/authorize` does next.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthorizeOutcome {
    /// Shows the person the request with this id.
    Ask(String),
    /// Sends the browser back to the app, with an error in OAuth's words.
    Redirect(String),
    /// Shows why nothing can be sent back: there is no app, or no address of its to send it to.
    Refuse(String),
}

/// The address the browser goes back to, with `pairs` and the issuer (RFC 9207) added to its query.
fn back_to(redirect_uri: &str, pairs: &[(&str, &str)], issuer: &str) -> ApiResult<String> {
    let mut url = Url::parse(redirect_uri).map_err(|_| ApiError::internal("a registered redirect_uri does not parse"))?;

    {
        let mut query = url.query_pairs_mut();

        for (key, value) in pairs {
            query.append_pair(key, value);
        }

        query.append_pair("iss", issuer);
    }

    Ok(url.into())
}

fn refusal(redirect_uri: &str, error: &str, description: &str, state: Option<&str>, issuer: &str) -> ApiResult<AuthorizeOutcome> {
    let mut pairs = vec![("error", error), ("error_description", description)];

    if let Some(state) = state {
        pairs.push(("state", state));
    }

    Ok(AuthorizeOutcome::Redirect(back_to(redirect_uri, &pairs, issuer)?))
}

/// The resource an app names, the way it is compared: without a trailing slash.
pub fn canonical_resource(resource: &str) -> &str {
    resource.trim_end_matches('/')
}

/// An app asks, through the browser of the person it wants to act as. Only what the app itself
/// cannot get wrong without its answer going elsewhere is shown to the person instead of sent back.
pub fn authorize(connection: &Connection, params: &AuthorizeParams, issuer: &str, resource: &str) -> OAuthResult<AuthorizeOutcome> {
    let Some(found) = params.client_id.as_deref().map(|id| client(connection, id)).transpose()?.flatten() else {
        return Ok(AuthorizeOutcome::Refuse("The app that sent you here is not registered with this server. Connect it again from the app.".into()));
    };
    let redirect_uri = match params.redirect_uri.as_deref() {
        Some(uri) if found.redirect_uris.iter().any(|registered| registered == uri) => uri.to_string(),
        None if found.redirect_uris.len() == 1 => found.redirect_uris[0].clone(),
        _ => return Ok(AuthorizeOutcome::Refuse("The app asked to send the answer to an address it did not register. Nothing was sent.".into())),
    };
    let state = params.state.as_deref().filter(|state| state.len() <= MAX_STATE);
    let refuse = |error: &str, description: &str| refusal(&redirect_uri, error, description, state, issuer).map_err(OAuthError::from);

    if params.response_type.as_deref() != Some("code") {
        return refuse("unsupported_response_type", "Only response_type=code is supported");
    }

    if params.state.as_ref().is_some_and(|state| state.len() > MAX_STATE) {
        return refuse("invalid_request", "state is too long");
    }

    let Some(challenge) = params.code_challenge.as_deref().filter(|challenge| pkce_shaped(challenge)) else {
        return refuse("invalid_request", "PKCE is required: send a code_challenge");
    };

    if params.code_challenge_method.as_deref() != Some("S256") {
        return refuse("invalid_request", "Only code_challenge_method=S256 is supported");
    }

    if params.resource.as_deref().is_some_and(|asked| canonical_resource(asked) != canonical_resource(resource)) {
        return refuse("invalid_target", "The only resource here is the MCP endpoint");
    }

    // A scope this server does not know is left out, not refused (RFC 6749 §3.3): Claude.ai, for
    // one, asks for `claudeai` as well.
    let asked: Vec<&str> = params.scope.as_deref().unwrap_or_default().split_whitespace().filter(|scope| SCOPES.contains(scope)).collect();
    let scope = if asked.is_empty() { SCOPES.join(" ") } else { asked.join(" ") };
    let now = now_iso();

    connection.execute("DELETE FROM oauth_request WHERE expires_at < ?1", [&now])?;

    let open: i64 = connection.query_row("SELECT count(*) FROM oauth_request", [], |row| row.get(0))?;
    let of_app: i64 = connection.query_row("SELECT count(*) FROM oauth_request WHERE client_id = ?1 AND user_id IS NULL", [params.client_id.as_deref()], |row| row.get(0))?;

    if open >= MAX_OPEN_REQUESTS || of_app >= MAX_OPEN_PER_CLIENT {
        return refuse("temporarily_unavailable", "Too many apps are waiting for an answer; try again in a few minutes");
    }

    let id = auth::random_token()?;

    connection.execute(
        "INSERT INTO oauth_request (id, client_id, redirect_uri, state, code_challenge, resource, scope, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        (&id, params.client_id.as_deref(), &redirect_uri, state, challenge, canonical_resource(resource), scope, now, from_now(Duration::minutes(REQUEST_MINUTES))),
    )?;

    Ok(AuthorizeOutcome::Ask(id))
}

/// Saying yes or no to an app is done by the person, where they signed in themselves: a token that
/// leaked must not be able to make itself more tokens.
fn in_person(user: &AuthUser) -> ApiResult<()> {
    if user.via_token {
        return Err(ApiError::forbidden("An app is connected in the browser, signed in, not with a token"));
    }

    Ok(())
}

fn gone() -> ApiError {
    ApiError::new(StatusCode::GONE, "gone", "This request to connect has expired or was answered already; start again in the app")
}

/// A request nobody has answered yet: its app's name, where the answer goes, and its state.
struct Waiting {
    client_name: String,
    redirect_uri: String,
    state: Option<String>,
    expires_at: String,
}

fn waiting(connection: &Connection, id: &str) -> ApiResult<Waiting> {
    query_one(
        connection,
        "SELECT c.name, r.redirect_uri, r.state, r.expires_at FROM oauth_request r JOIN oauth_client c ON c.id = r.client_id
         WHERE r.id = ?1 AND r.user_id IS NULL AND r.expires_at > ?2",
        (id, now_iso()),
        |row| Ok(Waiting { client_name: row.get(0)?, redirect_uri: row.get(1)?, state: row.get(2)?, expires_at: row.get(3)? }),
    )?
    .ok_or_else(gone)
}

/// The app that asks, for the person who is asked.
pub fn show(connection: &Connection, user: &AuthUser, id: &str) -> ApiResult<OAuthConsent> {
    in_person(user)?;

    let request = waiting(connection, id)?;
    let org_name: String = connection.query_row("SELECT name FROM organization WHERE id = ?1", [user.org], |row| row.get(0))?;

    Ok(OAuthConsent { client_name: request.client_name, redirect_host: host_of(&request.redirect_uri), org_name, expires_at: request.expires_at })
}

/// The person says yes: the app gets a code to exchange, once, for tokens acting as them in the
/// organization their session acts in, confined to it when the session is (`AuthUser::confined`). The
/// answer is where to send the browser.
pub fn approve(connection: &Connection, user: &AuthUser, id: &str, issuer: &str) -> ApiResult<String> {
    in_person(user)?;

    let request = waiting(connection, id)?;
    let code = auth::random_token()?;
    let answered = connection.execute(
        "UPDATE oauth_request SET user_id = ?1, org_id = ?2, code_hash = ?3, expires_at = ?4, confined = ?6 WHERE id = ?5 AND user_id IS NULL",
        (user.id, user.org, auth::digest(&code), from_now(Duration::seconds(CODE_SECONDS)), id, user.confined),
    )?;

    if answered == 0 {
        return Err(gone());
    }

    let mut pairs = vec![("code", code.as_str())];

    if let Some(state) = request.state.as_deref() {
        pairs.push(("state", state));
    }

    back_to(&request.redirect_uri, &pairs, issuer)
}

/// The person says no. The app is told so, and nothing is left of its request.
pub fn decline(connection: &Connection, user: &AuthUser, id: &str, issuer: &str) -> ApiResult<String> {
    in_person(user)?;

    let request = waiting(connection, id)?;

    connection.execute("DELETE FROM oauth_request WHERE id = ?1", [id])?;

    let mut pairs = vec![("error", "access_denied"), ("error_description", "The person did not connect the app")];

    if let Some(state) = request.state.as_deref() {
        pairs.push(("state", state));
    }

    back_to(&request.redirect_uri, &pairs, issuer)
}
