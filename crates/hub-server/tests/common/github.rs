//! A stand-in GitHub for the GitHub module's tests, and an instance whose GitHub App it serves:
//! registering the app, claiming an installation, connecting repositories and delivering the
//! app's webhook events.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use ring::signature::{KeyPair, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::Client;

pub const PEM: &str = include_str!("../fixtures/github-app.pem");
pub const CLIENT_ID: &str = "Iv1.test";
/// The secret GitHub signs the app's webhook deliveries with.
pub const WEBHOOK_SECRET: &str = "app-webhook-secret";
/// Where GitHub delivers the app's webhook events.
pub const APP_EVENTS: &str = "/hooks/github/app/events";

/// One call to a repository's API, as the stand-in GitHub received it.
#[derive(Clone, Debug)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub query: String,
    /// The Authorization header, "" when none was sent.
    pub authorization: String,
    /// The JSON body, `Value::Null` when there was none.
    pub body: Value,
    /// The If-None-Match header, "" when none was sent.
    pub if_none_match: String,
    /// The status it was answered with.
    pub status: u16,
}

/// How the stand-in GitHub holds a repository call back, as its rate limits do.
#[derive(Clone, Copy, Debug)]
pub enum Throttle {
    /// The primary rate limit used up: 403 with `x-ratelimit-remaining: 0`, filling up again in
    /// an hour. Every time.
    Exhausted,
    /// A secondary rate limit: 429 with `Retry-After` of this many seconds. Once.
    RetryAfter(u64),
}

impl Call {
    /// "METHOD path body", the body left out when there is none.
    pub fn line(&self) -> String {
        match &self.body {
            Value::Null => format!("{} {}", self.method, self.path),
            body => format!("{} {} {body}", self.method, self.path),
        }
    }
}

/// What a repository holds. Every repository answers with these contents.
pub struct Repository {
    /// `GET /repos/{owner}/{repo}`.
    pub info: Value,
    /// Listed in this order, 100 to a page; also read, closed, reopened and merged one by one.
    /// A pull request opened through the API goes first.
    pub pulls: Vec<Value>,
    /// Listed 100 to a page. A pull request is opened only from one of them; deleting one
    /// removes it, and one that is not here "does not exist".
    pub branches: Vec<Value>,
    /// Branch names GitHub refuses to delete.
    pub protected: Vec<String>,
    pub commits: Vec<Value>,
    /// Every pull request's reviews, comments, commits, changed files, and every commit's check runs.
    /// A review sent through the API is added to `reviews`, a comment to `issue_comments`, as
    /// written by the account of the token that sent it (`GithubState::account` for a user token).
    pub reviews: Value,
    /// `GET /repos/{owner}/{repo}/issues/{number}/comments`: the comments of a pull request's conversation.
    pub issue_comments: Value,
    pub pull_commits: Value,
    pub files: Value,
    pub check_runs: Value,
    /// The commits made through the Git database, as `GET .../git/commits/{sha}` describes them:
    /// each gets a sha of its own, as GitHub dates every commit it makes.
    pub made_commits: Vec<Value>,
}

impl Default for Repository {
    /// An open pull request of WEB-1 with a conversation and an approval and a check still
    /// running, one of "Old work" merged too long ago for the project's page to list it, two
    /// branches and a commit.
    fn default() -> Self {
        Self {
            info: json!({ "default_branch": "trunk" }),
            pulls: vec![
                json!({ "number": 5, "title": "WEB-1 Sync me", "state": "open", "draft": false, "user": { "login": "octocat" },
                        "head": { "ref": "feature/sync", "sha": "s5" }, "base": { "ref": "trunk" }, "html_url": "https://github.com/acme/web/pull/5",
                        "updated_at": days_ago(1), "created_at": days_ago(2) }),
                json!({ "number": 4, "title": "Old work", "state": "closed", "merged_at": days_ago(60), "user": { "login": "octocat" },
                        "head": { "ref": "web-2-old", "sha": "s4" }, "base": { "ref": "trunk" }, "html_url": "https://github.com/acme/web/pull/4",
                        "updated_at": days_ago(60) }),
            ],
            branches: vec![branch("trunk", "t"), branch("feature/WEB-1-sync", "s5")],
            protected: Vec::new(),
            commits: vec![json!({ "sha": "c1", "html_url": "https://github.com/acme/web/commit/c1", "author": { "login": "octocat" },
                                  "commit": { "message": "WEB-1 first #done", "author": { "name": "Mona", "email": "m@example.com", "date": "2026-11-12T07:00:00Z" } } })],
            reviews: json!([
                { "id": 1, "user": { "login": "a", "avatar_url": "https://avatars.example/a" }, "state": "CHANGES_REQUESTED", "body": "The cache is never cleared.",
                  "submitted_at": "2026-11-12T09:00:00Z", "html_url": "https://github.com/acme/web/pull/5#pullrequestreview-1" },
                { "id": 2, "user": { "login": "b" }, "state": "COMMENTED", "body": "",
                  "submitted_at": "2026-11-12T09:30:00Z", "html_url": "https://github.com/acme/web/pull/5#pullrequestreview-2" },
                { "id": 3, "user": { "login": "a", "avatar_url": "https://avatars.example/a" }, "state": "APPROVED", "body": "",
                  "submitted_at": "2026-11-12T11:00:00Z", "html_url": "https://github.com/acme/web/pull/5#pullrequestreview-3" }
            ]),
            issue_comments: json!([
                { "id": 11, "user": { "login": "octocat", "avatar_url": "https://avatars.example/octocat" }, "body": "Ready for a look.",
                  "created_at": "2026-11-12T08:30:00Z", "html_url": "https://github.com/acme/web/pull/5#issuecomment-11" },
                { "id": 12, "user": { "login": "octocat", "avatar_url": "https://avatars.example/octocat" }, "body": "Cleared on **every** sync now.",
                  "created_at": "2026-11-12T10:00:00Z", "html_url": "https://github.com/acme/web/pull/5#issuecomment-12" }
            ]),
            pull_commits: json!([{ "sha": "c5a", "html_url": "https://github.com/acme/web/commit/c5a", "author": { "login": "octocat" },
                                   "commit": { "message": "WEB-1 Sync the catalog", "author": { "name": "Mona", "date": "2026-11-12T07:00:00Z" } } }]),
            files: json!([
                { "filename": "src/catalog.rs", "status": "modified", "additions": 2, "deletions": 1, "changes": 3,
                  "patch": "@@ -1,2 +1,3 @@\n fn read() {\n-    old();\n+    new();\n+    more();" },
                { "filename": "logo.png", "status": "renamed", "previous_filename": "old.png", "additions": 0, "deletions": 0, "changes": 0 }
            ]),
            check_runs: json!({ "check_runs": [
                { "name": "test", "status": "completed", "conclusion": "success", "html_url": "https://github.com/acme/web/runs/1" },
                { "name": "lint", "status": "in_progress", "conclusion": null }
            ] }),
            made_commits: Vec::new(),
        }
    }
}

