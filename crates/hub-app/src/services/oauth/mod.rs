//! OAuth 2.1 for the MCP endpoint (TEAM-83, `docs/oauth.md`): how ChatGPT or Claude.ai act as a
//! person without anybody pasting a token. They take no API token; they register themselves, send
//! the person here to say yes, and exchange the code they get back for tokens of their own.
//!
//! - **Registering** (`register`, RFC 7591) is open to anybody, as the MCP authorization spec asks:
//!   it gives nothing but a name for the app to ask under.
//! - **Asking** (`consent`) is a row with no person in it until a person signed in in a browser says
//!   yes to it, in their organization. Only then is there a code, which goes to the address the app
//!   registered and is exchanged once, with the PKCE verifier only the app has.
//! - **Tokens** (`tokens`) are a grant: an access token for one hour and a refresh token, both kept
//!   as digests and replaced together on every refresh. They act only at the address they were
//!   asked for (the MCP endpoint) and only while the person is an active member of the organization.

mod consent;
mod tokens;

pub use consent::{approve, authorize, decline, show, AuthorizeOutcome, AuthorizeParams};
pub use tokens::{connected_apps, disconnect, forget, revoke, token, user_for_access_token, TokenRequest, Tokens};

use axum::http::header::{AUTHORIZATION, CACHE_CONTROL};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use chrono::{Duration, SecondsFormat, Utc};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;

use crate::auth;
use crate::client::ClientIp;
use crate::db::{now_iso, query_one};
use crate::error::ApiError;

/// What an access token starts with: the MCP endpoint tells it from an API token by it.
pub const ACCESS_PREFIX: &str = "tha_";
const REFRESH_PREFIX: &str = "thr_";
const CLIENT_PREFIX: &str = "thc_";
const SECRET_PREFIX: &str = "ths_";
/// What an app may ask for: the MCP endpoint, and to stay connected with a refresh token.
pub const SCOPES: [&str; 2] = ["mcp", "offline_access"];
pub const GRANT_TYPES: [&str; 2] = ["authorization_code", "refresh_token"];
pub const AUTH_METHODS: [&str; 3] = ["none", "client_secret_post", "client_secret_basic"];
const MAX_NAME: usize = 80;
const MAX_REDIRECTS: usize = 10;
const MAX_URI: usize = 2000;
/// Apps registered and never connected kept at once: anybody can register, so past this the oldest
/// of them is forgotten to make room, rather than a new one refused.
pub const MAX_IDLE_CLIENTS: i64 = 1000;
/// Registrations in an hour from one address that is the caller's own (`ClientIp`).
pub const MAX_CLIENTS_PER_ADDRESS: i64 = 20;
/// Registrations in an hour from callers whose address is not known to be their own.
pub const MAX_CLIENTS_UNKNOWN: i64 = 100;
/// An app registered this long ago and connected by nobody is forgotten.
const IDLE_CLIENT_DAYS: i64 = 30;

/// A refusal in OAuth's words (RFC 6749 §5.2, RFC 7591 §3.2.2): `{ error, error_description }`.
#[derive(Debug, Clone, PartialEq)]
pub struct OAuthError {
    pub status: StatusCode,
    pub error: &'static str,
    pub description: String,
}

impl OAuthError {
    pub fn new(status: StatusCode, error: &'static str, description: impl Into<String>) -> Self {
        Self { status, error, description: description.into() }
    }

    pub fn invalid_request(description: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", description)
    }

    pub fn invalid_client(description: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "invalid_client", description)
    }

    pub fn invalid_grant(description: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_grant", description)
    }

    fn metadata(description: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_client_metadata", description)
    }
}

impl From<ApiError> for OAuthError {
    fn from(error: ApiError) -> Self {
        let code = match error.status {
            status if status.is_server_error() => "server_error",
            StatusCode::TOO_MANY_REQUESTS => "temporarily_unavailable",
            _ => "invalid_request",
        };

        if error.status.is_server_error() {
            tracing::error!(code = error.code, "{}", error.message);
        }

        Self::new(error.status, code, error.message)
    }
}

impl From<rusqlite::Error> for OAuthError {
    fn from(error: rusqlite::Error) -> Self {
        ApiError::from(error).into()
    }
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        (self.status, [(CACHE_CONTROL, "no-store")], Json(json!({ "error": self.error, "error_description": self.description }))).into_response()
    }
}

pub type OAuthResult<T> = Result<T, OAuthError>;

