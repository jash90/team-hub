//! What is left from before the GitHub App: a token pasted on the instance and the manual
//! repository webhook. These tests go when those go; everything else is in github.rs and
//! github_app.rs.

mod common;

use axum::http::{Method, StatusCode};
use common::github::{signature, Hub};
use serde_json::{json, Value};

const INSTANCE_TOKEN: &str = "ghp_test_token";
const MANUAL_WEBHOOK: &str = "/hooks/github";

struct Legacy {
    hub: Hub,
    /// The manual webhook's secret, shown once when generated.
    secret: String,
}

impl Legacy {
    /// Project WEB with acme/web and acme/api, the instance's token saved and a manual webhook
    /// secret generated; the app registered but not installed.
    async fn new() -> Self {
        let mut hub = Hub::start().await;
        hub.github.state().instance_token = Some(INSTANCE_TOKEN.to_string());
        hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
        hub.admin.put("/api/m/github/settings", json!({ "token": INSTANCE_TOKEN })).await;
        hub.connect("WEB", "acme/web").await;
        hub.connect("WEB", "acme/api").await;
        hub.register().await;
        let secret = hub.admin.post("/api/m/github/settings/webhook-secret", json!({})).await["secret"].as_str().unwrap().to_string();

        Self { hub, secret }
    }

    async fn deliver_as(&mut self, event: &str, payload: &Value, id: &str, signature: Option<String>) -> (StatusCode, Value) {
        let signature = signature.unwrap_or_else(|| self::signature(&self.secret, payload.to_string().as_bytes()));

        self.hub.send_event(MANUAL_WEBHOOK, event, payload, id, &signature).await
    }

    async fn deliver(&mut self, event: &str, payload: Value) -> Value {
        self.hub.deliveries += 1;
        let id = format!("delivery-{}", self.hub.deliveries);
        let (status, value) = self.deliver_as(event, &payload, &id, None).await;
        assert_eq!(status, StatusCode::OK, "{event}: {value}");

        value
    }

    async fn repo(&mut self, full_name: &str) -> Value {
        let code = self.hub.admin.get("/api/m/github/projects/WEB").await;

        code["repos"].as_array().unwrap().iter().find(|repo| repo["fullName"] == full_name).unwrap().clone()
    }

    /// Synchronises a repository of WEB; answers the one Authorization header it used.
    async fn sync(&mut self, full_name: &str) -> String {
        let id = self.repo(full_name).await["id"].as_i64().unwrap();
        self.hub.github.forget_calls();
        self.hub.admin.post(&format!("/api/m/github/repos/{id}/sync"), json!({})).await;
        let tokens: Vec<String> = self.hub.github.calls().into_iter().map(|call| call.authorization).collect();
        assert!(!tokens.is_empty() && tokens.windows(2).all(|pair| pair[0] == pair[1]), "one sync, one token: {tokens:?}");

        tokens[0].clone()
    }
}

fn pull(number: i64, title: &str, branch: &str) -> Value {
    json!({
        "action": "opened",
        "repository": { "full_name": "acme/web" },
        "pull_request": {
            "number": number, "title": title, "body": "", "state": "open", "draft": false, "merged": false, "user": { "login": "octocat" },
            "head": { "ref": branch, "sha": format!("sha-{number}") }, "base": { "ref": "main" },
            "html_url": format!("https://github.com/acme/web/pull/{number}"), "updated_at": chrono::Utc::now().to_rfc3339()
        }
    })
}

fn push(repo: &str, branch: &str) -> Value {
    json!({ "ref": format!("refs/heads/{branch}"), "after": "abc", "created": true, "commits": [], "repository": { "full_name": repo } })
}