/// A moment by today's clock. A pull request is stale a week after its last change, and one no
/// longer open leaves the project's page after 30 days, so one with a date written down does
/// both some day.
pub fn days_ago(days: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// A branch as GitHub lists it.
pub fn branch(name: &str, sha: &str) -> Value {
    json!({ "name": name, "commit": { "sha": sha } })
}

/// What the stand-in GitHub was asked, and how it answers.
pub struct GithubState {
    pub tokens_minted: u32,
    /// How long an installation token it hands out lives.
    pub token_minutes: i64,
    /// The body of every request for an installation token.
    pub token_requests: Vec<Value>,
    /// The installations the person's user token reaches.
    pub user_installations: Vec<i64>,
    /// The account an installation is on, as `/app/installations/{id}` describes it; the
    /// organization acme for any installation not listed.
    pub installation_accounts: HashMap<i64, Value>,
    /// The person's membership of an organization, as `/user/memberships/orgs/{org}` answers it;
    /// 404 for an organization not listed. They own acme.
    pub memberships: HashMap<String, Value>,
    /// Answers `/user/memberships/orgs/{org}` with 403, as GitHub does for an app without the
    /// organization permission Members.
    pub members_hidden: bool,
    /// The one user token an organization with SAML single sign-on tells its members to: the one
    /// made in a session with single sign-on. The others get 403. `None`: every user token.
    pub sso_token: Option<String>,
    /// The account each login was authorized as, by the codes traded for a user token: the
    /// browser of a person who linked an account stays signed in to GitHub with it.
    pub authorized_accounts: HashMap<String, Value>,
    /// The repositories an installation reaches, as `/installation/repositories` lists them.
    pub installation_repos: Vec<Value>,
    /// How many times in a row listing an installation's repositories fails.
    pub listing_failures: u32,
    /// Answers every repository call with 401, as GitHub does for a revoked token.
    pub reject_tokens: bool,
    /// Repository calls answered with 502, as "GET /repos/acme/web/pulls/11".
    pub down: Vec<String>,
    /// Repository calls held back, as "GET /repos/acme/web/pulls".
    pub throttled: Vec<(String, Throttle)>,
    /// Every repository call, accepted or not.
    pub calls: Vec<Call>,
    pub repository: Repository,
    /// The account `GET /user` answers with, for any user token.
    pub account: Value,
    /// How long a user token lives, in seconds; `None` when the app's user tokens do not expire,
    /// and then none comes with a refresh token.
    pub user_token_seconds: Option<i64>,
    /// The refresh token GitHub takes next; it takes each once.
    pub refresh_token: Option<String>,
    /// Tokens renewed so far.
    pub renewals: u32,
    /// Renewals answer without a refresh token or an expiry, as after the app's expiring user
    /// tokens were turned off.
    pub renew_without_refresh: bool,
    /// Renewals are answered with 502.
    pub renewals_down: bool,
    /// The user tokens whose grant the app took back, in order.
    pub revoked_grants: Vec<String>,
    /// Ending a grant fails, as while GitHub is down.
    pub revoking_down: bool,
}

/// GitHub's API and its web pages under one address.
#[derive(Clone)]
pub struct FakeGithub {
    pub url: String,
    state: Arc<Mutex<GithubState>>,
}

impl FakeGithub {
    pub async fn start() -> Self {
        let state = GithubState {
            tokens_minted: 0,
            token_minutes: 60,
            token_requests: Vec::new(),
            user_installations: Vec::new(),
            installation_accounts: HashMap::new(),
            memberships: HashMap::from([("acme".to_string(), json!({ "state": "active", "role": "admin" }))]),
            members_hidden: false,
            sso_token: None,
            authorized_accounts: HashMap::new(),
            installation_repos: vec![json!({ "id": 101, "full_name": "acme/web", "default_branch": "trunk" })],
            listing_failures: 0,
            reject_tokens: false,
            down: Vec::new(),
            throttled: Vec::new(),
            calls: Vec::new(),
            repository: Repository::default(),
            account: json!({ "id": 583231, "login": "octocat" }),
            user_token_seconds: None,
            refresh_token: None,
            renewals: 0,
            renew_without_refresh: false,
            renewals_down: false,
            revoked_grants: Vec::new(),
            revoking_down: false,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let github = Self { url: format!("http://{}", listener.local_addr().unwrap()), state: Arc::new(Mutex::new(state)) };
        let router = router(github.clone());

        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        github
    }

    /// Hold it only for a statement: GitHub cannot answer while it is held.
    pub fn state(&self) -> MutexGuard<'_, GithubState> {
        self.state.lock().unwrap()
    }

    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    pub fn forget_calls(&self) {
        self.state().calls.clear();
    }
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn not_found() -> Response {
    answer(StatusCode::NOT_FOUND, json!({ "message": "Not Found" }))
}

fn unauthorized() -> Response {
    answer(StatusCode::UNAUTHORIZED, json!({ "message": "Bad credentials" }))
}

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

/// One page of `items`, as GitHub pages a list.
fn page(items: &[Value], query: &HashMap<String, String>) -> Value {
    let number: usize = query.get("page").and_then(|page| page.parse().ok()).unwrap_or(1).max(1);
    let size: usize = query.get("per_page").and_then(|size| size.parse().ok()).unwrap_or(30);

    json!(items.iter().skip((number - 1) * size).take(size).collect::<Vec<_>>())
}

fn router(github: FakeGithub) -> Router {
    let repository = Router::new()
        .route("/repos/{owner}/{repo}", get(repository_info))
        .route("/repos/{owner}/{repo}/pulls", get(list_pulls).post(open_pull))
        .route("/repos/{owner}/{repo}/pulls/{number}", get(read_pull).patch(change_pull))
        .route("/repos/{owner}/{repo}/pulls/{number}/merge", put(merge_pull))
        .route(
            "/repos/{owner}/{repo}/pulls/{number}/reviews",
            get(|State(github): State<FakeGithub>, Query(query): Query<HashMap<String, String>>| async move {
                Json(page(github.state().repository.reviews.as_array().map(Vec::as_slice).unwrap_or_default(), &query))
            })
            .post(create_review),
        )
        .route(
            "/repos/{owner}/{repo}/issues/{number}/comments",
            get(|State(github): State<FakeGithub>, Query(query): Query<HashMap<String, String>>| async move {
                Json(page(github.state().repository.issue_comments.as_array().map(Vec::as_slice).unwrap_or_default(), &query))
            })
            .post(create_comment),
        )
        .route(
            "/repos/{owner}/{repo}/pulls/{number}/commits",
            get(|State(github): State<FakeGithub>| async move { Json(github.state().repository.pull_commits.clone()) }),
        )
        .route(
            "/repos/{owner}/{repo}/pulls/{number}/files",
            get(|State(github): State<FakeGithub>| async move { Json(github.state().repository.files.clone()) }),
        )
        .route("/repos/{owner}/{repo}/commits", get(|State(github): State<FakeGithub>| async move { Json(json!(github.state().repository.commits)) }))
        .route(
            "/repos/{owner}/{repo}/commits/{sha}/check-runs",
            get(|State(github): State<FakeGithub>| async move { Json(github.state().repository.check_runs.clone()) }),
        )
        .route(
            "/repos/{owner}/{repo}/branches",
            get(|State(github): State<FakeGithub>, Query(query): Query<HashMap<String, String>>| async move {
                Json(page(&github.state().repository.branches, &query))
            }),
        )
        .route("/repos/{owner}/{repo}/git/ref/heads/{*branch}", get(read_ref))
        .route("/repos/{owner}/{repo}/git/refs", post(create_ref))
        // The Git database, as far as committing files team-hub wrote goes: the tree of a commit,
        // a new tree on top of it, and a commit of that tree.
        .route("/repos/{owner}/{repo}/git/commits/{sha}", get(read_commit))
        .route("/repos/{owner}/{repo}/git/trees", post(|| async { answer(StatusCode::CREATED, json!({ "sha": "new-tree" })) }))
        .route("/repos/{owner}/{repo}/git/commits", post(make_commit))
        .route("/repos/{owner}/{repo}/git/refs/heads/{*branch}", axum::routing::delete(delete_ref))
        .route_layer(middleware::from_fn_with_state(github.clone(), repository_call));

    Router::new()
        .route("/app-manifests/{code}/conversions", post(convert_manifest))
        .route("/login/oauth/access_token", post(user_token))
        .route("/user", get(user_account))
        .route("/user/installations", get(user_installations))
        .route("/user/memberships/orgs/{org}", get(membership))
        .route("/app/installations/{id}", get(installation))
        .route("/app/installations/{id}/access_tokens", post(installation_token))
        .route("/installation/repositories", get(installation_repositories))
        .route("/applications/{client_id}/grant", axum::routing::delete(revoke_grant))
        .merge(repository)
        .with_state(github)
}

async fn convert_manifest(Path(code): Path<String>) -> Response {
    if code != "good" {
        return not_found();
    }

    answer(
        StatusCode::CREATED,
        json!({
            "id": 77, "slug": "team-hub-test", "name": "team-hub (hub.example)", "client_id": CLIENT_ID,
            "client_secret": "client-secret", "webhook_secret": WEBHOOK_SECRET, "pem": PEM,
            "owner": { "login": "acme" }, "html_url": "https://github.com/apps/team-hub-test"
        }),
    )
}

/// A user token for the code of an authorization, or for a refresh token. One that expires comes
/// with a refresh token, which is taken once.
async fn user_token(State(github): State<FakeGithub>, Json(body): Json<Value>) -> Response {
    if body["client_id"] != CLIENT_ID || body["client_secret"] != "client-secret" {
        return answer(StatusCode::OK, json!({ "error": "incorrect_client_credentials" }));
    }

    let mut state = github.state();
    let token = if body["grant_type"] == "refresh_token" {
        if state.renewals_down {
            return answer(StatusCode::BAD_GATEWAY, json!({ "message": "Server Error" }));
        }

        if state.refresh_token.is_none() || body["refresh_token"].as_str() != state.refresh_token.as_deref() {
            return answer(
                StatusCode::OK,
                json!({ "error": "bad_refresh_token", "error_description": "The refresh token passed is incorrect or expired." }),
            );
        }

        state.renewals += 1;

        if state.renew_without_refresh {
            state.refresh_token = None;

            return answer(StatusCode::OK, json!({ "access_token": format!("ghu_renewed_{}", state.renewals), "token_type": "bearer" }));
        }

        format!("ghu_renewed_{}", state.renewals)
    } else if body["code"] == "user-code" || body["code"] == "sso-code" {
        let account = state.account.clone();
        state.authorized_accounts.insert(account["login"].as_str().unwrap_or_default().to_string(), account);

        // A code GitHub gave in a session with the organization's single sign-on.
        if body["code"] == "sso-code" { "ghu_sso" } else { "ghu_user" }.to_string()
    } else {
        return answer(StatusCode::OK, json!({ "error": "bad_verification_code" }));
    };

    match state.user_token_seconds {
        Some(seconds) => {
            let refresh = format!("ghr_{}", state.renewals);
            state.refresh_token = Some(refresh.clone());

            answer(
                StatusCode::OK,
                json!({ "access_token": token, "token_type": "bearer", "expires_in": seconds, "refresh_token": refresh, "refresh_token_expires_in": 15897600 }),
            )
        }
        None => answer(StatusCode::OK, json!({ "access_token": token, "token_type": "bearer" })),
    }
}

async fn user_account(State(github): State<FakeGithub>, headers: HeaderMap) -> Response {
    if !authorization(&headers).starts_with("Bearer ghu_") {
        return unauthorized();
    }

    answer(StatusCode::OK, github.state().account.clone())
}

async fn user_installations(State(github): State<FakeGithub>, headers: HeaderMap) -> Response {
    if !authorization(&headers).starts_with("Bearer ghu_") {
        return unauthorized();
    }

    let ids = github.state().user_installations.clone();

    answer(StatusCode::OK, json!({ "total_count": ids.len(), "installations": ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>() }))
}

/// The person's membership of an organization: GitHub answers it to a user token alone.
async fn membership(State(github): State<FakeGithub>, Path(org): Path<String>, headers: HeaderMap) -> Response {
    if !authorization(&headers).starts_with("Bearer ghu_") {
        return unauthorized();
    }

    let state = github.state();

    if state.members_hidden {
        return answer(StatusCode::FORBIDDEN, json!({ "message": "Resource not accessible by integration" }));
    }

    if state.sso_token.as_ref().is_some_and(|token| authorization(&headers) != format!("Bearer {token}")) {
        return answer(
            StatusCode::FORBIDDEN,
            json!({ "message": "Resource protected by organization SAML enforcement. You must grant your OAuth token access to this organization." }),
        );
    }

    match state.memberships.get(&org) {
        Some(membership) => {
            let mut membership = membership.clone();
            membership["organization"] = json!({ "login": org });
            answer(StatusCode::OK, membership)
        }
        None => not_found(),
    }
}

async fn installation(State(github): State<FakeGithub>, Path(id): Path<i64>, headers: HeaderMap) -> Response {
    if !signed_by_app(&headers) {
        return unauthorized();
    }

    let account = github.state().installation_accounts.get(&id).cloned().unwrap_or_else(|| json!({ "id": 9100, "login": "acme", "type": "Organization" }));

    answer(StatusCode::OK, json!({ "id": id, "account": account, "repository_selection": "selected", "suspended_at": null }))
}

async fn installation_token(State(github): State<FakeGithub>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    if !signed_by_app(&headers) {
        return unauthorized();
    }

    let mut state = github.state();
    state.token_requests.push(body.map_or(Value::Null, |Json(body)| body));
    state.tokens_minted += 1;
    let expires = chrono::Utc::now() + chrono::Duration::minutes(state.token_minutes);

    answer(StatusCode::CREATED, json!({ "token": format!("ghs_{}", state.tokens_minted), "expires_at": expires.to_rfc3339() }))
}

async fn installation_repositories(State(github): State<FakeGithub>, headers: HeaderMap) -> Response {
    if !authorization(&headers).starts_with("Bearer ghs_") {
        return unauthorized();
    }

    let mut state = github.state();

    if state.listing_failures > 0 {
        state.listing_failures -= 1;

        return answer(StatusCode::BAD_GATEWAY, json!({ "message": "Server Error" }));
    }

    answer(StatusCode::OK, json!({ "total_count": state.installation_repos.len(), "repositories": state.installation_repos }))
}

/// Takes back what a person granted the app, with the app's client id and secret as Basic
/// credentials and the person's token in the body, as GitHub does.
async fn revoke_grant(State(github): State<FakeGithub>, Path(client_id): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let basic = format!("Basic {}", STANDARD.encode(format!("{CLIENT_ID}:client-secret")));

    if client_id != CLIENT_ID || authorization(&headers) != basic {
        return unauthorized();
    }

    let Some(token) = body["access_token"].as_str() else {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "message": "Validation Failed" }));
    };
    let mut state = github.state();
    state.revoked_grants.push(token.to_string());

    if state.revoking_down {
        return answer(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": "Server Error" }));
    }

    StatusCode::NO_CONTENT.into_response()
}

