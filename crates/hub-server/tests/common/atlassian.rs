//! A stand-in for Atlassian's sign-in and token endpoints and its list of sites, for the tests of
//! an organization's connection to Atlassian Cloud (TEAM-56). Like Atlassian it rotates refresh
//! tokens: each renewal hands out a new one and disables the one it was asked with.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::sync::Notify;

pub const CLIENT_ID: &str = "atlassian-client";
pub const CLIENT_SECRET: &str = "atlassian-client-secret";
/// The one authorization code it takes.
pub const CODE: &str = "good-code";
/// Where it expects people to be sent back to.
pub const CALLBACK: &str = "https://hub.example/api/atlassian/callback";

pub struct AtlassianState {
    /// How long the access tokens it hands out live, in seconds.
    pub expires_in: i64,
    /// Whether it hands out a refresh token with a code (`offline_access` granted).
    pub offline: bool,
    /// Whether a renewal brings a new refresh token.
    pub rotate: bool,
    /// The refresh token it takes now; `None` once the person revoked the access.
    pub valid_refresh: Option<String>,
    /// The access tokens it handed out, which the list of sites takes.
    pub access_tokens: Vec<String>,
    /// Tokens handed out so far, to number the next ones.
    pub issued: u32,
    /// Renewals it was asked for, refused ones included.
    pub refresh_requests: u32,
    /// How long it takes to answer a renewal, granted or refused, holding nothing meanwhile.
    pub refresh_delay: Duration,
    /// When set, the answer to a renewal, decided when it arrives, goes out only once the test
    /// lets it (`notify_one`).
    pub refresh_gate: Option<Arc<Notify>>,
    /// How it refuses a refresh token it does not take: status, error code and description.
    pub refusal: (StatusCode, &'static str, &'static str),
    /// Answers every request for a token with 503.
    pub down: bool,
    /// Refuses the app's own credentials.
    pub reject_client: bool,
    /// What the list of sites answers.
    pub sites: Value,
}

#[derive(Clone)]
pub struct FakeAtlassian {
    pub url: String,
    state: Arc<Mutex<AtlassianState>>,
}

impl FakeAtlassian {
    pub async fn start() -> Self {
        let state = AtlassianState {
            expires_in: 3600,
            offline: true,
            rotate: true,
            valid_refresh: None,
            access_tokens: Vec::new(),
            issued: 0,
            refresh_requests: 0,
            refresh_delay: Duration::ZERO,
            refresh_gate: None,
            refusal: (StatusCode::FORBIDDEN, "invalid_grant", "Unknown or invalid refresh token."),
            down: false,
            reject_client: false,
            sites: json!([{ "id": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net", "scopes": ["read:jira-work"], "avatarUrl": "" }]),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Self { url: format!("http://{}", listener.local_addr().unwrap()), state: Arc::new(Mutex::new(state)) };
        let router = Router::new()
            .route("/oauth/token", post(token))
            .route("/oauth/token/accessible-resources", get(sites))
            .with_state(fake.clone());

        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        fake
    }

    /// Hold it only for a statement: Atlassian cannot answer while it is held.
    pub fn state(&self) -> MutexGuard<'_, AtlassianState> {
        self.state.lock().unwrap()
    }

    /// Waits until it has been asked for `count` renewals.
    pub async fn renewals_asked(&self, count: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);

        while self.state().refresh_requests < count {
            assert!(Instant::now() < deadline, "Atlassian was not asked for {count} renewals");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn refused(status: StatusCode, code: &str, description: &str) -> Response {
    (status, Json(json!({ "error": code, "error_description": description }))).into_response()
}

/// A new pair of tokens, numbered. The refresh token only when `with_refresh`.
fn issue(state: &mut AtlassianState, with_refresh: bool) -> Value {
    state.issued += 1;
    let access = format!("at-{}", state.issued);
    state.access_tokens.push(access.clone());
    let mut grant = json!({ "access_token": access, "expires_in": state.expires_in, "token_type": "Bearer", "scope": hub_app::services::atlassian::SCOPES.join(" ") });

    if with_refresh {
        let refresh = format!("rt-{}", state.issued);
        state.valid_refresh = Some(refresh.clone());
        grant["refresh_token"] = json!(refresh);
    }

    grant
}

async fn token(axum::extract::State(fake): axum::extract::State<FakeAtlassian>, Json(body): Json<Value>) -> Response {
    let (delay, gate, answer) = {
        let mut state = fake.state();

        if state.down {
            return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
        }

        if state.reject_client || body["client_id"] != CLIENT_ID || body["client_secret"] != CLIENT_SECRET {
            return refused(StatusCode::UNAUTHORIZED, "access_denied", "Unauthorized");
        }

        match body["grant_type"].as_str() {
            Some("authorization_code") => {
                if body["code"] != CODE || body["redirect_uri"] != CALLBACK {
                    return refused(StatusCode::FORBIDDEN, "invalid_grant", "Invalid authorization code");
                }

                let offline = state.offline;
                return Json(issue(&mut state, offline)).into_response();
            }
            Some("refresh_token") => {
                state.refresh_requests += 1;

                let answer = if state.valid_refresh.is_none() || body["refresh_token"].as_str() != state.valid_refresh.as_deref() {
                    let (status, code, description) = state.refusal;
                    refused(status, code, description)
                } else {
                    // The old refresh token stops working at once, before the answer goes out.
                    let rotate = state.rotate;
                    Json(issue(&mut state, rotate)).into_response()
                };

                (state.refresh_delay, state.refresh_gate.clone(), answer)
            }
            _ => return refused(StatusCode::BAD_REQUEST, "unsupported_grant_type", "Unsupported grant type"),
        }
    };

    tokio::time::sleep(delay).await;

    if let Some(gate) = gate {
        gate.notified().await;
    }

    answer
}

async fn sites(axum::extract::State(fake): axum::extract::State<FakeAtlassian>, headers: HeaderMap) -> Response {
    let state = fake.state();
    let token = headers.get("authorization").and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("Bearer ")).unwrap_or("");

    if !state.access_tokens.iter().any(|known| known == token) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "code": 401, "message": "Unauthorized" }))).into_response();
    }

    Json(state.sites.clone()).into_response()
}
