//! The instance's GitHub App against a stand-in GitHub: registering it from a manifest,
//! claiming an installation, its webhook, and the installation tokens synchronisation uses.

mod common;

use axum::http::{Method, StatusCode};
use common::github::{branch, parameter, public_app, Hub, Throttle, APP_EVENTS, WEBHOOK_SECRET};
use common::{test_app, Client};
use hub_app::services::retention;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

/// An instance with project WEB and repositories acme/web and acme/api, connected before
/// anything could call GitHub for them.
async fn web() -> Hub {
    let mut hub = Hub::start().await;
    hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    hub.connect("WEB", "acme/web").await;
    hub.connect("WEB", "acme/api").await;

    hub
}

impl Hub {
    async fn repo(&mut self, full_name: &str) -> Value {
        let code = self.admin.get("/api/m/github/projects/WEB").await;

        code["repos"].as_array().unwrap().iter().find(|repo| repo["fullName"] == full_name).unwrap().clone()
    }

    /// Synchronises a repository of WEB; answers the one Authorization header it used.
    async fn sync(&mut self, full_name: &str) -> String {
        let id = self.repo(full_name).await["id"].as_i64().unwrap();
        self.github.forget_calls();
        self.admin.post(&format!("/api/m/github/repos/{id}/sync"), json!({})).await;
        let tokens: Vec<String> = self.github.calls().into_iter().map(|call| call.authorization).collect();
        assert!(tokens.windows(2).all(|pair| pair[0] == pair[1]), "one sync, one token: {tokens:?}");

        tokens[0].clone()
    }

    /// Asks to synchronise a repository of WEB that nothing reaches; answers the refusal, after
    /// checking that GitHub was not called.
    async fn unreached(&mut self, full_name: &str) -> StatusCode {
        let id = self.repo(full_name).await["id"].as_i64().unwrap();
        self.github.forget_calls();
        let status = self.admin.refused(Method::POST, &format!("/api/m/github/repos/{id}/sync"), Some(json!({}))).await;
        assert!(self.github.calls().is_empty(), "{full_name}: {:?}", self.github.calls());

        status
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

    let mut hub = web().await;
    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    assert_eq!(member.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(member.refused(Method::GET, "/api/m/github/app", None).await, StatusCode::FORBIDDEN);
    assert_eq!(
        hub.admin.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({ "organization": "acme/../x" }))).await,
        StatusCode::BAD_REQUEST
    );

    // GitHub pings a new app before team-hub has its secret: answered, and nothing else is read.
    let ping = hub.event_as("ping", &json!({ "zen": "Hi" }), "no secret yet", APP_EVENTS).await;
    assert_eq!((ping.0, ping.1["outcome"].as_str()), (StatusCode::OK, Some("pong")));
    let early = hub.event_as("push", &push("acme/web", Some(5), "x"), "no secret yet", APP_EVENTS).await;
    assert_eq!(early.0, StatusCode::SERVICE_UNAVAILABLE);

    let organization = hub.admin.post("/api/m/github/app/manifest", json!({ "organization": "acme", "webUrl": hub.github.url })).await;
    assert!(organization["action"].as_str().unwrap().starts_with(&format!("{}/organizations/acme/settings/apps/new?state=", hub.github.url)));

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
    assert_eq!(manifest["default_permissions"]["members"], "read", "who owns a GitHub organization, asked before claiming its installation");

    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/created?code=good&state={}", started["state"].as_str().unwrap())).await;
    assert!(location.unwrap().starts_with("/settings/github?error="), "a state is used once");

    let app = hub.admin.get("/api/m/github/app").await;
    assert_eq!((app["registered"].as_bool(), app["slug"].as_str()), (Some(true), Some("team-hub-test")));
    assert!(app["privateKeyHint"].is_string());
    assert_eq!(app["installUrl"], format!("{}/apps/team-hub-test/installations/new", hub.github.url));
    assert_eq!(hub.admin.refused(Method::POST, "/api/m/github/app/manifest", Some(json!({}))).await, StatusCode::CONFLICT, "one app per instance");
    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/created?code=good&state={state}")).await;
    assert!(location.unwrap().starts_with("/settings/github?error="), "a registration started earlier does not replace the app");

    let removed = hub.admin.delete("/api/m/github/app").await;
    assert_eq!((removed["registered"].as_bool(), removed["privateKeyHint"].is_null()), (Some(false), true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_enterprise_address_brings_its_api_address_with_it() {
    let mut admin = Client::new(build_router(public_app()));
    admin.setup(false).await;

    admin.post("/api/m/github/app/manifest", json!({ "webUrl": "https://ghes.example/" })).await;

    assert_eq!(admin.get("/api/m/github/settings").await["apiUrl"], "https://ghes.example/api/v3", "the manifest code goes to the same host");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_is_offered_the_repositories_the_app_reaches() {
    let mut hub = web().await;
    hub.admin.post("/api/projects", json!({ "key": "OPS", "name": "Ops" })).await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];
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
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];

    let landed = hub.install(99).await;
    assert!(landed.starts_with("/settings/github?error=Your%20GitHub%20account%20cannot%20see"), "{landed}");
    assert!(hub.installations().await.is_empty(), "a forged installation number claims nothing");

    let (_, location) = hub.admin.visit("/hooks/github/app/setup?setup_action=request").await;
    assert_eq!(location.as_deref(), Some("/settings/github?installed=requested"), "an organization owner still has to approve it");

    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    let github = hub.github.clone();
    assert!(Hub::install_as(&github, &mut member, 5).await.starts_with("/settings/github?error="), "only an owner claims");

    // A state another owner was handed does not work for, nor is spent by, someone else.
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");
    let (mut other, other_id) = hub.admin.member("Olga Owner", "olga@example.com").await;
    hub.admin.patch(&format!("/api/users/{other_id}"), json!({ "orgRole": "owner" })).await;
    let (_, location) = hub.admin.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await;
    let state = parameter(&location.unwrap(), "state").unwrap();
    let (_, location) = other.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await;
    assert!(
        location.unwrap().starts_with("/settings/github?error=This%20connection%20did%20not%20start"),
        "another owner's state is refused"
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
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];

    assert_eq!(hub.event_as("push", &push("acme/web", Some(5), "x"), "not the secret", APP_EVENTS).await.0, StatusCode::UNAUTHORIZED);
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
    let (_, first) = hub.event_as("push", &payload, WEBHOOK_SECRET, APP_EVENTS).await;
    hub.deliveries -= 1;
    let (_, again) = hub.event_as("push", &payload, WEBHOOK_SECRET, APP_EVENTS).await;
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
    hub.github.state().listing_failures = 10;
    let (status, _) = hub.event_as("installation_repositories", &switched, WEBHOOK_SECRET, APP_EVENTS).await;
    assert_ne!(status, StatusCode::OK, "GitHub did not answer, so the delivery fails and is sent again");
    hub.deliveries -= 1;
    hub.github.state().listing_failures = 0;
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
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];
    // GitHub hands out tokens about to expire; one of those is not reused.
    hub.github.state().token_minutes = 4;
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    hub.event("installation", installation(5, "created")).await;

    let before = hub.github.state().tokens_minted;
    assert!(hub.sync("acme/web").await.starts_with("Bearer ghs_"));
    assert!(hub.sync("acme/web").await.starts_with("Bearer ghs_"));
    assert_eq!(hub.github.state().tokens_minted - before, 2);

    hub.github.state().token_minutes = 60;
    let before = hub.github.state().tokens_minted;
    let first = hub.sync("acme/web").await;
    assert_eq!(hub.sync("acme/web").await, first, "a fresh token is kept for the hour");
    assert_eq!(hub.github.state().tokens_minted - before, 1);

    assert_eq!(hub.unreached("acme/api").await, StatusCode::CONFLICT, "a repository the app does not reach is not called");

    // Branches go through the app too; in a repository it does not reach, none is made.
    let issue = hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await["key"].as_str().unwrap().to_string();
    let repo = hub.repo("acme/web").await["id"].as_i64().unwrap();
    hub.github.forget_calls();
    hub.admin.post(&format!("/api/m/github/issues/{issue}/branch"), json!({ "repoId": repo, "name": format!("{issue}-card") })).await;
    let calls = hub.github.calls();
    assert!(!calls.is_empty() && calls.iter().all(|call| call.authorization.starts_with("Bearer ghs_")), "{calls:?}");
    let repo = hub.repo("acme/api").await["id"].as_i64().unwrap();
    hub.github.forget_calls();
    let branch = json!({ "repoId": repo, "name": format!("{issue}-api") });
    assert_eq!(hub.admin.refused(Method::POST, &format!("/api/m/github/issues/{issue}/branch"), Some(branch)).await, StatusCode::CONFLICT);
    assert!(hub.github.calls().is_empty());

    hub.event("installation", installation(5, "deleted")).await;
    assert_eq!(hub.unreached("acme/web").await, StatusCode::CONFLICT, "an uninstalled app no longer calls GitHub for the repository");
}

/// The poll reads its list of repositories once, and works through it for a while (TEAM-178).
#[tokio::test(flavor = "multi_thread")]
async fn a_synchronisation_under_way_as_its_organization_is_suspended_stores_nothing_and_is_no_fault_of_the_repository() {
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];
    hub.install(5).await;
    hub.event("installation", installation(5, "created")).await;
    hub.sync("acme/web").await;
    let before = hub.repo("acme/web").await;
    let app = hub.app.clone();
    let suspended_at = |value: &str| app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET suspended_at = {value} WHERE id = 1"), [])?)).unwrap();
    let repo = app.read(hub_mod_github::model::repos_to_poll).unwrap().into_iter().find(|repo| repo.full_name == "acme/web").unwrap();