/// Writes every repository call down; one without an installation token or a person's user
/// token is refused, and so is every one while tokens are rejected.
async fn repository_call(State(github): State<FakeGithub>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
    let call = Call {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        authorization: authorization(&parts.headers),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        if_none_match: parts.headers.get("if-none-match").and_then(|value| value.to_str().ok()).unwrap_or("").to_string(),
        status: 0,
    };
    let (index, accepted, down, throttle) = {
        let mut state = github.state();
        let accepted = !state.reject_tokens && (call.authorization.starts_with("Bearer ghs_") || call.authorization.starts_with("Bearer ghu_"));
        let route = format!("{} {}", call.method, call.path);
        let down = state.down.contains(&route);
        let throttle = state.throttled.iter().position(|(held, _)| *held == route).map(|at| match state.throttled[at].1 {
            Throttle::Exhausted => Throttle::Exhausted,
            Throttle::RetryAfter(_) => state.throttled.remove(at).1,
        });
        state.calls.push(call.clone());

        (state.calls.len() - 1, accepted, down, throttle)
    };
    let response = if !accepted {
        unauthorized()
    } else if down {
        answer(StatusCode::BAD_GATEWAY, json!({ "message": "Server Error" }))
    } else if let Some(throttle) = throttle {
        throttled(throttle)
    } else {
        with_etag(&call, next.run(Request::from_parts(parts, Body::from(bytes))).await).await
    };

    if let Some(recorded) = github.state().calls.get_mut(index) {
        recorded.status = response.status().as_u16();
    }

    response
}