/// The moment `duration` from now, as times are stored.
fn from_now(duration: Duration) -> String {
    (Utc::now() + duration).to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn random(prefix: &str) -> OAuthResult<String> {
    Ok(format!("{prefix}{}", auth::random_token()?))
}

/// PKCE's S256 (RFC 7636 §4.2): the challenge an app sends is this of the verifier it keeps.
fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A verifier or a challenge: 43 to 128 of the characters RFC 7636 allows.
fn pkce_shaped(text: &str) -> bool {
    (43..=128).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
}

/// The host of an address an app registered, which is what the person is shown of it.
pub fn host_of(uri: &str) -> String {
    Url::parse(uri).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_default()
}

/// An address an answer may be sent to: https anywhere, http only to this computer; no fragment.
fn redirect_allowed(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else { return false };
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));

    uri.len() <= MAX_URI && url.fragment().is_none() && url.host_str().is_some_and(|host| !host.is_empty()) && (url.scheme() == "https" || (url.scheme() == "http" && local))
}

/// What an app sends to register (RFC 7591 §2); what this server does not use is ignored.
#[derive(Debug, Default, Deserialize)]
pub struct Registration {
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    pub grant_types: Option<Vec<String>>,
    #[serde(default)]
    pub response_types: Option<Vec<String>>,
}

/// What a registered app gets. The secret is in the clear here and nowhere else.
#[derive(Debug, Clone)]
pub struct Registered {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub auth_method: &'static str,
    pub issued_at: i64,
}

/// An app registers. It is nobody yet, so this changes nothing but the list of apps that may ask.
pub fn register(connection: &Connection, registration: &Registration, client: &ClientIp) -> OAuthResult<Registered> {
    let redirects = &registration.redirect_uris;

    if redirects.is_empty() || redirects.len() > MAX_REDIRECTS {
        return Err(OAuthError::new(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "Give 1 to 10 redirect_uris"));
    }

    if let Some(refused) = redirects.iter().find(|uri| !redirect_allowed(uri)) {
        let description = format!("{refused} is not allowed: use https (http only for localhost) and no fragment");

        return Err(OAuthError::new(StatusCode::BAD_REQUEST, "invalid_redirect_uri", description));
    }

    // RFC 7591 §2: without a method named, the app authenticates with a secret, sent by Basic.
    let asked = registration.token_endpoint_auth_method.as_deref().unwrap_or("client_secret_basic");
    let auth_method = AUTH_METHODS.into_iter().find(|method| *method == asked).ok_or_else(|| OAuthError::metadata(format!("token_endpoint_auth_method {asked} is not supported")))?;

    if registration.grant_types.as_ref().is_some_and(|types| types.iter().any(|kind| !GRANT_TYPES.contains(&kind.as_str()))) {
        return Err(OAuthError::metadata("Only the grant types authorization_code and refresh_token are supported"));
    }

    if registration.response_types.as_ref().is_some_and(|types| types.iter().any(|kind| kind != "code")) {
        return Err(OAuthError::metadata("Only the response type code is supported"));
    }

    let name = registration.client_name.as_deref().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = if name.is_empty() { host_of(&redirects[0]) } else { name.chars().filter(|character| !character.is_control()).take(MAX_NAME).collect() };
    let now = now_iso();
    let address = client.own().map(|ip| ip.to_string());
    let hour_ago = from_now(Duration::hours(-1));

    connection.execute(
        "DELETE FROM oauth_client WHERE created_at < ?1 AND id NOT IN (SELECT client_id FROM oauth_grant)",
        [from_now(Duration::days(-IDLE_CLIENT_DAYS))],
    )?;

    let idle: i64 = connection.query_row("SELECT count(*) FROM oauth_client WHERE id NOT IN (SELECT client_id FROM oauth_grant)", [], |row| row.get(0))?;
    // One address is counted on its own only when it is the caller's: a proxy's would be everybody's.
    let (recent, most): (i64, i64) = match &address {
        Some(address) => (
            connection.query_row("SELECT count(*) FROM oauth_client WHERE client_ip = ?1 AND created_at > ?2", (address, &hour_ago), |row| row.get(0))?,
            MAX_CLIENTS_PER_ADDRESS,
        ),
        None => (connection.query_row("SELECT count(*) FROM oauth_client WHERE client_ip IS NULL AND created_at > ?1", [&hour_ago], |row| row.get(0))?, MAX_CLIENTS_UNKNOWN),
    };

    if recent >= most {
        return Err(OAuthError::new(StatusCode::TOO_MANY_REQUESTS, "temporarily_unavailable", "Too many apps registered lately; try again later"));
    }

    if idle >= MAX_IDLE_CLIENTS {
        connection.execute(
            "DELETE FROM oauth_client WHERE id IN (SELECT id FROM oauth_client WHERE id NOT IN (SELECT client_id FROM oauth_grant)
             AND id NOT IN (SELECT client_id FROM oauth_request) ORDER BY created_at LIMIT ?1)",
            [idle - MAX_IDLE_CLIENTS + 1],
        )?;
    }

    let client_id = random(CLIENT_PREFIX)?;
    let client_secret = if auth_method == "none" { None } else { Some(random(SECRET_PREFIX)?) };

    connection.execute(
        "INSERT INTO oauth_client (id, secret_hash, name, redirect_uris, created_at, client_ip) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (&client_id, client_secret.as_deref().map(auth::digest), &name, serde_json::to_string(redirects).map_err(ApiError::from)?, now, address),
    )?;

    Ok(Registered { client_id, client_secret, client_name: name, redirect_uris: redirects.clone(), auth_method, issued_at: Utc::now().timestamp() })
}

