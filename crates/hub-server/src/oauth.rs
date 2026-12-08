//! OAuth 2.1 for the MCP endpoint (TEAM-83, `docs/oauth.md`): the addresses an app finds and calls
//! outside `/api`, where the specs put them. The person's side (seeing a request, saying yes) is in
//! `api::oauth`, behind the session like the rest of the web interface.

use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, LOCATION};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use hub_app::client::ClientIp;
use hub_app::services::oauth::{self, AuthorizeOutcome, AuthorizeParams, OAuthError, Registration, TokenRequest};
use hub_app::App;
use serde::Deserialize;
use serde_json::{json, Value};

/// The module whose endpoint the tokens are for.
const MCP_MODULE: &str = "agents";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(protected_resource))
        .route("/.well-known/oauth-protected-resource/api/m/agents/mcp", get(protected_resource))
        .route("/.well-known/oauth-authorization-server", get(authorization_server))
        // Anything else under /.well-known is not the web interface's page: a client probing for
        // OpenID discovery, say, is told there is none.
        .route("/.well-known/{*rest}", get(crate::api::not_found))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
}

/// The issuer: this server, as people reach it.
pub fn issuer(app: &App) -> String {
    app.config.base_url.trim_end_matches('/').to_string()
}

/// The one resource tokens are given for: the MCP endpoint.
pub fn mcp_resource(app: &App) -> String {
    format!("{}/api/m/{MCP_MODULE}/mcp", issuer(app))
}

/// Without the agents module there is no MCP endpoint, and nothing to connect an app to.
fn off(app: &App) -> Option<Response> {
    (!app.module_enabled(MCP_MODULE)).then(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found", "error_description": "No MCP endpoint here" }))).into_response())
}

/// RFC 9728: where an app learns which authorization server gives tokens for the MCP endpoint.
async fn protected_resource(State(app): State<App>) -> Response {
    if let Some(off) = off(&app) {
        return off;
    }

    Json(json!({
        "resource": mcp_resource(&app),
        "authorization_servers": [issuer(&app)],
        "scopes_supported": oauth::SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "team-hub",
    }))
    .into_response()
}

/// RFC 8414: what this authorization server does and where.
async fn authorization_server(State(app): State<App>) -> Response {
    if let Some(off) = off(&app) {
        return off;
    }

    let issuer = issuer(&app);

    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "registration_endpoint": format!("{issuer}/oauth/register"),
        "revocation_endpoint": format!("{issuer}/oauth/revoke"),
        "scopes_supported": oauth::SCOPES,
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": oauth::GRANT_TYPES,
        "token_endpoint_auth_methods_supported": oauth::AUTH_METHODS,
        "revocation_endpoint_auth_methods_supported": oauth::AUTH_METHODS,
        "code_challenge_methods_supported": ["S256"],
        "authorization_response_iss_parameter_supported": true,
        "client_id_metadata_document_supported": false,
    }))
    .into_response()
}

/// RFC 7591: anybody may register; what they get lets them do nothing until a person says yes.
async fn register(State(app): State<App>, client: ClientIp, body: axum::body::Bytes) -> Response {
    if let Some(off) = off(&app) {
        return off;
    }

    let Ok(registration) = serde_json::from_slice::<Registration>(&body) else {
        return OAuthError::new(StatusCode::BAD_REQUEST, "invalid_client_metadata", "The body is not the JSON of a registration").into_response();
    };
    let registered = app.run(move |app| Ok(app.db.write(|tx| Ok(oauth::register(tx, &registration, &client)))?)).await;

    match registered {
        Ok(Ok(registered)) => {
            let mut body = json!({
                "client_id": registered.client_id,
                "client_id_issued_at": registered.issued_at,
                "client_name": registered.client_name,
                "redirect_uris": registered.redirect_uris,
                "grant_types": oauth::GRANT_TYPES,
                "response_types": ["code"],
                "token_endpoint_auth_method": registered.auth_method,
            });

            if let Some(secret) = registered.client_secret {
                body["client_secret"] = Value::String(secret);
                body["client_secret_expires_at"] = json!(0);
            }

            (StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(body)).into_response()
        }
        Ok(Err(error)) => error.into_response(),
        Err(error) => OAuthError::from(error).into_response(),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Where the browser goes: the person's page with the request, back to the app with an error, or a
/// page saying why nothing can go back. Nobody needs to be signed in yet: the page asks for that.
async fn authorize(State(app): State<App>, Query(params): Query<AuthorizeParams>) -> Response {
    if let Some(off) = off(&app) {
        return off;
    }

    let (issuer, resource) = (issuer(&app), mcp_resource(&app));
    let outcome = app.run(move |app| Ok(app.db.write(|tx| Ok(oauth::authorize(tx, &params, &issuer, &resource)))?)).await;
    let outcome = match outcome {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => AuthorizeOutcome::Refuse(error.description),
        Err(error) => AuthorizeOutcome::Refuse(error.message),
    };

    match outcome {
        AuthorizeOutcome::Ask(id) => (StatusCode::FOUND, [(LOCATION, format!("/connect/app?request={id}"))]).into_response(),
        AuthorizeOutcome::Redirect(to) => (StatusCode::FOUND, [(LOCATION, to)]).into_response(),
        AuthorizeOutcome::Refuse(why) => (
            StatusCode::BAD_REQUEST,
            Html(format!("<!doctype html><meta charset=\"utf-8\"><title>team-hub</title><h1>The app could not be connected</h1><p>{}</p>", escape(&why))),
        )
            .into_response(),
    }
}

async fn token(State(app): State<App>, headers: HeaderMap, Form(request): Form<TokenRequest>) -> Response {
    if let Some(off) = off(&app) {
        return off;
    }

    let caller = match oauth::client_auth(&headers, request.client_id.as_deref(), request.client_secret.as_deref()) {
        Ok(caller) => caller,
        Err(error) => return error.into_response(),
    };

    match app.run(move |app| Ok(oauth::token(app, &caller, &request))).await {
        Ok(Ok(tokens)) => (
            [(CACHE_CONTROL, "no-store")],
            Json(json!({
                "access_token": tokens.access_token,
                "token_type": "Bearer",
                "expires_in": tokens.expires_in,
                "refresh_token": tokens.refresh_token,
                "scope": tokens.scope,
            })),
        )
            .into_response(),
        Ok(Err(error)) => error.into_response(),
        Err(error) => OAuthError::from(error).into_response(),
    }
}

#[derive(Deserialize)]
struct RevokeRequest {
    #[serde(default)]
    token: String,
    client_id: Option<String>,
    client_secret: Option<String>,
}

/// RFC 7009: 200 whether or not the token was one, once the app has said who it is.
async fn revoke(State(app): State<App>, headers: HeaderMap, Form(request): Form<RevokeRequest>) -> Response {
    if let Some(off) = off(&app) {
        return off;
    }

    let caller = match oauth::client_auth(&headers, request.client_id.as_deref(), request.client_secret.as_deref()) {
        Ok(caller) => caller,
        Err(error) => return error.into_response(),
    };

    match app.run(move |app| Ok(oauth::revoke(app, &caller, &request.token))).await {
        Ok(Ok(())) => StatusCode::OK.into_response(),
        Ok(Err(error)) => error.into_response(),
        Err(error) => OAuthError::from(error).into_response(),
    }
}