/// The answer GitHub gives a call it holds back.
fn throttled(throttle: Throttle) -> Response {
    let reset = (chrono::Utc::now() + chrono::Duration::hours(1)).timestamp().to_string();
    let mut response = match throttle {
        Throttle::Exhausted => answer(StatusCode::FORBIDDEN, json!({ "message": "API rate limit exceeded for installation ID 5." })),
        Throttle::RetryAfter(_) => answer(StatusCode::TOO_MANY_REQUESTS, json!({ "message": "You have exceeded a secondary rate limit." })),
    };
    let headers = response.headers_mut();
    headers.insert("x-ratelimit-reset", reset.parse().unwrap());

    match throttle {
        Throttle::Exhausted => {
            headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        }
        Throttle::RetryAfter(seconds) => {
            headers.insert("x-ratelimit-remaining", "4000".parse().unwrap());
            headers.insert("retry-after", seconds.to_string().parse().unwrap());
        }
    }

    response
}

/// A successful GET carries an ETag made from its body, and is answered 304 with no body when
/// the caller already holds that one, as GitHub does. Every answer says what is left of the
/// rate limit.
async fn with_etag(call: &Call, response: Response) -> Response {
    let (mut parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
    parts.headers.insert("x-ratelimit-remaining", "4999".parse().unwrap());
    parts.headers.insert("x-ratelimit-reset", (chrono::Utc::now() + chrono::Duration::hours(1)).timestamp().to_string().parse().unwrap());

    if call.method != "GET" || parts.status != StatusCode::OK {
        return Response::from_parts(parts, Body::from(bytes));
    }

    let etag = format!("W/\"{}\"", hex::encode(Sha256::digest(&bytes)));
    parts.headers.insert("etag", etag.parse().unwrap());

    if call.if_none_match == etag {
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove("content-type");
        parts.headers.remove("content-length");

        return Response::from_parts(parts, Body::empty());
    }

    Response::from_parts(parts, Body::from(bytes))
}

async fn repository_info(State(github): State<FakeGithub>) -> Response {
    answer(StatusCode::OK, github.state().repository.info.clone())
}

/// Only those from the branch `head` names ("owner:branch") when it is given.
async fn list_pulls(State(github): State<FakeGithub>, Path((owner, _)): Path<(String, String)>, Query(query): Query<HashMap<String, String>>) -> Response {
    let pulls = github.state().repository.pulls.clone();
    let from = |pull: &&Value| match query.get("head").and_then(|head| head.split_once(':')) {
        Some((of, name)) => of == owner && pull["head"]["ref"] == name,
        None => true,
    };
    let listed: Vec<Value> = pulls.iter().filter(from).cloned().collect();

    answer(StatusCode::OK, page(&listed, &query))
}

async fn open_pull(State(github): State<FakeGithub>, Path((owner, repo)): Path<(String, String)>, Json(body): Json<Value>) -> Response {
    let mut state = github.state();
    let repository = &mut state.repository;
    let Some(head) = repository.branches.iter().find(|branch| branch["name"] == body["head"]).cloned() else {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "message": "Validation Failed" }));
    };
    let number = repository.pulls.iter().filter_map(|pull| pull["number"].as_i64()).max().unwrap_or(0) + 1;
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let pull = json!({
        "number": number, "title": body["title"], "body": body["body"], "state": "open", "draft": body["draft"],
        "user": { "login": "team-hub-bot" }, "head": { "ref": body["head"], "sha": head["commit"]["sha"] }, "base": { "ref": body["base"] },
        "html_url": format!("https://github.com/{owner}/{repo}/pull/{number}"), "created_at": now, "updated_at": now
    });
    repository.pulls.insert(0, pull.clone());

    answer(StatusCode::CREATED, pull)
}