/// A registered app as this server keeps it.
struct Client {
    secret_hash: Option<String>,
    name: String,
    redirect_uris: Vec<String>,
}

fn client(connection: &Connection, client_id: &str) -> OAuthResult<Option<Client>> {
    Ok(query_one(connection, "SELECT secret_hash, name, redirect_uris FROM oauth_client WHERE id = ?1", [client_id], |row| {
        let uris: String = row.get(2)?;

        Ok(Client { secret_hash: row.get(0)?, name: row.get(1)?, redirect_uris: serde_json::from_str(&uris).unwrap_or_default() })
    })?)
}

/// Who calls the token or revocation endpoint: an app's id, and its secret when it has one.
#[derive(Debug, Clone, Default)]
pub struct ClientAuth {
    pub id: String,
    pub secret: Option<String>,
}

/// One value of a form, decoded (`a%3Ab` → `a:b`), as RFC 6749 §2.3.1 asks of a Basic header's parts.
fn form_decoded(text: &str) -> String {
    url::form_urlencoded::parse(format!("v={text}").as_bytes()).next().map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// The app calling, from its Basic header (`client_secret_basic`) or the form (`client_secret_post`,
/// or `none` with only its id).
pub fn client_auth(headers: &HeaderMap, form_id: Option<&str>, form_secret: Option<&str>) -> OAuthResult<ClientAuth> {
    if let Some(value) = headers.get(AUTHORIZATION).and_then(|value| value.to_str().ok()) {
        if let Some(encoded) = value.strip_prefix("Basic ").or_else(|| value.strip_prefix("basic ")) {
            let decoded = base64::engine::general_purpose::STANDARD.decode(encoded.trim()).map_err(|_| OAuthError::invalid_client("The Basic header is not base64"))?;
            let decoded = String::from_utf8(decoded).map_err(|_| OAuthError::invalid_client("The Basic header is not text"))?;
            let (id, secret) = decoded.split_once(':').ok_or_else(|| OAuthError::invalid_client("The Basic header needs id:secret"))?;

            return Ok(ClientAuth { id: form_decoded(id), secret: Some(form_decoded(secret)) });
        }
    }

    let id = form_id.filter(|id| !id.is_empty()).ok_or_else(|| OAuthError::invalid_client("Say which app you are: client_id"))?;

    Ok(ClientAuth { id: id.to_string(), secret: form_secret.filter(|secret| !secret.is_empty()).map(str::to_string) })
}

/// The app is the one registered under its id: with the secret it was given, when it was given one.
fn authenticated(connection: &Connection, caller: &ClientAuth) -> OAuthResult<Client> {
    let found = client(connection, &caller.id)?.ok_or_else(|| OAuthError::invalid_client("No such app; register again"))?;

    if let Some(hash) = &found.secret_hash {
        // Compared by digest, so that the time it takes says nothing about the secret.
        if caller.secret.as_deref().map(auth::digest).as_ref() != Some(hash) {
            return Err(OAuthError::invalid_client("Wrong or missing client secret"));
        }
    }

    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s256_is_the_example_of_rfc_7636() {
        assert_eq!(s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn answers_go_to_https_or_this_computer() {
        assert!(redirect_allowed("https://chatgpt.com/connector_platform_oauth_redirect"));
        assert!(redirect_allowed("http://localhost:6274/oauth/callback"));
        assert!(redirect_allowed("http://127.0.0.1:33418/callback"));
        assert!(!redirect_allowed("http://example.com/callback"));
        assert!(!redirect_allowed("https://example.com/callback#fragment"));
        assert!(!redirect_allowed("javascript:alert(1)"));
        assert!(!redirect_allowed("not a url"));
    }

    #[test]
    fn a_basic_header_is_decoded_as_a_form() {
        let mut headers = HeaderMap::new();
        let encoded = base64::engine::general_purpose::STANDARD.encode("thc_1:s%3Acret");
        headers.insert(AUTHORIZATION, format!("Basic {encoded}").parse().unwrap());

        let caller = client_auth(&headers, None, None).unwrap();
        assert_eq!((caller.id.as_str(), caller.secret.as_deref()), ("thc_1", Some("s:cret")));
        assert_eq!(client_auth(&HeaderMap::new(), Some("thc_2"), None).unwrap().id, "thc_2");
        assert_eq!(client_auth(&HeaderMap::new(), None, None).unwrap_err().error, "invalid_client");
    }
}