    suspended_at("'2026-12-22T10:00:00.000Z'");
    let worker = app.clone();
    let outcome = tokio::task::spawn_blocking(move || hub_mod_github::client::sync_and_record(&worker, &repo)).await.unwrap();
    assert_eq!(outcome.unwrap_err().code, hub_app::services::org_deletion::FROZEN);
    let after = hub.repo("acme/web").await;
    assert_eq!((after["lastSyncedAt"].clone(), after["syncError"].clone()), (before["lastSyncedAt"].clone(), Value::Null));

    suspended_at("NULL");
    hub.sync("acme/web").await;
    assert_ne!(hub.repo("acme/web").await["lastSyncedAt"], before["lastSyncedAt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_installation_nothing_calls_github_and_no_manual_webhook_is_taken() {
    let mut hub = web().await;
    hub.register().await;

    // A token or a webhook secret pasted on the instance is not taken: the settings are GitHub's address.
    let settings = hub.admin.put("/api/m/github/settings", json!({ "token": "ghp_pasted", "webhookSecret": "pasted" })).await;
    assert_eq!(settings, json!({ "apiUrl": hub.github.url }));
    assert_eq!(hub.admin.get("/api/m/github/settings").await, settings);
    assert_eq!(hub.admin.refused(Method::POST, "/api/m/github/settings/webhook-secret", Some(json!({}))).await, StatusCode::NOT_FOUND);

    assert_eq!(hub.unreached("acme/web").await, StatusCode::CONFLICT, "no installation, no call to GitHub");
    let issue = hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await["key"].as_str().unwrap().to_string();
    let repo = hub.repo("acme/web").await["id"].as_i64().unwrap();
    hub.github.forget_calls();
    let branch = json!({ "repoId": repo, "name": format!("{issue}-card") });
    assert_eq!(hub.admin.refused(Method::POST, &format!("/api/m/github/issues/{issue}/branch"), Some(branch)).await, StatusCode::CONFLICT);
    assert!(hub.github.calls().is_empty(), "{:?}", hub.github.calls());

    // Events come through the app's webhook alone.
    let branches = hub.repo("acme/web").await["branches"].clone();
    let (status, _) = hub.event_as("push", &push("acme/web", None, "feature/a"), "pasted", "/hooks/github").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(hub.repo("acme/web").await["branches"], branches);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_serves_only_the_organization_that_claimed_it() {
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5, 7];
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    let app = hub.app.clone();
    let github = hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;

    // The app's registration and the address of GitHub are the instance's.
    for (method, path, body) in [
        (Method::PUT, "/api/m/github/settings", Some(json!({ "apiUrl": "https://api.theirs.example" }))),
        (Method::POST, "/api/m/github/app/manifest", Some(json!({ "webUrl": github.url }))),
        (Method::DELETE, "/api/m/github/app", None),
    ] {
        assert_eq!(second.refused(method, path, body).await, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(second.get("/api/m/github/app").await["installUrl"].is_string(), "organization 2 still installs the instance's app");

    assert_eq!(second.get("/api/m/github/projects/OTH/repo-suggestions").await, json!([]), "nor are the repositories it reaches");
    for (method, path) in [(Method::DELETE, "/api/m/github/app/installations/5"), (Method::POST, "/api/m/github/app/installations/5/refresh")] {
        let theirs = second.send(method.clone(), path, None).await;
        let nowhere = second.send(method, &path.replace('5', "9999"), None).await;
        assert_eq!(theirs, nowhere, "{path}: another company's installation answers like a missing one");
    }
    let refused = Hub::install_as(&github, &mut second, 5).await;
    assert!(refused.starts_with("/settings/github?error=Another%20organization"), "{refused}");
    assert_eq!(hub.installations().await[0]["state"], "connected", "and keeps it");
    let mut suspended = installation(5, "suspend");
    suspended["installation"]["suspended_at"] = json!("2026-12-01T00:00:00Z");
    assert_eq!(hub.event("installation", suspended).await, "installation suspended");
    assert_eq!(hub.installations().await[0]["state"], "suspended");
    let refused = Hub::install_as(&github, &mut second, 5).await;
    assert!(refused.starts_with("/settings/github?error=Another%20organization"), "also while GitHub has it suspended: {refused}");
    assert_eq!(hub.event("installation", installation(5, "unsuspend")).await, "installation resumed");

    // Without an installation of its own organization 2 does not call GitHub.
    second.post("/api/m/github/projects/OTH/repos", json!({ "fullName": "acme/other" })).await;
    let code = second.get("/api/m/github/projects/OTH").await;
    let other_repo = code["repos"][0]["id"].as_i64().unwrap();
    hub.github.forget_calls();
    assert_eq!(second.refused(Method::POST, &format!("/api/m/github/repos/{other_repo}/sync"), Some(json!({}))).await, StatusCode::CONFLICT);
    assert!(hub.github.calls().is_empty(), "no call at all");

    // Organization 2's own installation reaches acme/web too, a repository of organization 1.
    assert_eq!(Hub::install_as(&github, &mut second, 7).await, "/settings/github?installed=acme");
    assert_eq!(second.get("/api/m/github/projects/OTH/repo-suggestions").await, json!(["acme/other", "acme/web"]));
    assert_eq!(hub.installations().await.len(), 1);

    let branches = hub.repo("acme/web").await["branches"].clone();
    assert_eq!(hub.event("push", push("acme/web", Some(7), "feature/theirs")).await, "ignored: this repository is not connected to a project");
    assert_eq!(hub.repo("acme/web").await["branches"], branches, "organization 2's delivery does not reach organization 1's repository");
    let logged =
        |deliveries: &Value| deliveries.as_array().unwrap().iter().any(|delivery| delivery["outcome"].as_str().unwrap().contains("not connected"));
    assert!(logged(&second.get("/api/m/github/deliveries").await), "the delivery is in the log of the organization it came for");
    assert!(!logged(&hub.admin.get("/api/m/github/deliveries").await), "and in no other");

    hub.admin.delete("/api/m/github/app/installations/5").await;
    assert_eq!(hub.unreached("acme/web").await, StatusCode::CONFLICT, "organization 2's installation does not call GitHub for organization 1");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_unfinished_installation_sends_is_shown_to_nobody_until_its_organization_finishes() {
    let mut hub = web().await;
    hub.register().await;
    let app = hub.app.clone();
    let github = hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    assert_eq!(Hub::link_with(&github, &mut second, json!({ "id": 700, "login": "olga-gh" })).await, "/settings/profile?github=linked");

    // Organization 2's administrator installs the app on GitHub and leaves at the sign-in.
    let (_, location) = second.visit("/hooks/github/app/setup?installation_id=7&setup_action=install").await;
    assert!(location.unwrap().starts_with(&format!("{}/login/oauth/authorize", github.url)));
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
    hub.github.state().user_installations = vec![7];
    assert_eq!(Hub::install_as(&github, &mut second, 7).await, "/settings/github?installed=acme");
    assert_eq!(second.get("/api/m/github/app").await["unfinished"], json!([]));
    second.visit("/hooks/github/app/setup?installation_id=7&setup_action=install").await;
    assert_eq!(second.get("/api/m/github/app").await["unfinished"], json!([]), "a connected installation started again is not unfinished");
    assert_eq!(outcomes(second.get("/api/m/github/deliveries").await), ["ignored: unknown installation", "installation created"]);
    assert_eq!(outcomes(hub.admin.get("/api/m/github/deliveries").await), Vec::<String>::new());

    // A number another organization has connected is unfinished like any other.
    let unfinished_ids =
        |state: Value| -> Vec<i64> { state["unfinished"].as_array().unwrap().iter().map(|row| row["installationId"].as_i64().unwrap()).collect() };
    hub.github.state().user_installations = vec![5, 7];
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
    assert_eq!(Hub::install_as(&github, &mut second, 5).await, "/settings/github?installed=acme");
    assert_eq!(outcomes(second.get("/api/m/github/deliveries").await).first().map(String::as_str), Some("ignored: unknown installation"));
    assert_eq!(unfinished_ids(second.get("/api/m/github/app").await), [9999]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_is_to_be_deleted_neither_starts_nor_finishes_an_installation() {
    let mut hub = web().await;
    hub.register().await;
    let app = hub.app.clone();
    let github = hub.github.clone();
    github.state().user_installations = vec![7, 8];
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let rows = |sql: &str| app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get::<_, i64>(0))?)).unwrap();
    let freeze = |frozen: bool| {
        let after = if frozen { Some("2099-01-01T00:00:00.000Z") } else { None };
        app.db.write(|tx| Ok(tx.execute("UPDATE organization SET delete_after = ?1 WHERE id = 2", [after])?)).unwrap();
    };

    // Olga links her GitHub account first: only a linked account starts an installation.
    assert_eq!(Hub::link_with(&github, &mut second, json!({ "id": 1, "login": "hub-owner" })).await, "/settings/profile?github=linked");

    // Started before the request to delete it, finished after.
    let (_, location) = second.visit("/hooks/github/app/setup?installation_id=7&setup_action=install").await;
    let state = parameter(&location.unwrap(), "state").unwrap();
    freeze(true);
    let (_, location) = second.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await;
    assert!(location.as_deref().unwrap_or("").starts_with("/settings/github?error="), "{location:?}");

    // Started after it.
    let landed = Hub::install_as(&github, &mut second, 8).await;
    assert!(landed.starts_with("/settings/github?error="), "{landed}");

    assert_eq!(rows("SELECT count(*) FROM gh_installation WHERE org_id = 2"), 0);
    assert_eq!(rows("SELECT count(*) FROM gh_unfinished_installation WHERE org_id = 2 AND installation_id = 8"), 0);
    assert_eq!(rows("SELECT count(*) FROM org_audit WHERE org_id = 2 AND kind = 'github.connected'"), 0);

    // Taken back, it connects as before.
    freeze(false);
    assert_eq!(Hub::install_as(&github, &mut second, 8).await, "/settings/github?installed=acme");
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
    let run =
        requester.post(&format!("/api/m/agents/issues/{issue}/runs"), json!({ "kind": "implement", "repo": repo, "onRunner": runner_id })).await;
    let claimed = runner.post("/api/m/agents/runs/claim", json!({ "runnerId": runner_id, "kinds": ["implement"] })).await;
    assert_eq!(claimed["run"]["id"], run["id"], "{claimed}");

    (run["id"].as_i64().unwrap(), claimed["credentials"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_runner_gets_a_token_for_the_repository_of_its_work_alone() {
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    hub.event("installation", installation(5, "created")).await;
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
    let git_base = json!(hub.github.url.trim_end_matches('/'));
    assert_eq!(credentials["gitBase"], git_base);
    // And whose the commits are: nobody's mailbox, as the requester linked no account here.
    assert_eq!(credentials["commitAuthor"], json!({ "name": "Bartek Admin", "email": "1@users.noreply.hub.example" }));
    // So is the desktop app's Clone…, through the project's repositories.
    let repositories = hub.admin.get("/api/projects/WEB/repositories").await;
    assert_eq!(repositories[0]["fullName"], "acme/web", "{repositories}");
    assert_eq!(repositories[0]["gitBase"], git_base, "{repositories}");
    assert_eq!(hub.github.state().token_requests.last(), Some(&json!({ "repositories": ["web"], "permissions": { "contents": "write" } })));

    // Before it runs out, the runner holding the run asks for another; nobody else may.
    let renewed = cloud.post(&format!("/api/m/agents/runs/{run}/git-token"), json!({})).await;
    assert!(renewed["githubToken"].as_str().is_some_and(|token| token.starts_with("ghs_") && token != first), "{renewed}");
    let (mut anna, _) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    assert_eq!(anna.refused(Method::POST, &format!("/api/m/agents/runs/{run}/git-token"), Some(json!({}))).await, StatusCode::FORBIDDEN);

    // A repository the app does not reach, one not connected to the project, and one connected
    // to another project: nothing to give the runner for git, and nobody's own key either. The
    // run ends saying why, and nothing is asked of the app.
    let before = hub.github.state().tokens_minted;
    for (issue, repo) in [("WEB-1", "acme/api"), ("WEB-1", "evil/elsewhere"), ("OTH-1", "acme/web")] {
        let run =
            hub.admin.post(&format!("/api/m/agents/issues/{issue}/runs"), json!({ "kind": "implement", "repo": repo, "onRunner": "cloud-1" })).await;
        let claim = json!({ "runnerId": "cloud-1", "kinds": ["implement"] });
        assert_eq!(cloud.refused(Method::POST, "/api/m/agents/runs/claim", Some(claim)).await, StatusCode::CONFLICT, "{issue} in {repo}");
        let ended = hub.admin.get(&format!("/api/m/agents/runs/{}", run["id"])).await;
        assert_eq!(ended["run"]["state"], "failed", "{issue} in {repo}");
        assert!(ended["run"]["summary"].as_str().unwrap().contains("No GitHub App installation reaches"), "{ended}");
    }
    assert_eq!(hub.github.state().tokens_minted, before);

    // The desktop app (somebody at their computer) uses that person's own git sign-in: it is
    // given nothing, and cannot renew anything.
    let mut laptop = with_token(&mut hub.admin).await;
    laptop
        .post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "laptop", "name": "Laptop", "kinds": ["implement"], "version": "0.1.0" }))
        .await;
    let (own, credentials) = claimed_run(&mut hub.admin, &mut laptop, "laptop", "WEB-1", "acme/web").await;
    assert_eq!(credentials, Value::Null);
    assert_eq!(laptop.refused(Method::POST, &format!("/api/m/agents/runs/{own}/git-token"), Some(json!({}))).await, StatusCode::CONFLICT);

    // A test job in acme/web is cloned with such a token too.
    let claim = json!({ "runnerId": "cloud-1", "runnerName": "Cloud 1", "interactive": false, "shared": true, "version": "0.1.0" });
    assert_eq!(cloud.post("/api/m/e2e/jobs/claim", claim.clone()).await, Value::Null);
    hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web" })).await;
    hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({ "onRunner": "cloud-1" })).await;
    let job = cloud.post("/api/m/e2e/jobs/claim", claim).await;
    assert!(
        job["credentials"]["githubToken"].as_str().is_some_and(|token| token.starts_with("ghs_"))
            && job["credentials"]["githubTokenExpiresAt"].is_string(),
        "{job}"
    );
    assert_eq!(job["credentials"]["gitBase"], git_base);
}

/// Opens a pull request of WEB-1 in acme/web from a new branch `head` as `client`, for agent
/// run `run` when given; answers the Authorization header GitHub was called with to open it.
async fn pull_request_by(hub: &mut Hub, client: &mut Client, head: &str, run: Option<i64>) -> String {
    hub.github.state().repository.branches.push(branch(head, &format!("sha-{head}")));
    let repo = hub.repo("acme/web").await["id"].clone();
    let mut body = json!({ "repoId": repo, "head": head });
    if let Some(run) = run {
        body["runId"] = json!(run);
    }
    hub.github.forget_calls();
    client.post("/api/m/github/issues/WEB-1/pull-request", body).await;
    let opened = hub.github.calls().into_iter().find(|call| call.method == "POST" && call.path == "/repos/acme/web/pulls");

    opened.expect("a pull request was opened").authorization
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_runner_of_ones_own_the_work_and_its_pull_request_are_the_requesters() {
    let mut hub = web().await;
    hub.register().await;
    hub.claim(5).await;
    hub.event("installation", installation(5, "created")).await;
    hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await;
    let (mut anna, _) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    let mut own = with_token(&mut hub.admin).await;
    let beat = json!({ "runnerId": "box", "name": "Build box", "kinds": ["implement"], "version": "0.1.0", "interactive": false });
    own.post("/api/m/agents/runners/heartbeat", beat).await;
    let claim = json!({ "runnerId": "box", "kinds": ["implement"] });
    let git_base = json!(hub.github.url.trim_end_matches('/'));

    // The owner's run before they linked GitHub: the runner would work as them, and cannot.
    let unlinked = hub.admin.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement", "repo": "acme/web", "onRunner": "box" })).await;
    assert_eq!(own.refused(Method::POST, "/api/m/agents/runs/claim", Some(claim.clone())).await, StatusCode::CONFLICT);
    let ended = hub.admin.get(&format!("/api/m/agents/runs/{}", unlinked["id"])).await;
    assert!(ended["run"]["summary"].as_str().unwrap().contains("Settings → Profile"), "{ended}");

    // Linked: the owner's own token, from their link; renewed from it too.
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let (run, credentials) = claimed_run(&mut hub.admin, &mut own, "box", "WEB-1", "acme/web").await;
    // Their commits are shown as theirs on GitHub, by the noreply address it gives their account.
    let author = json!({ "name": "Bartek Admin", "email": "583231+octocat@users.noreply.127.0.0.1" });
    assert_eq!(credentials, json!({ "githubToken": "ghu_user", "gitBase": git_base, "commitAuthor": author }));
    assert_eq!(own.post(&format!("/api/m/agents/runs/{run}/git-token"), json!({})).await["githubToken"], "ghu_user");
    assert_eq!(own.post(&format!("/api/m/agents/runs/{run}/git-token"), json!({})).await["commitAuthor"], author);

    // The pull request the runner opens for that run is the owner's: GitHub is called with their
    // token. Without the run, or from somebody who does not hold it, the app opens it.
    assert_eq!(pull_request_by(&mut hub, &mut own, "agent/web-1-a", Some(run)).await, "Bearer ghu_user");
    assert!(pull_request_by(&mut hub, &mut own, "agent/web-1-b", None).await.starts_with("Bearer ghs_"));
    assert!(pull_request_by(&mut hub, &mut anna, "agent/web-1-c", Some(run)).await.starts_with("Bearer ghs_"));

    // Anna's run on the owner's machine: no person's token goes there, a token of the app for the
    // repository does; her pull request is the app's, for she linked no account.
    let (theirs, credentials) = claimed_run(&mut anna, &mut own, "box", "WEB-1", "acme/web").await;
    assert!(credentials["githubToken"].as_str().unwrap().starts_with("ghs_"), "{credentials}");
    assert_eq!(credentials["commitAuthor"]["name"], "Anna Nowak");
    assert!(!credentials.to_string().contains("anna@example.com"), "{credentials}");
    assert!(pull_request_by(&mut hub, &mut own, "agent/web-1-d", Some(theirs)).await.starts_with("Bearer ghs_"));

    // In a repository the app does not reach, Anna's run gets nothing there: it ends.
    anna.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement", "repo": "acme/api", "onRunner": "box" })).await;
    assert_eq!(own.refused(Method::POST, "/api/m/agents/runs/claim", Some(claim)).await, StatusCode::CONFLICT);

    // Unlinked, the owner's token is taken back on GitHub and no longer renewed.
    hub.admin.delete("/api/m/github/me/link").await;
    assert_eq!(hub.github.state().revoked_grants, ["ghu_user"]);
    assert_eq!(own.refused(Method::POST, &format!("/api/m/agents/runs/{run}/git-token"), Some(json!({}))).await, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_holds_somebody_elses_run_never_opens_its_pull_request_in_their_name() {
    let mut hub = web().await;
    hub.register().await;
    hub.claim(5).await;
    hub.event("installation", installation(5, "created")).await;
    hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await;
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let (mut anna, _) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    let mut annas = with_token(&mut anna).await;
    let beat = json!({ "runnerId": "annas-box", "name": "Anna's box", "kinds": ["implement"], "version": "0.1.0", "interactive": false });
    annas.post("/api/m/agents/runners/heartbeat", beat).await;

    // The administrator's run, shared with anybody's runner: Anna's takes it, with a token of
    // the app for the repository and never the administrator's own.
    let run = hub.admin.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement", "repo": "acme/web", "shared": true })).await;
    let claimed = annas.post("/api/m/agents/runs/claim", json!({ "runnerId": "annas-box", "kinds": ["implement"] })).await;
    assert_eq!(claimed["run"]["id"], run["id"], "{claimed}");
    assert!(claimed["credentials"]["githubToken"].as_str().unwrap().starts_with("ghs_"), "{claimed}");
    assert!(!claimed.to_string().contains("ghu_"), "{claimed}");

    // Its pull request, opened by Anna's runner for that run, is the app's: the administrator
    // linked an account, and it is still not used for somebody else's machine.
    let opened = pull_request_by(&mut hub, &mut annas, "agent/web-1-shared", run["id"].as_i64()).await;
    assert!(opened.starts_with("Bearer ghs_"), "{opened}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_branches_to_test_are_listed_through_the_app_for_anybody_who_sees_the_project() {
    let mut hub = web().await;
    hub.register().await;
    // No installation reaches it yet: connected to the project, it is kept only for people's own
    // runners (TEAM-103), with a warning.
    let kept = hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web", "ownRunnersOnly": true })).await;
    assert_eq!(kept["repoUnreachable"], true, "{kept}");
    let (mut anna, _) = hub.admin.member("Anna Nowak", "anna@example.com").await;

    // No installation yet: the branch is typed.
    let before = anna.get("/api/m/e2e/projects/WEB/branches").await;
    assert_eq!(before["available"], false, "{before}");

    hub.claim(5).await;
    hub.github.forget_calls();
    let listed = anna.get("/api/m/e2e/projects/WEB/branches").await;
    let names: Vec<&str> = listed["branches"].as_array().unwrap().iter().map(|branch| branch["name"].as_str().unwrap()).collect();
    assert_eq!((&listed["available"], &listed["defaultBranch"]), (&json!(true), &json!("trunk")), "{listed}");
    assert_eq!(names, ["trunk", "feature/WEB-1-sync"]);
    let tokens: Vec<String> = hub.github.calls().into_iter().map(|call| call.authorization).collect();
    assert!(!tokens.is_empty() && tokens.iter().all(|token| token.starts_with("Bearer ghs_")), "{tokens:?}");
}

/// The Tests settings take a new repository only when a shared runner could be given a token
/// for it at claim (TEAM-96): connected to the project and reached by an installation of the
/// project's organization, as the stored installations say, without asking GitHub. Being
/// connected alone is not enough (TEAM-103).
#[tokio::test(flavor = "multi_thread")]
async fn the_tests_settings_take_only_a_repository_an_installation_of_the_organization_reaches_in_the_project() {
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().installation_repos.push(json!({ "id": 103, "full_name": "acme/other", "default_branch": "main" }));
    hub.claim(5).await;
    hub.github.forget_calls();

    // acme/web is connected to WEB and installation 5 reaches it: saved, in any case.
    let saved = hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "ACME/Web" })).await;
    assert_eq!((saved["repo"].as_str(), saved["repoUnreachable"].as_bool()), (Some("ACME/Web"), Some(false)), "{saved}");

    // Reached by the installation but not connected to WEB (as the repository PDF had saved), or
    // neither: each is refused with the fix, and the one saved stays.
    for repo in ["acme/other", "evil/elsewhere"] {
        let (status, body) = hub.admin.send(Method::PUT, "/api/m/e2e/projects/WEB/settings", Some(json!({ "repo": repo }))).await;
        assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("repo_unreachable")), "{repo}: {body}");
        assert!(body["error"]["message"].as_str().unwrap().contains(&format!("reaches {repo} in this project")), "{repo}: {body}");
    }
    assert_eq!(hub.admin.get("/api/m/e2e/projects/WEB/settings").await["repo"], "ACME/Web");

    // Connected to WEB is not enough (TEAM-103): no installation reaches acme/api, so it is refused
    // too, naming what is missing, and kept only for people's own runners, with a warning.
    let (status, body) = hub.admin.send(Method::PUT, "/api/m/e2e/projects/WEB/settings", Some(json!({ "repo": "acme/api" }))).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("repo_unreachable")), "{body}");
    assert_eq!(
        body["error"]["message"],
        "acme/api is connected to this project, but no GitHub App installation of the organization reaches it, so a shared runner gets nothing to clone it with; install the organization's GitHub App on the repository, or lift the installation's suspension",
    );
    assert_eq!(hub.admin.get("/api/m/e2e/projects/WEB/settings").await["repo"], "ACME/Web");
    let connected = hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/api", "ownRunnersOnly": true })).await;
    assert_eq!((connected["repo"].as_str(), connected["repoUnreachable"].as_bool()), (Some("acme/api"), Some(true)), "{connected}");
    assert!(hub.github.calls().is_empty(), "GitHub is not asked: {:?}", hub.github.calls());
    hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web" })).await;