fn find_pull(repository: &mut Repository, number: i64) -> Option<&mut Value> {
    repository.pulls.iter_mut().find(|pull| pull["number"] == number)
}

async fn read_pull(State(github): State<FakeGithub>, Path((_, _, number)): Path<(String, String, i64)>) -> Response {
    match find_pull(&mut github.state().repository, number) {
        Some(pull) => answer(StatusCode::OK, pull.clone()),
        None => not_found(),
    }
}

async fn change_pull(State(github): State<FakeGithub>, Path((_, _, number)): Path<(String, String, i64)>, Json(body): Json<Value>) -> Response {
    match find_pull(&mut github.state().repository, number) {
        Some(pull) => {
            if let Some(state) = body.get("state") {
                pull["state"] = state.clone();
            }

            answer(StatusCode::OK, pull.clone())
        }
        None => not_found(),
    }
}

/// Merges only an open pull request, and only if its head is still the one asked about.
async fn merge_pull(State(github): State<FakeGithub>, Path((_, _, number)): Path<(String, String, i64)>, Json(body): Json<Value>) -> Response {
    let mut state = github.state();
    let Some(pull) = find_pull(&mut state.repository, number) else { return not_found() };

    if pull["state"] != "open" {
        return answer(StatusCode::METHOD_NOT_ALLOWED, json!({ "message": "Pull Request is not mergeable" }));
    }

    if body.get("sha").is_some_and(|sha| *sha != pull["head"]["sha"]) {
        return answer(StatusCode::CONFLICT, json!({ "message": "Head branch was modified" }));
    }

    pull["state"] = json!("closed");
    pull["merged"] = json!(true);
    pull["merged_at"] = json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));

    answer(StatusCode::OK, json!({ "sha": "m3rg3d", "merged": true }))
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Who a user token acts as: the account `GET /user` answers with.
fn person(github: &GithubState) -> Value {
    json!({ "login": github.account["login"], "avatar_url": format!("https://avatars.example/{}", github.account["login"].as_str().unwrap_or("")) })
}

