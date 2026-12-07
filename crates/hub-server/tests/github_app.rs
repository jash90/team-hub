//! The instance's GitHub App against a stand-in GitHub: registering it from a manifest,
//! claiming an installation, its webhook, and the installation tokens synchronisation uses.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::Path;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use common::{test_app, Client};
use hmac::{Hmac, Mac};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use ring::signature::{KeyPair, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{json, Value};
use sha2::Sha256;

const PEM: &str = include_str!("fixtures/github-app.pem");
const CLIENT_ID: &str = "Iv1.test";
const WEBHOOK_SECRET: &str = "app-webhook-secret";
const INSTANCE_TOKEN: &str = "Bearer ghp_test_token";

/// What the stand-in GitHub was asked, and how it answers.
struct Seen {
    tokens_minted: u32,
    token_minutes: i64,
    /// The installations the person's user token reaches.
    user_installations: Vec<i64>,
    /// (repository, Authorization header) of every repository call.
    calls: Vec<(String, String)>,
    /// How many times in a row listing an installation's repositories fails.
    listing_failures: u32,
    /// The body of every request for an installation token.
    token_requests: Vec<Value>,
}

type Shared = Arc<Mutex<Seen>>;

fn authorization(headers: &HeaderMap) -> String {
    headers.get("authorization").and_then(|value| value.to_str().ok()).unwrap_or("").to_string()
}

/// A JWT signed with the app's key, issued by the app, living at most ten minutes.
fn signed_by_app(headers: &HeaderMap) -> bool {
    let header = authorization(headers);
    let Some(token) = header.strip_prefix("Bearer ") else { return false };
    let parts: Vec<&str> = token.split('.').collect();

    if parts.len() != 3 {
        return false;
    }

    let body: String = PEM.lines().filter(|line| !line.starts_with("-----")).collect();
    let key = RsaKeyPair::from_der(&STANDARD.decode(body).unwrap()).unwrap();
    let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public_key().as_ref().to_vec());
    let signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap_or_default();
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap_or_default()).unwrap_or(Value::Null);
    let lifetime = claims["exp"].as_i64().unwrap_or(0) - claims["iat"].as_i64().unwrap_or(0);

    public.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature).is_ok() && claims["iss"] == CLIENT_ID && lifetime <= 600
}

fn unauthorized() -> (StatusCode, Json<Value>) {
    (StatusCode::UNAUTHORIZED, Json(json!({ "message": "Bad credentials" })))
}

/// Records a repository call; the instance token or an installation token is accepted.
fn repository_call(seen: &Shared, repo: String, headers: &HeaderMap, answer: Value) -> (StatusCode, Json<Value>) {
    let auth = authorization(headers);

    if auth != INSTANCE_TOKEN && !auth.starts_with("Bearer ghs_") {
        return unauthorized();
    }

    seen.lock().unwrap().calls.push((repo, auth));

    (StatusCode::OK, Json(answer))
}