    // A suspended installation reaches nothing: the repository saved is still kept, and the page warns.
    let mut suspended = installation(5, "suspend");
    suspended["installation"]["suspended_at"] = json!("2026-12-01T00:00:00Z");
    assert_eq!(hub.event("installation", suspended).await, "installation suspended");
    let stale = hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web", "timeoutMinutes": 50 })).await;
    assert_eq!((stale["timeoutMinutes"].as_i64(), stale["repoUnreachable"].as_bool()), (Some(50), Some(true)), "{stale}");
    // An empty field, which tests the project's own repository, acme/web, is saved and warned about too.
    let own = hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": null })).await;
    assert_eq!((own["repo"].clone(), own["projectRepo"].as_str(), own["repoUnreachable"].as_bool()), (Value::Null, Some("acme/web"), Some(true)), "{own}");

    // Another organization's installation never counts for this one, even when it reaches the
    // repository: the connected one is refused (TEAM-103), and kept only for people's own runners,
    // with the page warning that nothing reaches it.
    let mut other = web().await;
    other.register().await;
    let app = other.app.clone();
    let github = other.github.clone();
    let (mut second, _) = common::other_org(&app, &mut other.admin, "Olga Other", "olga@other.example").await;
    Hub::claim_as(&github, &mut second, 5).await;
    let (status, body) = other.admin.send(Method::PUT, "/api/m/e2e/projects/WEB/settings", Some(json!({ "repo": "acme/web" }))).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("repo_unreachable")), "{body}");
    assert!(body["error"]["message"].as_str().unwrap().starts_with("acme/web is connected to this project, but"), "{body}");
    let saved = other.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web", "ownRunnersOnly": true })).await;
    assert_eq!(saved["repoUnreachable"], true, "{saved}");
}