/// Reviews a pull request as whoever the token is: with a user token the person, with an
/// installation token the app. Like GitHub it refuses a verdict on one's own pull request, a
/// request for changes or a comment without words, and a commit that is not part of it (only
/// the head is known here).
async fn create_review(
    State(github): State<FakeGithub>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut state = github.state();
    let author = if authorization(&headers).starts_with("Bearer ghu_") { person(&state) } else { json!({ "login": "team-hub[bot]" }) };
    let Some(pull) = find_pull(&mut state.repository, number).cloned() else { return not_found() };
    let event = body["event"].as_str().unwrap_or("");
    let text = body["body"].as_str().unwrap_or("");
    let refusal = match event {
        "APPROVE" | "REQUEST_CHANGES" if pull["user"]["login"] == author["login"] => Some("Can not approve your own pull request"),
        "REQUEST_CHANGES" | "COMMENT" if text.is_empty() => Some("Body is required"),
        "APPROVE" | "REQUEST_CHANGES" | "COMMENT" => None,
        _ => Some("Unknown event"),
    };

    if let Some(refusal) = refusal.or_else(|| (body.get("commit_id").is_some_and(|sha| *sha != pull["head"]["sha"])).then_some("No commit found for SHA")) {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "message": "Unprocessable Entity", "errors": [refusal] }));
    }

    let reviews = state.repository.reviews.as_array_mut().unwrap();
    let id = 100 + reviews.len();
    let review = json!({
        "id": id, "user": author, "body": text, "commit_id": pull["head"]["sha"], "submitted_at": now(),
        "state": match event { "APPROVE" => "APPROVED", "REQUEST_CHANGES" => "CHANGES_REQUESTED", _ => "COMMENTED" },
        "html_url": format!("https://github.com/{owner}/{repo}/pull/{number}#pullrequestreview-{id}")
    });
    reviews.push(review.clone());

    answer(StatusCode::OK, review)
}