/// GitHub's API and its web pages under one address.
async fn fake_github() -> (String, Shared) {
    let seen: Shared =
        Arc::new(Mutex::new(Seen { tokens_minted: 0, token_minutes: 60, user_installations: Vec::new(), calls: Vec::new(), listing_failures: 0, token_requests: Vec::new() }));
    let (users, tokens, repos, pulls, branches, commits, refs, new_refs, listings) =
        (seen.clone(), seen.clone(), seen.clone(), seen.clone(), seen.clone(), seen.clone(), seen.clone(), seen.clone(), seen.clone());
    let router = Router::new()
        .route(
            "/app-manifests/{code}/conversions",
            post(|Path(code): Path<String>| async move {
                if code != "good" {
                    return (StatusCode::NOT_FOUND, Json(json!({ "message": "Not Found" })));
                }

                (
                    StatusCode::CREATED,
                    Json(json!({
                        "id": 77, "slug": "team-hub-test", "name": "team-hub (hub.example)", "client_id": CLIENT_ID,
                        "client_secret": "client-secret", "webhook_secret": WEBHOOK_SECRET, "pem": PEM,
                        "owner": { "login": "acme" }, "html_url": "https://github.com/apps/team-hub-test"
                    })),
                )
            }),
        )
        .route(
            "/login/oauth/access_token",
            post(|Json(body): Json<Value>| async move {
                if body["client_id"] == CLIENT_ID && body["client_secret"] == "client-secret" && body["code"] == "user-code" {
                    Json(json!({ "access_token": "ghu_user", "token_type": "bearer" }))
                } else {
                    Json(json!({ "error": "bad_verification_code" }))
                }
            }),
        )
        .route(
            "/user/installations",
            get(move |headers: HeaderMap| async move {
                if authorization(&headers) != "Bearer ghu_user" {
                    return unauthorized();
                }

                let ids = users.lock().unwrap().user_installations.clone();

                (StatusCode::OK, Json(json!({ "total_count": ids.len(), "installations": ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>() })))
            }),
        )
        .route(
            "/app/installations/{id}",
            get(|Path(id): Path<i64>, headers: HeaderMap| async move {
                if !signed_by_app(&headers) {
                    return unauthorized();
                }

                (StatusCode::OK, Json(json!({ "id": id, "account": { "login": "acme", "type": "Organization" }, "repository_selection": "selected", "suspended_at": null })))
            }),
        )
        .route(
            "/app/installations/{id}/access_tokens",
            post(move |headers: HeaderMap, body: Option<Json<Value>>| async move {
                if !signed_by_app(&headers) {
                    return unauthorized();
                }

                let mut seen = tokens.lock().unwrap();
                seen.token_requests.push(body.map_or(Value::Null, |Json(body)| body));
                seen.tokens_minted += 1;
                let expires = chrono::Utc::now() + chrono::Duration::minutes(seen.token_minutes);

                (StatusCode::CREATED, Json(json!({ "token": format!("ghs_{}", seen.tokens_minted), "expires_at": expires.to_rfc3339() })))
            }),
        )
        .route(
            "/installation/repositories",
            get(move |headers: HeaderMap| async move {
                if !authorization(&headers).starts_with("Bearer ghs_") {
                    return unauthorized();
                }

                let mut seen = listings.lock().unwrap();

                if seen.listing_failures > 0 {
                    seen.listing_failures -= 1;

                    return (StatusCode::BAD_GATEWAY, Json(json!({ "message": "Server Error" })));
                }

                (StatusCode::OK, Json(json!({ "total_count": 1, "repositories": [{ "id": 101, "full_name": "acme/web", "default_branch": "trunk" }] })))
            }),
        )
        .route(
            "/repos/{owner}/{repo}",
            get(move |Path((owner, repo)): Path<(String, String)>, headers: HeaderMap| async move {
                repository_call(&repos, format!("{owner}/{repo}"), &headers, json!({ "default_branch": "trunk" }))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/pulls",
            get(move |Path((owner, repo)): Path<(String, String)>, headers: HeaderMap| async move { repository_call(&pulls, format!("{owner}/{repo}"), &headers, json!([])) }),
        )
        .route(
            "/repos/{owner}/{repo}/branches",
            get(move |Path((owner, repo)): Path<(String, String)>, headers: HeaderMap| async move {
                repository_call(&branches, format!("{owner}/{repo}"), &headers, json!([]))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/commits",
            get(move |Path((owner, repo)): Path<(String, String)>, headers: HeaderMap| async move {
                repository_call(&commits, format!("{owner}/{repo}"), &headers, json!([]))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/git/ref/heads/{branch}",
            get(move |Path((owner, repo, _)): Path<(String, String, String)>, headers: HeaderMap| async move {
                repository_call(&refs, format!("{owner}/{repo}"), &headers, json!({ "object": { "sha": "tip" } }))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/git/refs",
            post(move |Path((owner, repo)): Path<(String, String)>, headers: HeaderMap, Json(body): Json<Value>| async move {
                repository_call(&new_refs, format!("{owner}/{repo}"), &headers, body)
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();

    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    (format!("http://{address}"), seen)
}

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Hub {
    app: App,
    admin: Client,
    github: String,
    seen: Shared,
    deliveries: u32,
}

fn parameter(location: &str, name: &str) -> Option<String> {
    location.split(['?', '&']).find_map(|pair| pair.strip_prefix(&format!("{name}="))).map(String::from)
}

impl Hub {
    /// An instance at a public address with project WEB, repositories acme/web and acme/api
    /// connected the old way, and an instance token.
    async fn new() -> Self {
        let (github, seen) = fake_github().await;
        let directory = std::env::temp_dir().join(format!("team-hub-github-app-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&directory);
        let config = Config { base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) };
        let app = App::new(config, modules()).unwrap();
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(false).await;
        admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
        admin.post("/api/m/github/projects/WEB/repos", json!({ "fullName": "acme/web" })).await;
        admin.post("/api/m/github/projects/WEB/repos", json!({ "fullName": "acme/api" })).await;
        admin.put("/api/m/github/settings", json!({ "apiUrl": github, "token": "ghp_test_token" })).await;

        Self { app, admin, github, seen, deliveries: 0 }
    }

    async fn register(&mut self) -> Value {
        let started = self.admin.post("/api/m/github/app/manifest", json!({ "webUrl": self.github })).await;
        let state = started["state"].as_str().unwrap().to_string();
        assert_eq!(started["action"], format!("{}/settings/apps/new?state={state}", self.github));

        let (status, location) = self.admin.visit(&format!("/hooks/github/app/created?code=good&state={state}")).await;
        assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/settings/github?app=created")));

        started
    }

    /// Installs the app as `client`: GitHub's setup redirect, then the authorization; returns
    /// where the person lands at the end.
    async fn install_as(client: &mut Client, github: &str, installation: i64) -> String {
        let (status, location) = client.visit(&format!("/hooks/github/app/setup?installation_id={installation}&setup_action=install")).await;
        let location = location.unwrap();
        assert_eq!(status, StatusCode::SEE_OTHER);

        if !location.starts_with(github) {
            return location;
        }

        assert!(location.starts_with(&format!("{github}/login/oauth/authorize?client_id={CLIENT_ID}&state=")), "{location}");
        assert!(location.ends_with("redirect_uri=https%3A%2F%2Fhub.example%2Fhooks%2Fgithub%2Fapp%2Fauthorized"), "{location}");
        let state = parameter(&location, "state").unwrap();

        client.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await.1.unwrap()
    }

    async fn install(&mut self, installation: i64) -> String {
        let github = self.github.clone();

        Self::install_as(&mut self.admin, &github, installation).await
    }

    async fn event_as(&mut self, event: &str, payload: &Value, secret: &str, path: &str) -> (StatusCode, Value) {
        self.deliveries += 1;
        let body = payload.to_string().into_bytes();
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(&body);
        let headers = [
            ("x-github-event", event.to_string()),
            ("x-github-delivery", format!("delivery-{}", self.deliveries)),
            ("x-hub-signature-256", format!("sha256={}", hex::encode(mac.finalize().into_bytes()))),
        ];

        self.admin.send_raw(path, &headers, body).await
    }

    async fn event(&mut self, event: &str, payload: Value) -> String {
        let (status, answer) = self.event_as(event, &payload, WEBHOOK_SECRET, "/hooks/github/app/events").await;
        assert_eq!(status, StatusCode::OK, "{event}: {answer}");

        answer["outcome"].as_str().unwrap().to_string()
    }

    async fn installations(&mut self) -> Vec<Value> {
        self.admin.get("/api/m/github/app").await["installations"].as_array().unwrap().clone()
    }

    async fn repo(&mut self, full_name: &str) -> Value {
        let code = self.admin.get("/api/m/github/projects/WEB").await;

        code["repos"].as_array().unwrap().iter().find(|repo| repo["fullName"] == full_name).unwrap().clone()
    }

    async fn sync(&mut self, full_name: &str) -> String {
        let id = self.repo(full_name).await["id"].as_i64().unwrap();
        self.seen.lock().unwrap().calls.clear();
        self.admin.post(&format!("/api/m/github/repos/{id}/sync"), json!({})).await;
        let calls = &self.seen.lock().unwrap().calls;
        let tokens: Vec<&String> = calls.iter().map(|(_, auth)| auth).collect();
        assert!(tokens.windows(2).all(|pair| pair[0] == pair[1]), "one sync, one token: {tokens:?}");

        tokens[0].clone()
    }
}

fn push(repo: &str, installation: Option<i64>, branch: &str) -> Value {
    let mut payload =
        json!({ "ref": format!("refs/heads/{branch}"), "after": "abc", "created": true, "commits": [], "repository": { "full_name": repo } });

    if let Some(id) = installation {
        payload["installation"] = json!({ "id": id });
    }

    payload
}

fn installation(id: i64, action: &str) -> Value {
    json!({
        "action": action,
        "installation": { "id": id, "account": { "login": "acme", "type": "Organization" }, "repository_selection": "selected", "suspended_at": null },
        "repositories": [{ "id": 101, "full_name": "acme/web" }]
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_registers_the_app_from_a_manifest() {
    let mut local = Client::new(build_router(test_app(modules())));
    local.setup(false).await;
    assert_eq!(
        local.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({}))).await,
        StatusCode::CONFLICT,
        "GitHub cannot send anything to localhost"
    );

    let mut hub = Hub::new().await;
    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    assert_eq!(member.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(member.refused(Method::GET, "/api/m/github/app", None).await, StatusCode::FORBIDDEN);
    assert_eq!(
        hub.admin.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({ "organization": "acme/../x" }))).await,
        StatusCode::BAD_REQUEST
    );

    // GitHub pings a new app before team-hub has its secret: answered, and nothing else is read.
    let ping = hub.event_as("ping", &json!({ "zen": "Hi" }), "no secret yet", "/hooks/github/app/events").await;
    assert_eq!((ping.0, ping.1["outcome"].as_str()), (StatusCode::OK, Some("pong")));
    let early = hub.event_as("push", &push("acme/web", Some(5), "x"), "no secret yet", "/hooks/github/app/events").await;
    assert_eq!(early.0, StatusCode::SERVICE_UNAVAILABLE);

    let organization = hub.admin.post("/api/m/github/app/manifest", json!({ "organization": "acme", "webUrl": hub.github })).await;
    assert!(organization["action"].as_str().unwrap().starts_with(&format!("{}/organizations/acme/settings/apps/new?state=", hub.github)));

    let (_, location) = hub.admin.visit("/hooks/github/app/created?code=good&state=forged").await;
    assert!(location.unwrap().starts_with("/settings/github?error="), "a state team-hub did not hand out is refused");
    let state = organization["state"].as_str().unwrap();
    let (_, location) = member.visit(&format!("/hooks/github/app/created?code=good&state={state}")).await;
    assert!(location.unwrap().starts_with("/settings/github?error="), "only an administrator finishes it");

    let started = hub.register().await;
    let manifest: Value = serde_json::from_str(started["manifest"].as_str().unwrap()).unwrap();
    assert_eq!(manifest["hook_attributes"]["url"], "https://hub.example/hooks/github/app/events");
    assert_eq!(manifest["setup_url"], "https://hub.example/hooks/github/app/setup");
    assert_eq!(manifest["callback_urls"], json!(["https://hub.example/hooks/github/app/authorized"]));
    assert_eq!(manifest["public"], true, "other GitHub accounts must be able to install it");
    assert_eq!(manifest["request_oauth_on_install"], false, "that redirect would drop team-hub's state");
    assert!(manifest["default_permissions"].get("workflows").is_none(), "CI files stay out of reach");
    assert_eq!(manifest["default_permissions"]["contents"], "write");

    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/created?code=good&state={}", started["state"].as_str().unwrap())).await;
    assert!(location.unwrap().starts_with("/settings/github?error="), "a state is used once");

    let app = hub.admin.get("/api/m/github/app").await;
    assert_eq!((app["registered"].as_bool(), app["slug"].as_str()), (Some(true), Some("team-hub-test")));
    assert!(app["privateKeyHint"].is_string());
    assert_eq!(app["installUrl"], format!("{}/apps/team-hub-test/installations/new", hub.github));
    assert_eq!(hub.admin.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({}))).await, StatusCode::CONFLICT, "one app per instance");
    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/created?code=good&state={state}")).await;
    assert!(location.unwrap().starts_with("/settings/github?error="), "a registration started earlier does not replace the app");

    let removed = hub.admin.delete("/api/m/github/app").await;
    assert_eq!((removed["registered"].as_bool(), removed["privateKeyHint"].is_null()), (Some(false), true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_enterprise_address_brings_its_api_address_with_it() {
    let directory = std::env::temp_dir().join(format!("team-hub-github-app-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) };
    let mut admin = Client::new(build_router(App::new(config, modules()).unwrap()));
    admin.setup(false).await;

    admin.post("/api/m/github/app/manifest", json!({ "webUrl": "https://ghes.example/" })).await;

    assert_eq!(admin.get("/api/m/github/settings").await["apiUrl"], "https://ghes.example/api/v3", "the manifest code goes to the same host");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_is_offered_the_repositories_the_app_reaches() {
    let mut hub = Hub::new().await;
    hub.admin.post("/api/projects", json!({ "key": "OPS", "name": "Ops" })).await;
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5];
    assert_eq!(hub.admin.get("/api/m/github/projects/OPS/repo-suggestions").await, json!([]));

    hub.install(5).await;
    assert_eq!(hub.admin.get("/api/m/github/projects/OPS/repo-suggestions").await, json!(["acme/web"]));
    assert_eq!(
        hub.admin.get("/api/m/github/projects/WEB/repo-suggestions").await,
        json!(["acme/api", "acme/web"]),
        "the project's own first, once each"
    );
    assert_eq!(hub.admin.refused(Method::GET, "/api/m/github/projects/NOPE/repo-suggestions", None).await, StatusCode::NOT_FOUND);

    hub.admin.delete("/api/m/github/app/installations/5").await;
    assert_eq!(hub.admin.get("/api/m/github/projects/OPS/repo-suggestions").await, json!([]), "an installation nobody claims is not offered");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_is_claimed_only_by_someone_whose_github_account_reaches_it() {
    let mut hub = Hub::new().await;
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5];

    let landed = hub.install(99).await;
    assert!(landed.starts_with("/settings/github?error=Your%20GitHub%20account%20cannot%20see"), "{landed}");
    assert!(hub.installations().await.is_empty(), "a forged installation number claims nothing");

    let (_, location) = hub.admin.visit("/hooks/github/app/setup?setup_action=request").await;
    assert_eq!(location.as_deref(), Some("/settings/github?installed=requested"), "an organization owner still has to approve it");

    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    let github = hub.github.clone();
    assert!(Hub::install_as(&mut member, &github, 5).await.starts_with("/settings/github?error="), "only an administrator claims");

    // A state another administrator was handed does not work for, nor is spent by, someone else.
    let (mut other, other_id) = hub.admin.member("Olga Admin", "olga@example.com").await;
    hub.admin.patch(&format!("/api/users/{other_id}"), json!({ "role": "admin" })).await;
    let (_, location) = hub.admin.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await;
    let state = parameter(&location.unwrap(), "state").unwrap();
    let (_, location) = other.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await;
    assert!(
        location.unwrap().starts_with("/settings/github?error=This%20connection%20did%20not%20start"),
        "another administrator's state is refused"
    );
    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/authorized?code=wrong&state={state}")).await;
    assert!(location.unwrap().starts_with("/settings/github?error=GitHub%20did%20not%20accept"), "a bad code is GitHub's refusal");

    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    let installations = hub.installations().await;
    assert_eq!(installations.len(), 1);
    assert_eq!(
        (
            installations[0]["id"].as_i64(),
            installations[0]["state"].as_str(),
            installations[0]["repos"].as_i64(),
            installations[0]["claimedBy"].as_str()
        ),
        (Some(5), Some("connected"), Some(1), Some("Bartek Admin"))
    );

    let disconnected = hub.admin.delete("/api/m/github/app/installations/5").await;
    assert_eq!(disconnected["installations"][0]["state"], "unclaimed");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_app_webhook_reads_only_claimed_installations_and_the_repositories_they_reach() {
    let mut hub = Hub::new().await;
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5];

    assert_eq!(hub.event_as("push", &push("acme/web", Some(5), "x"), "not the secret", "/hooks/github/app/events").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(hub.event("ping", json!({ "zen": "Keep it simple" })).await, "pong");

    // GitHub reports the installation before the person is back in team-hub.
    assert_eq!(hub.event("installation", installation(5, "created")).await, "installation created");
    assert!(hub.installations().await.is_empty(), "nobody claimed it, so no organization lists it");
    assert_eq!(hub.event("push", push("acme/web", Some(5), "feature/a")).await, "ignored: unknown installation");
    assert_eq!(hub.repo("acme/web").await["branches"], 0);

    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    assert_eq!(hub.event("installation", installation(5, "created")).await, "installation created");
    assert_eq!(hub.installations().await[0]["state"], "connected", "a report after the claim keeps it");

    assert!(hub.event("push", push("acme/web", Some(5), "feature/a")).await.starts_with("branch"));
    assert_eq!(hub.repo("acme/web").await["branches"], 1);
    assert_eq!(hub.event("push", push("acme/api", Some(5), "feature/b")).await, "ignored: the installation does not reach this repository");
    assert_eq!(hub.event("push", push("acme/web", Some(6), "feature/c")).await, "ignored: unknown installation");
    assert_eq!(hub.event("push", push("acme/web", None, "feature/c")).await, "ignored: no installation in the payload");

    let payload = push("acme/web", Some(5), "feature/d");
    let (_, first) = hub.event_as("push", &payload, WEBHOOK_SECRET, "/hooks/github/app/events").await;
    hub.deliveries -= 1;
    let (_, again) = hub.event_as("push", &payload, WEBHOOK_SECRET, "/hooks/github/app/events").await;
    assert!(first["outcome"].as_str().unwrap().starts_with("branch"), "{first}");
    assert_eq!(again["outcome"], "duplicate");

    let added = json!({
        "action": "added",
        "installation": installation(5, "")["installation"],
        "repositories_added": [{ "id": 102, "full_name": "acme/api" }],
        "repositories_removed": []
    });
    assert_eq!(hub.event("installation_repositories", added).await, "repositories added");
    assert!(hub.event("push", push("acme/api", Some(5), "feature/b")).await.starts_with("branch"));

    // Moving to "all repositories" and back names no repository it took away: the list is read
    // again from GitHub, which now reaches acme/web alone.
    let mut everything = installation(5, "");
    everything["installation"]["repository_selection"] = json!("all");
    let switched = json!({ "action": "added", "installation": everything["installation"], "repositories_added": [], "repositories_removed": [] });
    hub.seen.lock().unwrap().listing_failures = 10;
    let (status, _) = hub.event_as("installation_repositories", &switched, WEBHOOK_SECRET, "/hooks/github/app/events").await;
    assert_ne!(status, StatusCode::OK, "GitHub did not answer, so the delivery fails and is sent again");
    hub.deliveries -= 1;
    hub.seen.lock().unwrap().listing_failures = 0;
    assert_eq!(hub.event("installation_repositories", switched).await, "repositories read again");
    assert_eq!(hub.event("push", push("acme/api", Some(5), "feature/f")).await, "ignored: the installation does not reach this repository");

    // A repository made later is not named by any installation event; its own event adds it,
    // and a rename or a deletion follows it.
    let made =
        |action: &str, full_name: &str| json!({ "action": action, "installation": { "id": 5 }, "repository": { "id": 103, "full_name": full_name } });
    let reach = "ignored: the installation does not reach this repository";
    assert_eq!(hub.event("push", push("acme/new", Some(5), "x")).await, reach);
    assert_eq!(hub.event("repository", made("created", "acme/new")).await, "repository recorded");
    assert_ne!(hub.event("push", push("acme/new", Some(5), "x")).await, reach);
    assert_eq!(hub.event("repository", made("renamed", "acme/newer")).await, "repository recorded");
    assert_eq!(hub.event("push", push("acme/new", Some(5), "x")).await, reach);
    assert_ne!(hub.event("push", push("acme/newer", Some(5), "x")).await, reach);
    assert_eq!(hub.event("repository", made("deleted", "acme/newer")).await, "repository removed");
    assert_eq!(hub.event("push", push("acme/newer", Some(5), "x")).await, reach);

    assert_eq!(hub.event("installation", installation(5, "deleted")).await, "installation removed");
    assert_eq!(hub.installations().await[0]["state"], "removed");
    assert_eq!(hub.event("push", push("acme/web", Some(5), "feature/e")).await, "ignored: unknown installation");

    // Deliveries can arrive out of order: one sent before the removal does not bring it back.
    assert_eq!(hub.event("installation", installation(5, "suspend")).await, "installation suspended");
    assert_eq!(hub.installations().await[0]["state"], "removed");
    assert_eq!(hub.event("push", push("acme/web", Some(5), "feature/e")).await, "ignored: unknown installation");
}

#[tokio::test(flavor = "multi_thread")]
async fn synchronisation_uses_the_installation_token_for_its_repositories_and_renews_it() {
    let mut hub = Hub::new().await;
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5];
    // GitHub hands out tokens about to expire; one of those is not reused.
    hub.seen.lock().unwrap().token_minutes = 4;
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    hub.event("installation", installation(5, "created")).await;

    let before = hub.seen.lock().unwrap().tokens_minted;
    assert!(hub.sync("acme/web").await.starts_with("Bearer ghs_"));
    assert!(hub.sync("acme/web").await.starts_with("Bearer ghs_"));
    assert_eq!(hub.seen.lock().unwrap().tokens_minted - before, 2);

    hub.seen.lock().unwrap().token_minutes = 60;
    let before = hub.seen.lock().unwrap().tokens_minted;
    let first = hub.sync("acme/web").await;
    assert_eq!(hub.sync("acme/web").await, first, "a fresh token is kept for the hour");
    assert_eq!(hub.seen.lock().unwrap().tokens_minted - before, 1);

    assert_eq!(hub.sync("acme/api").await, INSTANCE_TOKEN, "a repository the app does not reach keeps the instance token");

    // Branches go through the app too; a repository it does not reach keeps the instance token.
    let issue = hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await["key"].as_str().unwrap().to_string();
    for (full_name, token) in [("acme/web", "Bearer ghs_"), ("acme/api", INSTANCE_TOKEN)] {
        let repo = hub.repo(full_name).await["id"].as_i64().unwrap();
        hub.seen.lock().unwrap().calls.clear();
        hub.admin.post(&format!("/api/m/github/issues/{issue}/branch"), json!({ "repoId": repo, "name": format!("{issue}-card") })).await;
        let calls = hub.seen.lock().unwrap().calls.clone();
        assert!(!calls.is_empty() && calls.iter().all(|(_, auth)| auth.starts_with(token)), "{full_name}: {calls:?}");
    }

    hub.event("installation", installation(5, "deleted")).await;
    assert_eq!(hub.sync("acme/web").await, INSTANCE_TOKEN, "an uninstalled app hands the repository back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_webhook_is_skipped_for_a_repository_the_app_reaches() {
    let mut hub = Hub::new().await;
    let secret = hub.admin.post("/api/m/github/settings/webhook-secret", json!({})).await["secret"].as_str().unwrap().to_string();
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5];
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");

    let (_, through_app) = hub.event_as("push", &push("acme/web", None, "feature/a"), &secret, "/hooks/github").await;
    assert_eq!(through_app["outcome"], "ignored: this repository sends events through the GitHub App");
    assert_eq!(hub.repo("acme/web").await["branches"], 0);

    let (_, manual) = hub.event_as("push", &push("acme/api", None, "feature/b"), &secret, "/hooks/github").await;
    assert!(manual["outcome"].as_str().unwrap().starts_with("branch"), "{manual}");

    assert_eq!(hub.admin.get("/api/m/github/app").await["manualWebhooks"], json!(["acme/web"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_serves_only_the_organization_that_claimed_it() {
    let mut hub = Hub::new().await;
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5, 7];
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    let app = hub.app.clone();
    let github = hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;

    // The app's registration, the instance's token and the manual webhook are the instance's.
    assert_eq!(second.get("/api/m/github/settings").await["tokenHint"], Value::Null, "the instance's token does not serve organization 2");
    for (method, path, body) in [
        (Method::PUT, "/api/m/github/settings", Some(json!({ "token": "ghp_theirs" }))),
        (Method::POST, "/api/m/github/settings/webhook-secret", Some(json!({}))),
        (Method::POST, "/api/m/github/app/manifest", Some(json!({ "webUrl": github }))),
        (Method::DELETE, "/api/m/github/app", None),
    ] {
        assert_eq!(second.refused(method, path, body).await, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(hub.admin.get("/api/m/github/settings").await["tokenHint"].is_string());
    assert!(second.get("/api/m/github/app").await["installUrl"].is_string(), "organization 2 still installs the instance's app");

    assert_eq!(second.get("/api/m/github/projects/OTH/repo-suggestions").await, json!([]), "nor are the repositories it reaches");
    for (method, path) in [(Method::DELETE, "/api/m/github/app/installations/5"), (Method::POST, "/api/m/github/app/installations/5/refresh")] {
        let theirs = second.send(method.clone(), path, None).await;
        let nowhere = second.send(method, &path.replace('5', "9999"), None).await;
        assert_eq!(theirs, nowhere, "{path}: another company's installation answers like a missing one");
    }
    let refused = Hub::install_as(&mut second, &github, 5).await;
    assert!(refused.starts_with("/settings/github?error=Another%20organization"), "{refused}");
    assert_eq!(hub.installations().await[0]["state"], "connected", "and keeps it");
    let mut suspended = installation(5, "suspend");
    suspended["installation"]["suspended_at"] = json!("2026-12-01T00:00:00Z");
    assert_eq!(hub.event("installation", suspended).await, "installation suspended");
    assert_eq!(hub.installations().await[0]["state"], "suspended");
    let refused = Hub::install_as(&mut second, &github, 5).await;
    assert!(refused.starts_with("/settings/github?error=Another%20organization"), "also while GitHub has it suspended: {refused}");
    assert_eq!(hub.event("installation", installation(5, "unsuspend")).await, "installation resumed");

    // Without an installation of its own organization 2 does not call GitHub: the instance's token
    // is organization 1's.
    second.post("/api/m/github/projects/OTH/repos", json!({ "fullName": "acme/other" })).await;
    let code = second.get("/api/m/github/projects/OTH").await;
    let other_repo = code["repos"][0]["id"].as_i64().unwrap();
    hub.seen.lock().unwrap().calls.clear();
    assert_eq!(second.refused(Method::POST, &format!("/api/m/github/repos/{other_repo}/sync"), Some(json!({}))).await, StatusCode::CONFLICT);
    assert!(hub.seen.lock().unwrap().calls.is_empty(), "no call with the instance's token");

    // Organization 2's own installation reaches acme/web too, a repository of organization 1.
    assert_eq!(Hub::install_as(&mut second, &github, 7).await, "/settings/github?installed=acme");
    assert_eq!(second.get("/api/m/github/projects/OTH/repo-suggestions").await, json!(["acme/other", "acme/web"]));
    assert_eq!(hub.installations().await.len(), 1);

    let branches = hub.repo("acme/web").await["branches"].clone();
    assert_eq!(hub.event("push", push("acme/web", Some(7), "feature/theirs")).await, "ignored: this repository is not connected to a project");
    assert_eq!(hub.repo("acme/web").await["branches"], branches, "organization 2's delivery does not reach organization 1's repository");
    let logged = |deliveries: &Value| deliveries.as_array().unwrap().iter().any(|delivery| delivery["outcome"].as_str().unwrap().contains("not connected"));
    assert!(logged(&second.get("/api/m/github/deliveries").await), "the delivery is in the log of the organization it came for");
    assert!(!logged(&hub.admin.get("/api/m/github/deliveries").await), "and in no other");

    hub.admin.delete("/api/m/github/app/installations/5").await;
    assert_eq!(hub.sync("acme/web").await, INSTANCE_TOKEN, "organization 2's installation does not call GitHub for organization 1");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_unfinished_installation_sends_is_shown_to_nobody_until_its_organization_finishes() {
    let mut hub = Hub::new().await;
    hub.register().await;
    let app = hub.app.clone();
    let github = hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;

    // Organization 2's administrator installs the app on GitHub and leaves at the sign-in.
    let (_, location) = second.visit("/hooks/github/app/setup?installation_id=7&setup_action=install").await;
    assert!(location.unwrap().starts_with(&format!("{github}/login/oauth/authorize")));
    assert_eq!(hub.event("ping", json!({ "zen": "Keep it simple" })).await, "pong");
    assert_eq!(hub.event("installation", installation(7, "created")).await, "installation created");
    assert_eq!(hub.event("push", push("acme/web", Some(7), "feature/theirs")).await, "ignored: unknown installation");

    let outcomes = |deliveries: Value| -> Vec<String> {
        deliveries.as_array().unwrap().iter().map(|delivery| delivery["outcome"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(outcomes(hub.admin.get("/api/m/github/deliveries").await), Vec::<String>::new(), "not even the instance's organization sees them");
    assert_eq!(outcomes(second.get("/api/m/github/deliveries").await), Vec::<String>::new());

    // It is told to finish, and nobody else is.
    let unfinished = second.get("/api/m/github/app").await["unfinished"].clone();
    assert_eq!(unfinished.as_array().map(Vec::len), Some(1), "{unfinished}");
    assert_eq!(
        (&unfinished[0]["installationId"], &unfinished[0]["startedBy"], &unfinished[0]["finishUrl"]),
        (&json!(7), &json!("Olga Other"), &json!("/hooks/github/app/setup?installation_id=7&setup_action=install"))
    );
    assert_eq!(hub.admin.get("/api/m/github/app").await["unfinished"], json!([]));

    // Once finished, what the installation sent is its log; the ping stays nobody's.
    hub.seen.lock().unwrap().user_installations = vec![7];
    assert_eq!(Hub::install_as(&mut second, &github, 7).await, "/settings/github?installed=acme");
    assert_eq!(second.get("/api/m/github/app").await["unfinished"], json!([]));
    second.visit("/hooks/github/app/setup?installation_id=7&setup_action=install").await;
    assert_eq!(second.get("/api/m/github/app").await["unfinished"], json!([]), "a connected installation started again is not unfinished");
    assert_eq!(outcomes(second.get("/api/m/github/deliveries").await), ["ignored: unknown installation", "installation created"]);
    assert_eq!(outcomes(hub.admin.get("/api/m/github/deliveries").await), Vec::<String>::new());

    // A number another organization has connected is unfinished like any other.
    let unfinished_ids = |state: Value| -> Vec<i64> { state["unfinished"].as_array().unwrap().iter().map(|row| row["installationId"].as_i64().unwrap()).collect() };
    hub.seen.lock().unwrap().user_installations = vec![5, 7];
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    second.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await;
    second.visit("/hooks/github/app/setup?installation_id=9999&setup_action=install").await;
    let mut started = unfinished_ids(second.get("/api/m/github/app").await);
    started.sort();
    assert_eq!(started, [5, 9999]);

    // What it sends once disconnected waits for whoever claims it next.
    hub.admin.delete("/api/m/github/app/installations/5").await;
    assert_eq!(hub.event("push", push("acme/web", Some(5), "feature/gap")).await, "ignored: unknown installation");
    assert_eq!(outcomes(hub.admin.get("/api/m/github/deliveries").await), Vec::<String>::new(), "not the organization that let it go");
    assert_eq!(Hub::install_as(&mut second, &github, 5).await, "/settings/github?installed=acme");
    assert_eq!(outcomes(second.get("/api/m/github/deliveries").await).first().map(String::as_str), Some("ignored: unknown installation"));
    assert_eq!(unfinished_ids(second.get("/api/m/github/app").await), [9999]);
}

/// A client that sends the person's API token instead of their session.
async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().expect("a token").to_string();
    let mut client = Client::new(person.router.clone());
    client.bearer = Some(token);

    client
}

/// Queues a run of `issue` in `repo` for whoever claims it, lets `runner` claim it, and returns
/// the run's id and what the claim brought.
async fn claimed_run(requester: &mut Client, runner: &mut Client, runner_id: &str, issue: &str, repo: &str) -> (i64, Value) {
    let run = requester.post(&format!("/api/m/agents/issues/{issue}/runs"), json!({ "kind": "implement", "repo": repo, "onRunner": runner_id })).await;
    let claimed = runner.post("/api/m/agents/runs/claim", json!({ "runnerId": runner_id, "kinds": ["implement"] })).await;
    assert_eq!(claimed["run"]["id"], run["id"], "{claimed}");

    (run["id"].as_i64().unwrap(), claimed["credentials"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_runner_gets_a_token_for_the_repository_of_its_work_alone() {
    let mut hub = Hub::new().await;
    hub.register().await;
    hub.seen.lock().unwrap().user_installations = vec![5];
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    hub.event("installation", installation(5, "created")).await;
    hub.admin.put("/api/me/keys/github_token", json!({ "value": "ghp_admin_0001" })).await;
    hub.admin.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-admin-0001" })).await;
    hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await;
    hub.admin.post("/api/projects", json!({ "key": "OTH", "name": "Other" })).await;
    hub.admin.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Elsewhere" })).await;
    let mut cloud = with_token(&mut hub.admin).await;
    let beat = json!({ "runnerId": "cloud-1", "name": "Cloud 1", "kinds": ["implement"], "version": "0.1.0", "interactive": false, "shared": true });
    cloud.post("/api/m/agents/runners/heartbeat", beat).await;

    // The app reaches acme/web: a token for that repository and its contents, for the hour.
    let (run, credentials) = claimed_run(&mut hub.admin, &mut cloud, "cloud-1", "WEB-1", "acme/web").await;
    let first = credentials["githubToken"].as_str().unwrap().to_string();
    assert!(first.starts_with("ghs_") && credentials["githubTokenExpiresAt"].is_string(), "{credentials}");
    // It is told where the repository is cloned from: the GitHub the app was made on.
    let git_base = json!(hub.github.trim_end_matches('/'));
    assert_eq!(credentials["gitBase"], git_base);
    assert_eq!(hub.seen.lock().unwrap().token_requests.last(), Some(&json!({ "repositories": ["web"], "permissions": { "contents": "write" } })));

    // Before it runs out, the runner holding the run asks for another; nobody else may.
    let renewed = cloud.post(&format!("/api/m/agents/runs/{run}/git-token"), json!({})).await;
    assert!(renewed["githubToken"].as_str().is_some_and(|token| token.starts_with("ghs_") && token != first), "{renewed}");
    let (mut anna, _) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    assert_eq!(anna.refused(Method::POST, &format!("/api/m/agents/runs/{run}/git-token"), Some(json!({}))).await, StatusCode::FORBIDDEN);

    // A repository the app does not reach, one not connected to the project, and one connected
    // to another project: the requester's own key, and nothing is asked of the app.
    let before = hub.seen.lock().unwrap().tokens_minted;
    for (issue, repo) in [("WEB-1", "acme/api"), ("WEB-1", "evil/elsewhere"), ("OTH-1", "acme/web")] {
        let (_, credentials) = claimed_run(&mut hub.admin, &mut cloud, "cloud-1", issue, repo).await;
        assert_eq!(credentials, json!({ "anthropicApiKey": "sk-ant-admin-0001", "githubToken": "ghp_admin_0001", "gitBase": git_base }), "{issue} in {repo}");
    }
    assert_eq!(hub.seen.lock().unwrap().tokens_minted, before);

    // A runner of one's own uses its own keys: it is given none, and cannot renew any.
    let mut laptop = with_token(&mut hub.admin).await;
    laptop.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "laptop", "name": "Laptop", "kinds": ["implement"], "version": "0.1.0" })).await;
    let (own, credentials) = claimed_run(&mut hub.admin, &mut laptop, "laptop", "WEB-1", "acme/web").await;
    assert_eq!(credentials, Value::Null);
    assert_eq!(laptop.refused(Method::POST, &format!("/api/m/agents/runs/{own}/git-token"), Some(json!({}))).await, StatusCode::CONFLICT);

    // A test job in acme/web is cloned with such a token too.
    let claim = json!({ "runnerId": "cloud-1", "runnerName": "Cloud 1", "interactive": false, "shared": true, "version": "0.1.0" });
    assert_eq!(cloud.post("/api/m/e2e/jobs/claim", claim.clone()).await, Value::Null);
    hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web" })).await;
    hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({ "onRunner": "cloud-1" })).await;
    let job = cloud.post("/api/m/e2e/jobs/claim", claim).await;
    assert!(job["credentials"]["githubToken"].as_str().is_some_and(|token| token.starts_with("ghs_")) && job["credentials"]["githubTokenExpiresAt"].is_string(), "{job}");
    assert_eq!(job["credentials"]["gitBase"], git_base);
}