fn installation(id: i64, action: &str) -> Value {
    json!({
        "action": action,
        "installation": { "id": id, "account": { "login": "acme", "type": "Organization" }, "repository_selection": "selected", "suspended_at": null },
        "repositories": [{ "id": 101, "full_name": "acme/web" }]
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_manual_webhook_reads_only_signed_deliveries_and_each_once() {
    let mut legacy = Legacy::new().await;
    legacy.hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Login" })).await;
    let payload = pull(1, "WEB-1 Login", "feature/login");

    assert_eq!(legacy.deliver_as("pull_request", &payload, "a", Some("sha256=00".into())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(legacy.deliver_as("pull_request", &payload, "a", Some("nonsense".into())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(legacy.hub.admin.get("/api/issues/WEB-1").await["ext"], json!({}));

    assert_eq!(legacy.deliver_as("pull_request", &payload, "a", None).await.0, StatusCode::OK);
    assert_eq!(legacy.deliver_as("pull_request", &payload, "a", None).await.1["outcome"], "duplicate");
    assert_eq!(legacy.deliver("ping", json!({ "zen": "Keep it logically awesome." })).await["outcome"], "pong");

    let mut elsewhere = pull(2, "WEB-1 again", "x");
    elsewhere["repository"]["full_name"] = json!("someone/else");
    assert!(legacy.deliver("pull_request", elsewhere).await["outcome"].as_str().unwrap().starts_with("ignored"));

    let secrets = legacy.hub.admin.get("/api/m/github/settings").await;
    assert!(secrets["webhookSecretHint"].as_str().unwrap().starts_with('…'));
    assert!(!secrets.to_string().contains(&legacy.secret), "the secret is shown once, when generated");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_instance_token_serves_what_no_installation_reaches() {
    let mut legacy = Legacy::new().await;
    let auth = format!("Bearer {INSTANCE_TOKEN}");

    // A token GitHub rejects is reported; the saved one is shown only by its end.
    legacy.hub.admin.put("/api/m/github/settings", json!({ "token": "wrong" })).await;
    let web = legacy.repo("acme/web").await["id"].as_i64().unwrap();
    assert_eq!(legacy.hub.admin.refused(Method::POST, &format!("/api/m/github/repos/{web}/sync"), Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    assert_eq!(legacy.repo("acme/web").await["syncError"], "GitHub rejected the token");
    let settings = legacy.hub.admin.put("/api/m/github/settings", json!({ "token": INSTANCE_TOKEN })).await;
    assert_eq!(settings["tokenHint"], "…oken");
    assert_eq!(legacy.sync("acme/web").await, auth);

    // Once the app reaches acme/web, acme/api alone keeps the instance's token, branches too.
    legacy.hub.claim(5).await;
    assert!(legacy.sync("acme/web").await.starts_with("Bearer ghs_"));
    assert_eq!(legacy.sync("acme/api").await, auth, "a repository the app does not reach keeps the instance token");
    let issue =
        legacy.hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await["key"].as_str().unwrap().to_string();
    let api = legacy.repo("acme/api").await["id"].as_i64().unwrap();
    legacy.hub.github.forget_calls();
    legacy.hub.admin.post(&format!("/api/m/github/issues/{issue}/branch"), json!({ "repoId": api, "name": format!("{issue}-card") })).await;
    let calls = legacy.hub.github.calls();
    assert!(!calls.is_empty() && calls.iter().all(|call| call.authorization == auth), "{calls:?}");

    legacy.hub.event("installation", installation(5, "deleted")).await;
    assert_eq!(legacy.sync("acme/web").await, auth, "an uninstalled app hands the repository back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_webhook_is_skipped_for_a_repository_the_app_reaches() {
    let mut legacy = Legacy::new().await;
    let secret = legacy.secret.clone();
    legacy.hub.claim(5).await;
    let branches = legacy.repo("acme/web").await["branches"].clone();

    let (_, through_app) = legacy.hub.event_as("push", &push("acme/web", "feature/a"), &secret, MANUAL_WEBHOOK).await;
    assert_eq!(through_app["outcome"], "ignored: this repository sends events through the GitHub App");
    assert_eq!(legacy.repo("acme/web").await["branches"], branches);

    let (_, manual) = legacy.hub.event_as("push", &push("acme/api", "feature/b"), &secret, MANUAL_WEBHOOK).await;
    assert!(manual["outcome"].as_str().unwrap().starts_with("branch"), "{manual}");

    assert_eq!(legacy.hub.admin.get("/api/m/github/app").await["manualWebhooks"], json!(["acme/web"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_instance_token_and_the_manual_webhook_serve_organization_1_alone() {
    let mut legacy = Legacy::new().await;
    legacy.hub.claim(5).await;
    let app = legacy.hub.app.clone();
    let github = legacy.hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut legacy.hub.admin, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;

    assert_eq!(second.get("/api/m/github/settings").await["tokenHint"], Value::Null, "the instance's token does not serve organization 2");
    for (method, path, body) in [
        (Method::PUT, "/api/m/github/settings", Some(json!({ "token": "ghp_theirs" }))),
        (Method::POST, "/api/m/github/settings/webhook-secret", Some(json!({}))),
    ] {
        assert_eq!(second.refused(method, path, body).await, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(legacy.hub.admin.get("/api/m/github/settings").await["tokenHint"].is_string());

    // Without an installation of its own organization 2 does not call GitHub with the instance's token.
    second.post("/api/m/github/projects/OTH/repos", json!({ "fullName": "acme/other" })).await;
    let other_repo = second.get("/api/m/github/projects/OTH").await["repos"][0]["id"].as_i64().unwrap();
    github.forget_calls();
    assert_eq!(second.refused(Method::POST, &format!("/api/m/github/repos/{other_repo}/sync"), Some(json!({}))).await, StatusCode::CONFLICT);
    assert!(github.calls().is_empty(), "no call with the instance's token");

    // Organization 2's installation reaches acme/web too; organization 1 falls back to its own token.
    Hub::claim_as(&github, &mut second, 7).await;
    legacy.hub.admin.delete("/api/m/github/app/installations/5").await;
    assert_eq!(
        legacy.sync("acme/web").await,
        format!("Bearer {INSTANCE_TOKEN}"),
        "organization 2's installation does not call GitHub for organization 1"
    );
}