/// What organization 1's audit log says about GitHub (TEAM-63), oldest first: kind, who, target.
fn github_audit(hub: &Hub) -> Vec<(String, String, String)> {
    hub.app
        .read(|connection| {
            hub_app::db::query_all(
                connection,
                "SELECT kind, coalesce(actor_name, actor_label, ''), target_label FROM org_audit WHERE org_id = 1 AND kind LIKE 'github.%' ORDER BY id",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_disconnecting_and_uninstalling_an_installation_are_in_the_audit_log() {
    let mut hub = web().await;
    hub.register().await;
    let entry = |kind: &str, who: &str| (kind.to_string(), who.to_string(), "acme".to_string());

    hub.claim(5).await;
    assert_eq!(github_audit(&hub), [entry("github.connected", "Bartek Admin")]);
    // Authorized again while it is this organization's: nothing changed.
    hub.claim(5).await;
    assert_eq!(github_audit(&hub).len(), 1);

    hub.admin.delete("/api/m/github/app/installations/5").await;
    hub.claim(5).await;
    // GitHub says the installation was removed there: nobody here did it.
    hub.event("installation", installation(5, "deleted")).await;

    assert_eq!(
        github_audit(&hub),
        [entry("github.connected", "Bartek Admin"), entry("github.disconnected", "Bartek Admin"), entry("github.connected", "Bartek Admin"), entry("github.uninstalled", "GitHub")]
    );
}

/// The record of an installation nobody has connected goes after a time (TEAM-201), while the
/// installation stays on GitHub.
#[tokio::test(flavor = "multi_thread")]
async fn an_installation_whose_record_went_is_connected_again_and_comes_back_when_github_reports_it() {
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];
    hub.claim(5).await;
    hub.admin.delete("/api/m/github/app/installations/5").await;
    let much_later = chrono::Utc::now() + chrono::Duration::days(retention::GITHUB_INSTALLATION_DAYS + 1);

    retention::clean(&hub.app, much_later).unwrap();
    assert!(hub.installations().await.is_empty());

    // The organization connects it once more, with the repositories GitHub lists now.
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    let connected = hub.installations().await[0].clone();
    assert_eq!((connected["state"].as_str(), connected["repos"].as_i64()), (Some("connected"), Some(1)));

    // One gone and reported by GitHub again counts its days anew.
    hub.admin.delete("/api/m/github/app/installations/5").await;
    retention::clean(&hub.app, much_later).unwrap();
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_installation"), 0);
    assert_eq!(hub.event("installation", installation(5, "created")).await, "installation created");
    retention::clean(&hub.app, chrono::Utc::now()).unwrap();
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_installation WHERE claimed_by IS NULL AND org_id IS NULL"), 1);
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_app_disconnects_each_organizations_installation_in_its_audit_log() {
    let mut hub = web().await;
    hub.register().await;
    hub.claim(5).await;
    let app = hub.app.clone();
    let github = hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    hub.github.state().user_installations = vec![7];
    assert_eq!(Hub::install_as(&github, &mut second, 7).await, "/settings/github?installed=acme");

    hub.admin.delete("/api/m/github/app").await;

    let entries = github_audit(&hub);
    assert_eq!(entries.last(), Some(&("github.disconnected".to_string(), "Bartek Admin".to_string(), "acme".to_string())));
    assert_eq!(entries.len(), 2);
    // Organization 2, which the instance's administrator is not in, reads that the instance did it.
    let theirs: Vec<(String, Option<i64>, Option<String>, Option<String>, i64, String)> = app
        .read(|connection| {
            hub_app::db::query_all(
                connection,
                "SELECT kind, actor_id, actor_name, actor_label, target_id, detail FROM org_audit WHERE org_id = 2 AND kind = 'github.disconnected'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            )
        })
        .unwrap();
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    let (kind, actor_id, actor_name, actor_label, target_id, detail) = theirs[0].clone();
    assert_eq!((kind.as_str(), actor_id, actor_name, actor_label.as_deref(), target_id), ("github.disconnected", None, None, Some("instance"), 7));
    assert_eq!(serde_json::from_str::<Value>(&detail).unwrap(), json!({ "appRemoved": true }));
    let ours = app.read(|connection| Ok(connection.query_row("SELECT detail FROM org_audit WHERE org_id = 1 AND kind = 'github.disconnected'", [], |row| row.get::<_, String>(0))?)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&ours).unwrap(), json!({ "appRemoved": true }));
}

fn count(hub: &Hub, sql: &str) -> i64 {
    hub.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

/// What claiming installation 5 stores: whether it is claimed, the claims in the audit log, and
/// the deliveries it sent that an organization reads.
fn claim_of_5(hub: &Hub) -> (i64, i64, i64) {
    (
        count(hub, "SELECT count(*) FROM gh_installation WHERE id = 5 AND claimed_by IS NOT NULL"),
        count(hub, "SELECT count(*) FROM org_audit WHERE kind = 'github.connected'"),
        count(hub, "SELECT count(*) FROM gh_delivery WHERE installation_id = 5 AND org_id IS NOT NULL"),
    )
}

/// The installations organization 1 has been told to finish connecting.
async fn unfinished(hub: &mut Hub) -> Vec<i64> {
    let state = hub.admin.get("/api/m/github/app").await;

    state["unfinished"].as_array().unwrap().iter().map(|row| row["installationId"].as_i64().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_is_claimed_only_with_a_linked_github_account_that_owns_its_organization() {
    let mut hub = web().await;
    hub.register().await;
    let github = hub.github.clone();
    hub.github.state().user_installations = vec![5];
    assert_eq!(hub.event("installation", installation(5, "created")).await, "installation created");
    let refused = |landed: &str, start: &str| assert!(landed.starts_with(&format!("/settings/github?error={start}")), "{landed}");

    // Without a linked GitHub account nothing tells who the owner is on GitHub: refused before
    // the trip there, and the installation stays to be finished.
    let (_, landed) = hub.admin.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await;
    refused(&landed.unwrap(), "Link%20your%20own%20GitHub%20account");
    assert_eq!(claim_of_5(&hub), (0, 0, 0));
    assert_eq!(unfinished(&mut hub).await, [5]);

    // Nor when the link ends between the setup and the way back from GitHub.
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");
    let (_, location) = hub.admin.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await;
    let state = parameter(&location.unwrap(), "state").unwrap();
    hub.admin.delete("/api/m/github/me/link").await;
    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await;
    refused(&location.unwrap(), "Link%20your%20own%20GitHub%20account");
    assert_eq!(claim_of_5(&hub), (0, 0, 0));

    // Linked, but GitHub does not list the installation to the account.
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");
    hub.github.state().user_installations = vec![];
    refused(&hub.install(5).await, "Your%20GitHub%20account%20cannot%20see");
    hub.github.state().user_installations = vec![5];

    // GitHub lists it to whoever reaches one of its repositories: seeing it is not managing it.
    for (membership, why) in [
        (Some(json!({ "state": "active", "role": "member" })), "a member who is not an owner"),
        (Some(json!({ "state": "pending", "role": "admin" })), "an owner whose invitation waits"),
        (None, "no member at all"),
    ] {
        match membership {
            Some(membership) => hub.github.state().memberships.insert("acme".to_string(), membership),
            None => hub.github.state().memberships.remove("acme"),
        };
        refused(&hub.install(5).await, "Only%20an%20owner%20of%20the%20GitHub%20organization%20acme");
        assert_eq!(claim_of_5(&hub), (0, 0, 0), "{why}: nothing stored");
    }

    // An app the organization has not let tell who owns it claims nothing either.
    hub.github.state().memberships.insert("acme".to_string(), json!({ "state": "active", "role": "admin" }));
    hub.github.state().members_hidden = true;
    refused(&hub.install(5).await, "GitHub%20does%20not%20tell%20TeamHub%20who%20owns%20acme%20%28Resource%20not%20accessible%20by%20integration%29");
    assert_eq!(claim_of_5(&hub), (0, 0, 0));
    assert_eq!(unfinished(&mut hub).await, [5], "every refusal leaves it to be finished");

    // An owner of the organization on GitHub claims it, with what it sent before, logged once.
    hub.github.state().members_hidden = false;
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    assert_eq!(claim_of_5(&hub), (1, 1, 1));
    assert_eq!(unfinished(&mut hub).await, Vec::<i64>::new());
    assert_eq!(hub.install(5).await, "/settings/github?installed=acme");
    assert_eq!(claim_of_5(&hub), (1, 1, 1), "authorized again: no second entry");
    assert_eq!(github_audit(&hub), [("github.connected".to_string(), "Bartek Admin".to_string(), "acme".to_string())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_on_a_github_user_account_is_claimed_only_by_that_account() {
    let mut hub = web().await;
    hub.register().await;
    let github = hub.github.clone();
    hub.github.state().user_installations = vec![8, 9];
    // A login is a name its account can give up and another account take; the number stays the
    // account's. The account linked as octocat has been renamed since; another one took the name.
    hub.github.state().installation_accounts.insert(8, json!({ "id": 583231, "login": "octocat-renamed", "type": "User" }));
    hub.github.state().installation_accounts.insert(9, json!({ "id": 4711, "login": "octocat", "type": "User" }));
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");

    let landed = hub.install(9).await;
    assert!(landed.starts_with("/settings/github?error=The%20installation%20is%20on%20the%20GitHub%20account%20octocat%3B"), "{landed}");
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_installation WHERE claimed_by IS NOT NULL"), 0);

    assert_eq!(hub.install(8).await, "/settings/github?installed=octocat-renamed");
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_installation WHERE id = 8 AND claimed_by IS NOT NULL AND org_id = 1"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_on_a_github_user_account_is_claimed_by_the_person_who_linked_it_not_another_owner() {
    let mut hub = web().await;
    hub.register().await;
    let app = hub.app.clone();
    let github = hub.github.clone();
    hub.github.state().user_installations = vec![8];
    hub.github.state().installation_accounts.insert(8, json!({ "id": 583231, "login": "octocat", "type": "User" }));
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 1, "login": "hub-owner" })).await, "/settings/profile?github=linked");
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    assert_eq!(Hub::link_with(&github, &mut second, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");

    // Both owners see it on GitHub; only the one whose own linked account it is on claims it.
    let landed = hub.install(8).await;
    assert!(landed.starts_with("/settings/github?error=The%20installation%20is%20on%20the%20GitHub%20account%20octocat%3B"), "{landed}");
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_installation WHERE claimed_by IS NOT NULL"), 0);

    assert_eq!(Hub::install_as(&github, &mut second, 8).await, "/settings/github?installed=octocat");
    assert_eq!(count(&hub, "SELECT org_id FROM gh_installation WHERE id = 8 AND claimed_by IS NOT NULL"), 2);
}

/// GitHub's setup redirect as `client`, then the way back with the code GitHub gave for `code`;
/// where the person lands.
async fn connect_with_code(client: &mut Client, installation: i64, code: &str) -> String {
    let (_, location) = client.visit(&format!("/hooks/github/app/setup?installation_id={installation}&setup_action=install")).await;
    let state = parameter(&location.unwrap(), "state").unwrap();

    client.visit(&format!("/hooks/github/app/authorized?code={code}&state={state}")).await.1.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_claim_is_checked_with_this_authorization_of_the_linked_github_account() {
    let mut hub = web().await;
    hub.register().await;
    let github = hub.github.clone();
    hub.github.state().user_installations = vec![5];
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");

    // Signed in to GitHub with another account than the linked one, the person authorized that one.
    hub.github.state().account = json!({ "id": 4242, "login": "someone-else" });
    let landed = connect_with_code(&mut hub.admin, 5, "user-code").await;
    assert!(landed.starts_with("/settings/github?error=You%20authorized%20TeamHub%20on%20GitHub%20as%20someone-else"), "{landed}");
    assert_eq!(claim_of_5(&hub), (0, 0, 0));
    hub.github.state().account = json!({ "id": 583231, "login": "octocat" });

    // An organization with SAML single sign-on tells who owns it only to a token made in a session
    // with single sign-on: the one of this authorization, not the one of the link made before.
    hub.github.state().sso_token = Some("ghu_sso".to_string());
    let landed = connect_with_code(&mut hub.admin, 5, "user-code").await;
    assert!(landed.starts_with("/settings/github?error=GitHub%20does%20not%20tell%20TeamHub%20who%20owns%20acme%20%28Resource%20protected%20by%20organization%20SAML"), "{landed}");
    assert_eq!(claim_of_5(&hub), (0, 0, 0));
    assert_eq!(connect_with_code(&mut hub.admin, 5, "sso-code").await, "/settings/github?installed=acme");
    assert_eq!(claim_of_5(&hub), (1, 1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_on_github_does_not_take_an_installation_another_organization_claimed() {
    let mut hub = web().await;
    hub.register().await;
    hub.github.state().user_installations = vec![5];
    hub.claim(5).await;
    let app = hub.app.clone();
    let github = hub.github.clone();
    let (mut second, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    assert_eq!(Hub::link_with(&github, &mut second, json!({ "id": 700, "login": "olga-gh" })).await, "/settings/profile?github=linked");

    // She owns acme on GitHub too, and the installation is listed to her.
    let refused = Hub::install_as(&github, &mut second, 5).await;
    assert!(refused.starts_with("/settings/github?error=Another%20organization"), "{refused}");
    assert_eq!(count(&hub, "SELECT org_id FROM gh_installation WHERE id = 5 AND claimed_by IS NOT NULL"), 1, "organization 1 keeps it");
    assert_eq!(count(&hub, "SELECT count(*) FROM org_audit WHERE kind = 'github.connected' AND org_id = 1"), 1);
    assert_eq!(count(&hub, "SELECT count(*) FROM org_audit WHERE org_id = 2"), 0, "nothing in organization 2's log");
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_unfinished_installation WHERE org_id = 2"), 1, "it is only unfinished there");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_api_token_connects_no_installation_with_the_github_account_its_owner_linked() {
    let mut hub = web().await;
    hub.register().await;
    let github = hub.github.clone();
    hub.github.state().user_installations = vec![5];
    assert_eq!(Hub::link_with(&github, &mut hub.admin, json!({ "id": 583231, "login": "octocat" })).await, "/settings/profile?github=linked");
    let mut token = with_token(&mut hub.admin).await;
    let refused = |landed: Option<String>| {
        let landed = landed.unwrap();
        assert!(landed.starts_with("/settings/github?error=Connect%20an%20installation%20in%20the%20browser"), "{landed}");
    };

    refused(token.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await.1);
    // Nor with a state the browser was handed, which the token leaves unspent.
    let (_, location) = hub.admin.visit("/hooks/github/app/setup?installation_id=5&setup_action=install").await;
    let state = parameter(&location.unwrap(), "state").unwrap();
    refused(token.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await.1);
    assert_eq!(claim_of_5(&hub), (0, 0, 0));

    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await;
    assert_eq!(location.as_deref(), Some("/settings/github?installed=acme"), "the browser, signed in, connects it");
}

/// Files team-hub wrote, for a pull request of their own (TEAM-30: the e2e tests made from an exploration).
fn files_request(branch: &str, as_user: Option<i64>, repo: &str) -> hub_app::FilesPullRequest {
    hub_app::FilesPullRequest {
        repo: repo.to_string(),
        parent: "explored-commit".to_string(),
        base: None,
        branch: branch.to_string(),
        fallback_branch: format!("{branch}-7"),
        message: "Add the e2e tests made from exploration #15 of WEB".to_string(),
        title: "e2e scenarios from exploration #15".to_string(),
        body: "Verified on a runner.".to_string(),
        files: vec![("e2e/tests/exploration-15.e2e.ts".to_string(), "test('a', async () => {});\n".to_string())],
        as_user,
        confined: false,
    }
}

async fn open_files(hub: &Hub, request: hub_app::FilesPullRequest) -> Result<Option<hub_app::OpenedFilesPullRequest>, String> {
    let app = hub.app.clone();
    let project: i64 = app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = 'WEB'", [], |row| row.get(0))?)).unwrap();

    tokio::task::spawn_blocking(move || app.open_files_pull_request(project, &request).map_err(|error| error.message)).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn files_team_hub_wrote_are_committed_on_a_new_branch_and_opened_as_a_pull_request_in_the_requesters_name() {
    let mut hub = web().await;
    hub.register().await;
    hub.claim(5).await;
    hub.event("installation", installation(5, "created")).await;
    let (_, anna_id) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let admin_id: i64 =
        hub.app.read(|connection| Ok(connection.query_row("SELECT id FROM user WHERE email = 'admin@example.com'", [], |row| row.get(0))?)).unwrap();

    // As the requester, who linked an account: a tree on top of the parent's, a commit of it on
    // that parent, a new branch at the commit, and the pull request into the default branch.
    hub.github.forget_calls();
    let opened = open_files(&hub, files_request("team-hub/exploration-15-scenarios", Some(admin_id), "acme/web")).await.unwrap().unwrap();
    assert_eq!((opened.branch.as_str(), opened.as_user), ("team-hub/exploration-15-scenarios", true));
    assert!(opened.url.ends_with(&format!("/acme/web/pull/{}", opened.number)), "{}", opened.url);
    let calls: Vec<_> = hub.github.calls().into_iter().filter(|call| call.path.starts_with("/repos/acme/web/")).collect();
    assert!(calls.iter().all(|call| call.authorization == "Bearer ghu_user"), "{calls:#?}");
    let lines: Vec<String> = calls.iter().map(|call| format!("{} {}", call.method, call.path)).collect();
    assert_eq!(
        lines,
        [
            "GET /repos/acme/web/git/commits/explored-commit",
            "POST /repos/acme/web/git/trees",
            "POST /repos/acme/web/git/commits",
            "POST /repos/acme/web/git/refs",
            "POST /repos/acme/web/pulls"
        ]
    );
    assert_eq!(
        calls[1].body,
        json!({ "base_tree": "tree-of-explored-commit", "tree": [{ "path": "e2e/tests/exploration-15.e2e.ts", "mode": "100644", "type": "blob", "content": "test('a', async () => {});\n" }] })
    );
    assert_eq!((&calls[2].body["parents"], &calls[2].body["tree"]), (&json!(["explored-commit"]), &json!("new-tree")));
    assert_eq!(calls[3].body, json!({ "ref": "refs/heads/team-hub/exploration-15-scenarios", "sha": "new-commit" }));
    assert_eq!((&calls[4].body["head"], &calls[4].body["base"]), (&json!("team-hub/exploration-15-scenarios"), &json!("main")));

    // The branch is taken now: the next one goes on its fallback. Anna linked no account, so the App opens it.
    hub.github.forget_calls();
    let again = open_files(&hub, files_request("team-hub/exploration-15-scenarios", Some(anna_id), "acme/web")).await.unwrap().unwrap();
    assert_eq!((again.branch.as_str(), again.as_user), ("team-hub/exploration-15-scenarios-7", false));
    let refs: Vec<_> = hub.github.calls().into_iter().filter(|call| call.path == "/repos/acme/web/git/refs").collect();
    assert_eq!(refs.iter().map(|call| call.status).collect::<Vec<_>>(), [422, 201]);
    assert!(refs.iter().all(|call| call.authorization.starts_with("Bearer ghs_")), "{refs:#?}");

    // A repository the project does not connect is not this module's to write to.
    assert_eq!(open_files(&hub, files_request("team-hub/x", Some(admin_id), "acme/elsewhere")).await.unwrap(), None);
}

/// For a confined session (TEAM-220) the person's own account counts where an installation reaches the
/// repository, and nowhere else.
#[tokio::test(flavor = "multi_thread")]
async fn a_confined_pull_request_of_files_is_the_persons_only_where_an_installation_reaches() {
    let mut hub = web().await;
    hub.register().await;
    hub.claim(5).await;
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let confined = |branch: &str, repo: &str| hub_app::FilesPullRequest { confined: true, ..files_request(branch, Some(1), repo) };

    hub.github.forget_calls();
    assert!(open_files(&hub, confined("team-hub/reached", "acme/web")).await.unwrap().unwrap().as_user);
    let calls = hub.github.calls();
    assert!(!calls.is_empty() && calls.iter().all(|call| call.authorization == "Bearer ghu_user"), "{calls:#?}");

    // acme/api is connected by its name alone.
    hub.github.forget_calls();
    let refused = open_files(&hub, confined("team-hub/by-name", "acme/api")).await;
    assert_eq!(refused, Err("No GitHub App installation of this organization reaches acme/api".to_string()));
    assert!(hub.github.calls().is_empty(), "{:?}", hub.github.calls());

    // With the password it is hers there too, as before.
    assert!(open_files(&hub, files_request("team-hub/by-name", Some(1), "acme/api")).await.unwrap().unwrap().as_user);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_left_by_an_attempt_github_did_not_take_is_opened_from_when_it_is_tried_again() {
    let mut hub = web().await;
    hub.register().await;
    hub.claim(5).await;
    hub.event("installation", installation(5, "created")).await;
    let (_, anna_id) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let admin_id: i64 =
        hub.app.read(|connection| Ok(connection.query_row("SELECT id FROM user WHERE email = 'admin@example.com'", [], |row| row.get(0))?)).unwrap();
    let primary = "team-hub/exploration-15-scenarios";

    // The branch is made, then the requester's rate limit is used up as the pull request is asked
    // for: GitHub took nothing, and a call removing the branch would be held back too.
    hub.github.state().throttled = vec![("POST /repos/acme/web/pulls".to_string(), Throttle::Exhausted)];
    let held = open_files(&hub, files_request(primary, Some(admin_id), "acme/web")).await.unwrap_err();
    assert!(held.starts_with("GitHub's rate limit is used up until"), "{held}");
    let names = |hub: &Hub| -> Vec<String> {
        hub.github.state().repository.branches.iter().filter_map(|branch| branch["name"].as_str().map(String::from)).filter(|name| name.starts_with(primary)).collect()
    };
    assert_eq!(names(&hub), [primary]);

    // Tried again (by Anna, as the App: the requester's own calls wait for their rate limit): the
    // branch the first attempt left holds the same files and no pull request, so it is opened
    // from, with no second branch.
    hub.github.state().throttled.clear();
    hub.github.forget_calls();
    let opened = open_files(&hub, files_request(primary, Some(anna_id), "acme/web")).await.unwrap().unwrap();
    assert_eq!(opened.branch, primary);
    assert_eq!(names(&hub), [primary]);
    let from_it = hub.github.state().repository.pulls.iter().filter(|pull| pull["head"]["ref"] == primary).count();
    assert_eq!(from_it, 1);
    let looked_up: Vec<_> = hub.github.calls().into_iter().filter(|call| call.path == "/repos/acme/web/pulls" && call.method == "GET").collect();
    assert_eq!(looked_up.iter().map(|call| call.query.as_str()).collect::<Vec<_>>(), [format!("head=acme:{primary}&state=all&per_page=1")]);

    // Once a pull request is opened from it, it is not taken again: the next goes on its fallback.
    let again = open_files(&hub, files_request(primary, Some(anna_id), "acme/web")).await.unwrap().unwrap();
    assert_eq!(again.branch, format!("{primary}-7"));
}