/// Adds a comment to a pull request's conversation as whoever the token is.
async fn create_comment(
    State(github): State<FakeGithub>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut state = github.state();
    let author = if authorization(&headers).starts_with("Bearer ghu_") { person(&state) } else { json!({ "login": "team-hub[bot]" }) };

    if find_pull(&mut state.repository, number).is_none() {
        return not_found();
    }

    let comments = state.repository.issue_comments.as_array_mut().unwrap();
    let id = 1000 + comments.len();
    let comment = json!({
        "id": id, "user": author, "body": body["body"], "created_at": now(),
        "html_url": format!("https://github.com/{owner}/{repo}/pull/{number}#issuecomment-{id}")
    });
    comments.push(comment.clone());

    answer(StatusCode::CREATED, comment)
}

/// One made through the Git database as it was made; any other as a commit of its own tree.
async fn read_commit(State(github): State<FakeGithub>, Path((_, _, sha)): Path<(String, String, String)>) -> Response {
    match github.state().repository.made_commits.iter().find(|commit| commit["sha"] == sha) {
        Some(commit) => answer(StatusCode::OK, commit.clone()),
        None => answer(StatusCode::OK, json!({ "sha": sha, "tree": { "sha": format!("tree-of-{sha}") } })),
    }
}

/// "new-commit" first, then "new-commit-2" and on.
async fn make_commit(State(github): State<FakeGithub>, Json(body): Json<Value>) -> Response {
    let mut state = github.state();
    let made = &mut state.repository.made_commits;
    let sha = match made.len() {
        0 => "new-commit".to_string(),
        count => format!("new-commit-{}", count + 1),
    };
    let parents: Vec<Value> = body["parents"].as_array().into_iter().flatten().map(|parent| json!({ "sha": parent })).collect();
    made.push(json!({ "sha": sha, "message": body["message"], "tree": { "sha": body["tree"] }, "parents": parents }));

    answer(StatusCode::CREATED, json!({ "sha": sha }))
}

async fn read_ref(State(github): State<FakeGithub>, Path((_, _, name)): Path<(String, String, String)>) -> Response {
    match github.state().repository.branches.iter().find(|branch| branch["name"] == name) {
        Some(branch) => answer(StatusCode::OK, json!({ "ref": format!("refs/heads/{name}"), "object": { "sha": branch["commit"]["sha"] } })),
        None => not_found(),
    }
}

async fn create_ref(State(github): State<FakeGithub>, Json(body): Json<Value>) -> Response {
    let name = body["ref"].as_str().unwrap_or("").trim_start_matches("refs/heads/");

    if github.state().repository.branches.iter().any(|known| known["name"] == name) {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "message": "Reference already exists" }));
    }

    github.state().repository.branches.push(branch(name, body["sha"].as_str().unwrap_or("")));

    answer(StatusCode::CREATED, body)
}

async fn delete_ref(State(github): State<FakeGithub>, Path((_, _, name)): Path<(String, String, String)>) -> Response {
    let mut state = github.state();
    let repository = &mut state.repository;

    if repository.protected.contains(&name) {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "message": "Cannot delete protected branch" }));
    }

    let before = repository.branches.len();
    repository.branches.retain(|branch| branch["name"] != name);

    if repository.branches.len() == before {
        return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "message": "Reference does not exist" }));
    }

    StatusCode::NO_CONTENT.into_response()
}

/// `sha256=` and the HMAC of `body` with `secret`, as GitHub signs a delivery.
pub fn signature(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);

    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// A query parameter of an address.
pub fn parameter(location: &str, name: &str) -> Option<String> {
    location.split(['?', '&']).find_map(|pair| pair.strip_prefix(&format!("{name}="))).map(String::from)
}

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An instance at a public address GitHub can reach, with every module, and with single sign-on for the
/// sessions `common::identity::let_in` makes.
pub fn public_app() -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-github-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { base_url: "https://hub.example/".to_string(), sso: true, ..Config::for_tests(directory) };

    App::new(config, modules()).unwrap()
}

pub struct Hub {
    pub app: App,
    /// Organization 1's administrator, signed in.
    pub admin: Client,
    pub github: FakeGithub,
    /// Deliveries sent so far; the next one is numbered after them.
    pub deliveries: u32,
}

impl Hub {
    /// An instance at a public address with its administrator signed in, and a stand-in GitHub
    /// it calls. No project yet, and no app.
    pub async fn start() -> Self {
        let github = FakeGithub::start().await;
        let app = public_app();
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(false).await;
        admin.put("/api/m/github/settings", json!({ "apiUrl": github.url })).await;

        Self { app, admin, github, deliveries: 0 }
    }

    /// Registers the instance's app from its manifest on the stand-in GitHub.
    pub async fn register(&mut self) -> Value {
        let github = self.github.url.clone();
        let started = self.admin.post("/api/m/github/app/manifest", json!({ "webUrl": github })).await;
        let state = started["state"].as_str().unwrap().to_string();
        assert_eq!(started["action"], format!("{github}/settings/apps/new?state={state}"));

        let (status, location) = self.admin.visit(&format!("/hooks/github/app/created?code=good&state={state}")).await;
        assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/settings/github?app=created")));

        started
    }

    /// Installs the app as `client`, who has linked a GitHub account that manages the installation
    /// (an owner of acme, unless the test says otherwise). One who has not links one for the
    /// installation alone and unlinks it after, so that other people may link theirs later.
    /// Returns where the person lands at the end.
    pub async fn install_as(github: &FakeGithub, client: &mut Client, installation: i64) -> String {
        if client.get("/api/m/github/me/link").await["linked"] == true {
            return Self::install_linked_or_not(github, client, installation).await;
        }

        assert_eq!(Self::link_with(github, client, json!({ "id": 1, "login": "hub-owner" })).await, "/settings/profile?github=linked");
        let landed = Self::install_linked_or_not(github, client, installation).await;
        client.delete("/api/m/github/me/link").await;
        // Unlinking takes the grant back on GitHub; nothing a test looks at.
        github.state().revoked_grants.pop();

        landed
    }

    /// Links `client`'s GitHub account as GitHub would describe `account` (`{ id, login }`): GitHub
    /// answers with it for this link alone, and with the account it had before afterwards. Answers
    /// where the person lands.
    pub async fn link_with(github: &FakeGithub, client: &mut Client, account: Value) -> String {
        let before = std::mem::replace(&mut github.state().account, account);
        let url = client.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();
        let state = parameter(&url, "state").unwrap();
        let landed = client.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await.1.unwrap();
        github.state().account = before;

        landed
    }

    /// GitHub's setup redirect as `client`, then the authorization, whether or not they linked a
    /// GitHub account; they authorize as the account they linked. Returns where the person lands
    /// at the end.
    pub async fn install_linked_or_not(github: &FakeGithub, client: &mut Client, installation: i64) -> String {
        let login = client.get("/api/m/github/me/link").await["login"].as_str().map(String::from);
        let account = login.and_then(|login| github.state().authorized_accounts.get(&login).cloned());
        let (status, location) = client.visit(&format!("/hooks/github/app/setup?installation_id={installation}&setup_action=install")).await;
        let location = location.unwrap();
        assert_eq!(status, StatusCode::SEE_OTHER);

        if !location.starts_with(&github.url) {
            return location;
        }

        assert!(location.starts_with(&format!("{}/login/oauth/authorize?client_id={CLIENT_ID}&state=", github.url)), "{location}");
        assert!(location.ends_with("redirect_uri=https%3A%2F%2Fhub.example%2Fhooks%2Fgithub%2Fapp%2Fauthorized"), "{location}");
        let state = parameter(&location, "state").unwrap();
        let before = account.map(|account| std::mem::replace(&mut github.state().account, account));
        let landed = client.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await.1.unwrap();

        if let Some(before) = before {
            github.state().account = before;
        }

        landed
    }

    /// Installs the app as organization 1's administrator.
    pub async fn install(&mut self, installation: i64) -> String {
        Self::install_as(&self.github.clone(), &mut self.admin, installation).await
    }

    /// Claims `installation` for `client`'s organization: their GitHub account reaches it, and
    /// it ends connected.
    pub async fn claim_as(github: &FakeGithub, client: &mut Client, installation: i64) {
        if !github.state().user_installations.contains(&installation) {
            github.state().user_installations.push(installation);
        }

        assert_eq!(Self::install_as(github, client, installation).await, "/settings/github?installed=acme");
    }

    /// Claims `installation` for organization 1.
    pub async fn claim(&mut self, installation: i64) {
        Self::claim_as(&self.github.clone(), &mut self.admin, installation).await;
    }

    /// Links `client`'s GitHub account: starts linking and follows GitHub back to the instance,
    /// as the account GitHub knows now; answers where the person lands.
    pub async fn link(&self, client: &mut Client) -> String {
        let url = client.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();
        assert!(url.starts_with(&format!("{}/login/oauth/authorize?client_id={CLIENT_ID}&state=", self.github.url)), "{url}");
        assert!(url.ends_with("redirect_uri=https%3A%2F%2Fhub.example%2Fhooks%2Fgithub%2Fapp%2Fauthorized"), "{url}");
        let state = parameter(&url, "state").unwrap();

        client.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await.1.unwrap()
    }

    /// Connects a repository to a project; answers the project's code.
    pub async fn connect(&mut self, project: &str, full_name: &str) -> Value {
        self.admin.post(&format!("/api/m/github/projects/{project}/repos"), json!({ "fullName": full_name })).await
    }

    /// Sends `payload` to `path` as GitHub would, with the delivery id and signature given.
    pub async fn send_event(&mut self, path: &str, event: &str, payload: &Value, delivery: &str, signature: &str) -> (StatusCode, Value) {
        let headers =
            [("x-github-event", event.to_string()), ("x-github-delivery", delivery.to_string()), ("x-hub-signature-256", signature.to_string())];

        self.admin.send_raw(path, &headers, payload.to_string().into_bytes()).await
    }

    /// Sends the next delivery to `path`, signed with `secret`.
    pub async fn event_as(&mut self, event: &str, payload: &Value, secret: &str, path: &str) -> (StatusCode, Value) {
        self.deliveries += 1;
        let delivery = format!("delivery-{}", self.deliveries);

        self.send_event(path, event, payload, &delivery, &signature(secret, payload.to_string().as_bytes())).await
    }

    /// Delivers an event to the app's webhook; answers its outcome.
    pub async fn event(&mut self, event: &str, payload: Value) -> String {
        let (status, answer) = self.event_as(event, &payload, WEBHOOK_SECRET, APP_EVENTS).await;
        assert_eq!(status, StatusCode::OK, "{event}: {answer}");

        answer["outcome"].as_str().unwrap().to_string()
    }

    /// The installations organization 1 has.
    pub async fn installations(&mut self) -> Vec<Value> {
        self.admin.get("/api/m/github/app").await["installations"].as_array().unwrap().clone()
    }
}
