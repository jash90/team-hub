//! An organization connects to Atlassian Cloud through the instance's OAuth app (TEAM-56): its
//! owner gives consent, the tokens are kept sealed, renewed one at a time and kept rotated, and a
//! refresh token Atlassian refuses leaves the connection broken with a reason.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::atlassian::{FakeAtlassian, CLIENT_ID, CLIENT_SECRET, CODE};
use common::{act_in, join_org, other_org, Client};
use hub_app::secrets::get_org_secret;
use hub_app::services::atlassian::{self, CloudAccess, ACCESS_TOKEN, REFRESH_TOKEN};
use hub_app::{ApiResult, App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tokio::sync::Notify;

struct Hub {
    app: App,
    /// Organization 1's owner and the instance's administrator, signed in.
    admin: Client,
    atlassian: FakeAtlassian,
}

fn directory() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let directory = std::env::temp_dir().join(format!(
        "team-hub-atlassian-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

impl Hub {
    /// An instance whose Atlassian app is not set up yet.
    async fn bare() -> Self {
        let atlassian = FakeAtlassian::start().await;
        let config = Config {
            base_url: "https://hub.example/".to_string(),
            atlassian_auth_url: atlassian.url.clone(),
            atlassian_api_url: atlassian.url.clone(),
            ..Config::for_tests(directory())
        };
        let app = App::new(config, modules()).unwrap();
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(false).await;

        Self { app, admin, atlassian }
    }

    /// An instance with its Atlassian app set up.
    async fn start() -> Self {
        let mut hub = Self::bare().await;
        hub.admin.put("/api/admin/atlassian", json!({ "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET })).await;

        hub
    }

    async fn access(&self, org_id: i64) -> ApiResult<CloudAccess> {
        self.app.run(move |app| atlassian::access(app, org_id)).await
    }

    fn secret(&self, org_id: i64, name: &'static str) -> Option<String> {
        self.app.read(|connection| get_org_secret(connection, &self.app.config.secret_key, org_id, name)).unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
    }

    /// Holds Atlassian's answers to renewals until the gate it answers is opened (`notify_one`).
    fn hold_renewals(&self) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        self.atlassian.state().refresh_gate = Some(gate.clone());

        gate
    }

    /// Organization 1's access, asked for in the background.
    fn renewing(&self) -> tokio::task::JoinHandle<ApiResult<CloudAccess>> {
        let app = self.app.clone();

        tokio::spawn(async move { app.run(|app| atlassian::access(app, 1)).await })
    }

    /// Lets the stored access token have one minute left.
    fn nearly_expired(&self, org_id: i64) {
        let soon = (chrono::Utc::now() + chrono::Duration::minutes(1)).to_rfc3339();
        self.app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET expires_at = ?1 WHERE org_id = ?2", (soon, org_id))?)).unwrap();
    }
}

fn parameter(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;

    query.split('&').filter_map(|pair| pair.split_once('=')).find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
}

/// Starts connecting as `client` and answers the state handed to Atlassian.
async fn started(client: &mut Client) -> String {
    let url = client.post("/api/atlassian/connect", json!({})).await["url"].as_str().unwrap().to_string();

    parameter(&url, "state").unwrap()
}

/// Where the browser lands when Atlassian sends it back with the code and `state`.
async fn back_with(client: &mut Client, state: &str) -> String {
    client.visit(&format!("/api/atlassian/callback?code={CODE}&state={state}")).await.1.unwrap()
}

/// Connects `client`'s organization all the way.
async fn connect(client: &mut Client) -> String {
    let state = started(client).await;

    back_with(client, &state).await
}

fn without_tokens(value: &Value) {
    let text = value.to_string();

    assert!(!text.contains("at-") && !text.contains("rt-"), "no token is ever answered: {text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_administrator_sets_up_the_app_and_only_the_secret_s_hint_comes_back() {
    let mut hub = Hub::bare().await;
    let app = hub.admin.get("/api/admin/atlassian").await;
    assert_eq!(app["ready"], false);
    assert_eq!(app["callbackUrl"], "https://hub.example/api/atlassian/callback");
    assert!(app["scopes"].as_array().unwrap().contains(&json!("offline_access")));

    // Owners cannot connect before the app exists.
    assert_eq!(hub.admin.get("/api/atlassian").await["appReady"], false);
    assert_eq!(hub.admin.refused(Method::POST, "/api/atlassian/connect", Some(json!({}))).await, StatusCode::CONFLICT);

    let app = hub.admin.put("/api/admin/atlassian", json!({ "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET })).await;
    assert_eq!((app["ready"].clone(), app["clientId"].clone(), app["secretHint"].clone()), (json!(true), json!(CLIENT_ID), json!("…cret")));
    assert!(!app.to_string().contains(CLIENT_SECRET));
    assert_eq!(hub.count("SELECT count(*) FROM secret WHERE name = 'atlassian.client_secret' AND sealed LIKE '%client-secret%'"), 0, "sealed");
    assert_eq!(hub.admin.get("/api/atlassian").await["appReady"], true);

    // The app is the instance's: an owner of an organization who does not run the instance, and a
    // member, neither see nor change it.
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Owner", "olga@example.com").await;
    let (mut mia, _) = hub.admin.member("Mia Member", "mia@example.com").await;

    for client in [&mut olga, &mut mia] {
        assert_eq!(client.refused(Method::GET, "/api/admin/atlassian", None).await, StatusCode::FORBIDDEN);
        assert_eq!(client.refused(Method::PUT, "/api/admin/atlassian", Some(json!({ "clientSecret": "mine" }))).await, StatusCode::FORBIDDEN);
    }

    // An empty secret forgets it.
    assert_eq!(hub.admin.put("/api/admin/atlassian", json!({ "clientSecret": "" })).await["ready"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_connects_the_organization_to_its_one_site_and_the_tokens_stay_sealed() {
    let mut hub = Hub::start().await;
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "none");

    let url = hub.admin.post("/api/atlassian/connect", json!({})).await["url"].as_str().unwrap().to_string();
    assert!(url.starts_with(&format!("{}/authorize?audience=api.atlassian.com&client_id={CLIENT_ID}&scope=offline_access%20", hub.atlassian.url)), "{url}");
    assert_eq!(parameter(&url, "redirect_uri").as_deref(), Some("https%3A%2F%2Fhub.example%2Fapi%2Fatlassian%2Fcallback"));
    assert_eq!(parameter(&url, "response_type").as_deref(), Some("code"));
    assert_eq!(parameter(&url, "prompt").as_deref(), Some("consent"));
    let state = parameter(&url, "state").unwrap();
    assert_eq!(hub.count(&format!("SELECT count(*) FROM atlassian_oauth_state WHERE state_hash = '{state}'")), 0, "only its digest is kept");

    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?atlassian=connected");
    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!(connection["state"], "connected");
    assert_eq!(connection["site"], json!({ "cloudId": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net" }));
    assert_eq!(connection["connectedBy"], "Bartek Admin");
    assert_eq!(connection["sites"], json!([]));
    without_tokens(&connection);

    let access = hub.access(1).await.unwrap();
    assert_eq!((access.token.as_str(), access.cloud_id.as_str(), access.site_url.as_str()), ("at-1", "cloud-acme", "https://acme.atlassian.net"));
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-1"));
    assert_eq!(hub.count("SELECT count(*) FROM org_secret WHERE name LIKE 'atlassian.%' AND (sealed LIKE '%at-1%' OR sealed LIKE '%rt-1%')"), 0, "sealed");
    assert_eq!(hub.atlassian.state().refresh_requests, 0, "a fresh token is handed out as it is");
    assert!(atlassian_connected(&hub.app, 1));

    // Disconnecting forgets the connection and its tokens.
    assert_eq!(hub.admin.delete("/api/atlassian").await["state"], "none");
    assert_eq!(hub.secret(1, ACCESS_TOKEN), None);
    assert_eq!(hub.secret(1, REFRESH_TOKEN), None);
    assert!(hub.access(1).await.is_err());
    assert!(!atlassian_connected(&hub.app, 1));
}

/// A module that notes, when an owner disconnects, whether the connection still worked as it was
/// asked (`atlassian_disconnecting`), and still when what it answered was let go of.
struct Probe(Arc<std::sync::Mutex<Vec<(&'static str, bool)>>>);

struct Held(App, Arc<std::sync::Mutex<Vec<(&'static str, bool)>>>);

impl Drop for Held {
    fn drop(&mut self) {
        let connected = self.0.read(|connection| atlassian::is_connected(connection, 1)).unwrap();
        self.1.lock().unwrap().push(("let go", connected));
    }
}

impl hub_app::Module for Probe {
    fn meta(&self) -> hub_app::ModuleMeta {
        hub_app::ModuleMeta { id: "probe", name: "Probe", description: "Notes disconnects.", version: "0", depends_on: &[], default_enabled: false }
    }

    fn atlassian_disconnecting(&self, app: &App, org_id: i64) -> Option<Box<dyn std::any::Any>> {
        let connected = app.read(|connection| atlassian::is_connected(connection, org_id)).unwrap();
        self.0.lock().unwrap().push(("asked", connected));

        Some(Box::new(Held(app.clone(), self.0.clone())))
    }
}

/// What a module registered through the connection (Jira's webhooks, TEAM-57) is removed while
/// the tokens still work: every module, switched off or not, is asked before the connection goes,
/// and what it answers is held until it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn the_modules_are_asked_before_the_connection_goes_and_hold_until_it_has() {
    let atlassian = FakeAtlassian::start().await;
    let config = Config {
        base_url: "https://hub.example/".to_string(),
        atlassian_auth_url: atlassian.url.clone(),
        atlassian_api_url: atlassian.url.clone(),
        ..Config::for_tests(directory())
    };
    let noted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut all = modules();
    all.push(Arc::new(Probe(noted.clone())));
    let app = App::new(config, all).unwrap();
    let mut admin = Client::new(build_router(app.clone()));

    admin.setup(false).await;
    admin.put("/api/admin/atlassian", json!({ "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET })).await;
    connect(&mut admin).await;
    assert!(atlassian_connected(&app, 1));

    assert_eq!(admin.delete("/api/atlassian").await["state"], "none");
    assert_eq!(*noted.lock().unwrap(), vec![("asked", true), ("let go", false)]);
}

/// The audit log of organization 1 (TEAM-63), oldest first: kind, who (a name or a system's
/// label) and the target, for what Atlassian did.
fn audit(app: &App) -> Vec<(String, String, String)> {
    app.read(|connection| {
        hub_app::db::query_all(
            connection,
            "SELECT kind, coalesce(actor_name, actor_label, ''), target_label FROM org_audit WHERE org_id = 1 AND kind LIKE 'atlassian.%' ORDER BY id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_choosing_a_site_breaking_and_disconnecting_are_in_the_audit_log_and_no_token_is() {
    let mut hub = Hub::start().await;
    hub.atlassian.state().sites = json!([
        { "id": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net", "scopes": ["read:jira-work"] },
        { "id": "cloud-beta", "name": "Beta", "url": "https://beta.atlassian.net", "scopes": ["read:jira-work"] }
    ]);
    let entry = |kind: &str, who: &str, target: &str| (kind.to_string(), who.to_string(), target.to_string());

    connect(&mut hub.admin).await;
    hub.admin.put("/api/atlassian/site", json!({ "cloudId": "cloud-beta" })).await;
    assert_eq!(audit(&hub.app), [entry("atlassian.connected", "Bartek Admin", ""), entry("atlassian.site_chosen", "Bartek Admin", "Beta")]);

    // Atlassian stops renewing the access: nobody did it, Atlassian did.
    hub.atlassian.state().valid_refresh = None;
    hub.nearly_expired(1);
    assert!(hub.access(1).await.is_err());
    assert_eq!(audit(&hub.app).last(), Some(&entry("atlassian.broken", "Atlassian", "")));

    // A renewal that only rotates the tokens is nobody's change: it writes nothing.
    hub.atlassian.state().sites = json!([{ "id": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net", "scopes": ["read:jira-work"] }]);
    connect(&mut hub.admin).await;
    hub.nearly_expired(1);
    hub.access(1).await.unwrap();
    hub.admin.delete("/api/atlassian").await;
    // Disconnecting what is not connected changes nothing.
    hub.admin.delete("/api/atlassian").await;

    let kinds: Vec<String> = audit(&hub.app).into_iter().map(|(kind, _, _)| kind).collect();
    assert_eq!(kinds, ["atlassian.connected", "atlassian.site_chosen", "atlassian.broken", "atlassian.connected", "atlassian.disconnected"]);
    assert_eq!(audit(&hub.app)[3].2, "Acme");
    let everything = hub.count("SELECT count(*) FROM org_audit WHERE (coalesce(actor_name, '') || coalesce(actor_label, '') || kind || target_label || detail) GLOB '*[ar]t-[0-9]*'");
    assert_eq!(everything, 0, "no token is ever written to the log");
}

fn atlassian_connected(app: &App, org_id: i64) -> bool {
    app.read(|connection| atlassian::is_connected(connection, org_id)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_access_that_reaches_several_sites_waits_for_the_owner_to_pick_one() {
    let mut hub = Hub::start().await;
    // Atlassian lists a site once for each product the app reaches there.
    hub.atlassian.state().sites = json!([
        { "id": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net", "scopes": ["read:jira-work"] },
        { "id": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net", "scopes": ["read:confluence-content.all"] },
        { "id": "cloud-beta", "name": "Beta", "url": "https://beta.atlassian.net/", "scopes": ["read:jira-work"] },
        { "id": "cloud-evil", "name": "Evil", "url": "javascript:alert(1)", "scopes": ["read:jira-work"] }
    ]);

    assert_eq!(connect(&mut hub.admin).await, "/settings/atlassian?atlassian=choose");
    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!(connection["state"], "choosing");
    assert_eq!(
        connection["sites"],
        json!([
            { "cloudId": "cloud-acme", "name": "Acme", "url": "https://acme.atlassian.net" },
            { "cloudId": "cloud-beta", "name": "Beta", "url": "https://beta.atlassian.net" }
        ])
    );
    assert_eq!(connection["site"], Value::Null);
    let waiting = hub.access(1).await.err().unwrap();
    assert_eq!(waiting.message, "An owner still has to choose the Atlassian site of this organization");

    // Only an owner of the organization picks the site or ends the connection, and an owner of
    // another organization picks none of this one's.
    let (mut mia, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    assert_eq!(mia.refused(Method::PUT, "/api/atlassian/site", Some(json!({ "cloudId": "cloud-beta" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(mia.refused(Method::DELETE, "/api/atlassian", None).await, StatusCode::FORBIDDEN);
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Owner", "olga@example.com").await;
    assert_eq!(olga.refused(Method::PUT, "/api/atlassian/site", Some(json!({ "cloudId": "cloud-beta" }))).await, StatusCode::CONFLICT);
    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!((connection["state"].clone(), connection["site"].clone()), (json!("choosing"), Value::Null));

    assert_eq!(hub.admin.refused(Method::PUT, "/api/atlassian/site", Some(json!({ "cloudId": "cloud-evil" }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(hub.admin.refused(Method::PUT, "/api/atlassian/site", Some(json!({ "cloudId": "cloud-other" }))).await, StatusCode::BAD_REQUEST);
    let chosen = hub.admin.put("/api/atlassian/site", json!({ "cloudId": "cloud-beta" })).await;
    assert_eq!((chosen["state"].clone(), chosen["site"]["url"].clone()), (json!("connected"), json!("https://beta.atlassian.net")));
    assert_eq!(hub.access(1).await.unwrap().cloud_id, "cloud-beta");

    // Chosen once: another site takes connecting again.
    assert_eq!(hub.admin.refused(Method::PUT, "/api/atlassian/site", Some(json!({ "cloudId": "cloud-acme" }))).await, StatusCode::CONFLICT);

    // An account that reaches no site connects nothing.
    hub.atlassian.state().sites = json!([]);
    let refused = connect(&mut hub.admin).await;
    assert_eq!(refused, "/settings/atlassian?error=no-site");
    assert_eq!(hub.access(1).await.unwrap().cloud_id, "cloud-beta", "the connection made before stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_return_counts_once_for_the_owner_and_the_session_that_started_it() {
    let mut hub = Hub::start().await;

    // A state nobody handed out.
    assert_eq!(back_with(&mut hub.admin, "made-up").await, "/settings/atlassian?error=state");

    // The same owner in another browser, and nobody signed in: refused, and not used up.
    let state = started(&mut hub.admin).await;
    let mut other_browser = Client::new(hub.admin.router.clone());
    other_browser.post("/api/login", json!({ "email": "admin@example.com", "password": "correct horse" })).await;
    assert_eq!(back_with(&mut other_browser, &state).await, "/settings/atlassian?error=state");
    let (_, signed_out) = Client::new(hub.admin.router.clone()).visit(&format!("/api/atlassian/callback?code={CODE}&state={state}")).await;
    assert_eq!(signed_out.as_deref(), Some("/settings/atlassian?error=signed-out"));
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "none");
    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?atlassian=connected");

    // Used once.
    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?error=state");
    hub.admin.delete("/api/atlassian").await;

    // Too old.
    let state = started(&mut hub.admin).await;
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_oauth_state SET created_at = '2026-01-01T00:00:00.000Z'", [])?)).unwrap();
    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?error=state");
    assert_eq!(hub.count("SELECT count(*) FROM atlassian_oauth_state"), 0, "and used up");

    // Declined on Atlassian.
    let state = started(&mut hub.admin).await;
    let (_, declined) = hub.admin.visit(&format!("/api/atlassian/callback?error=access_denied&state={state}")).await;
    assert_eq!(declined.as_deref(), Some("/settings/atlassian?error=declined"));
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "none");
    assert_eq!(hub.atlassian.state().issued, 1, "no code was traded after the first connection");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_after_the_session_moved_to_another_organization_connects_neither() {
    let mut hub = Hub::start().await;
    // Organization 2, which the administrator owns as well.
    other_org(&hub.app, &mut hub.admin, "Olga Owner", "olga@example.com").await;
    join_org(&hub.app, 2, 1);
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = 1", [])?)).unwrap();

    let state = started(&mut hub.admin).await;
    // Switched to organization 2 in another tab of the same browser.
    act_in(&hub.app, 1, 2);
    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?error=organization");
    assert_eq!(hub.count("SELECT count(*) FROM atlassian_connection"), 0);
    assert!(hub.access(1).await.is_err());
    assert!(hub.access(2).await.is_err());

    // The trip is used up: switched back, the same return does not count either.
    act_in(&hub.app, 1, 1);
    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?error=state");
    assert_eq!(hub.count("SELECT count(*) FROM atlassian_connection"), 0);
    assert_eq!(hub.atlassian.state().issued, 0, "no code was traded");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_who_is_no_longer_one_when_atlassian_sends_them_back_connects_nothing() {
    let mut hub = Hub::start().await;
    let state = started(&mut hub.admin).await;
    // Made a member while giving consent on Atlassian.
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'member' WHERE org_id = 1 AND user_id = 1", [])?)).unwrap();

    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?error=failed");
    assert_eq!(hub.count("SELECT count(*) FROM atlassian_connection"), 0);
    assert_eq!(hub.atlassian.state().issued, 0, "no code was traded");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_to_an_organization_that_is_now_to_be_deleted_connects_nothing() {
    let mut hub = Hub::start().await;
    let state = started(&mut hub.admin).await;
    // The organization was asked to be deleted while the owner gave consent on Atlassian.
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE organization SET delete_after = '2099-01-01T00:00:00.000Z' WHERE id = 1", [])?)).unwrap();

    assert_eq!(back_with(&mut hub.admin, &state).await, "/settings/atlassian?error=failed");
    assert_eq!(hub.count("SELECT count(*) FROM atlassian_connection"), 0);
    assert_eq!(hub.count("SELECT count(*) FROM org_secret WHERE org_id = 1 AND name LIKE 'atlassian.%'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_in_the_browser_connects_and_another_organization_neither_sees_nor_uses_it() {
    let mut hub = Hub::start().await;
    let (mut mia, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    assert_eq!(mia.refused(Method::POST, "/api/atlassian/connect", Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(mia.refused(Method::GET, "/api/atlassian", None).await, StatusCode::FORBIDDEN);

    // An owner's API token does not connect: the return comes to a browser session.
    let token = hub.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client::new(hub.admin.router.clone());
    script.bearer = Some(token);
    assert_eq!(script.refused(Method::POST, "/api/atlassian/connect", Some(json!({}))).await, StatusCode::FORBIDDEN);

    assert_eq!(connect(&mut hub.admin).await, "/settings/atlassian?atlassian=connected");

    // Organization 2's owner sees no connection, uses none, and ends none.
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Owner", "olga@example.com").await;
    let theirs = olga.get("/api/atlassian").await;
    assert_eq!((theirs["state"].clone(), theirs["site"].clone(), theirs["connectedBy"].clone()), (json!("none"), Value::Null, Value::Null));
    assert_eq!(hub.access(2).await.err().unwrap().message, "This organization is not connected to Atlassian");
    olga.delete("/api/atlassian").await;
    assert_eq!(olga.refused(Method::PUT, "/api/atlassian/site", Some(json!({ "cloudId": "cloud-acme" }))).await, StatusCode::CONFLICT);
    assert_eq!(hub.access(1).await.unwrap().token, "at-1");
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "connected");

    // A member ends no connection.
    assert_eq!(mia.refused(Method::DELETE, "/api/atlassian", None).await, StatusCode::FORBIDDEN);
    assert_eq!(hub.access(1).await.unwrap().token, "at-1");

    // Organization 1's state in organization 2's browser.
    let state = started(&mut hub.admin).await;
    assert_eq!(back_with(&mut olga, &state).await, "/settings/atlassian?error=state");
    assert_eq!(olga.get("/api/atlassian").await["state"], "none");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_near_its_end_is_renewed_first_and_the_refresh_token_rotated() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;

    hub.nearly_expired(1);
    let renewed = hub.access(1).await.unwrap();
    assert_eq!(renewed.token, "at-2");
    assert_eq!(hub.secret(1, ACCESS_TOKEN).as_deref(), Some("at-2"));
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-2"), "the rotated refresh token is kept");
    assert_eq!(hub.access(1).await.unwrap().token, "at-2", "and handed out as it is while it is fresh");
    assert_eq!(hub.atlassian.state().refresh_requests, 1);

    // A renewal that brings no new refresh token leaves the old one standing.
    hub.atlassian.state().rotate = false;
    hub.nearly_expired(1);
    assert_eq!(hub.access(1).await.unwrap().token, "at-3");
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-2"));
    hub.nearly_expired(1);
    assert_eq!(hub.access(1).await.unwrap().token, "at-4");
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "connected");
}

#[tokio::test(flavor = "multi_thread")]
async fn renewals_at_the_same_time_ask_atlassian_once() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;
    // Atlassian takes its time, and a refresh token works once: a second renewal asked with the
    // same one would be refused, and the connection broken.
    hub.atlassian.state().refresh_delay = Duration::from_millis(400);
    hub.nearly_expired(1);

    let mut waiting = Vec::new();

    for _ in 0..4 {
        let app = hub.app.clone();
        waiting.push(tokio::spawn(async move { app.run(|app| atlassian::access(app, 1)).await }));
    }

    let mut tokens = Vec::new();

    for handle in waiting {
        tokens.push(handle.await.unwrap().map(|access| access.token).map_err(|error| error.message));
    }

    assert_eq!(tokens, vec![Ok("at-2".to_string()); 4]);
    assert_eq!(hub.atlassian.state().refresh_requests, 1);
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-2"));
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "connected");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_token_atlassian_refuses_leaves_the_connection_broken_with_its_reason() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;

    // The person revoked the app's access on Atlassian.
    hub.atlassian.state().valid_refresh = None;
    hub.nearly_expired(1);
    let error = hub.access(1).await.err().unwrap();
    assert_eq!(error.message, "The connection to Atlassian has stopped working; an owner of the organization connects it again");

    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!(connection["state"], "broken");
    assert_eq!(connection["problem"], "refused");
    assert_eq!(connection["problemDetail"], "Unknown or invalid refresh token.");
    assert!(connection["problemAt"].is_string());
    assert_eq!(connection["site"]["cloudId"], "cloud-acme", "the site and who connected stay, to show what to connect again");
    assert_eq!(connection["connectedBy"], "Bartek Admin");
    assert_eq!(hub.secret(1, ACCESS_TOKEN), None, "the tokens go");
    assert_eq!(hub.secret(1, REFRESH_TOKEN), None);
    assert_eq!(hub.access(1).await.err().unwrap().message, error.message, "and nothing is asked of Atlassian any more");
    assert_eq!(hub.atlassian.state().refresh_requests, 1);

    // Connecting again mends it.
    assert_eq!(connect(&mut hub.admin).await, "/settings/atlassian?atlassian=connected");
    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!((connection["state"].clone(), connection["problem"].clone()), (json!("connected"), Value::Null));
    assert_eq!(hub.access(1).await.unwrap().token, "at-2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_token_atlassian_calls_invalid_as_an_unauthorized_client_breaks_the_connection_too() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;
    hub.atlassian.state().refusal = (StatusCode::BAD_REQUEST, "unauthorized_client", "refresh_token is invalid");
    hub.atlassian.state().valid_refresh = None;
    hub.nearly_expired(1);

    assert_eq!(hub.access(1).await.err().unwrap().message, "The connection to Atlassian has stopped working; an owner of the organization connects it again");
    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!((connection["state"].clone(), connection["problemDetail"].clone()), (json!("broken"), json!("refresh_token is invalid")));
    assert_eq!(hub.secret(1, REFRESH_TOKEN), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_access_without_a_refresh_token_works_until_it_runs_out() {
    let mut hub = Hub::start().await;
    // Granted without offline access.
    hub.atlassian.state().offline = false;
    connect(&mut hub.admin).await;

    hub.nearly_expired(1);
    assert_eq!(hub.access(1).await.unwrap().token, "at-1", "still good for a minute");

    hub.app
        .db
        .write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET expires_at = '2026-01-01T00:00:00Z' WHERE org_id = 1", [])?))
        .unwrap();
    assert!(hub.access(1).await.is_err());
    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!((connection["state"].clone(), connection["problem"].clone()), (json!("broken"), json!("expired")));
    assert_eq!(hub.atlassian.state().refresh_requests, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn atlassian_down_or_refusing_the_app_leaves_the_connection_as_it_is() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;
    hub.nearly_expired(1);

    hub.atlassian.state().down = true;
    assert_eq!(hub.access(1).await.err().unwrap().status, StatusCode::BAD_GATEWAY);
    hub.atlassian.state().down = false;
    hub.atlassian.state().reject_client = true;
    assert_eq!(hub.access(1).await.err().unwrap().status, StatusCode::BAD_GATEWAY);
    hub.atlassian.state().reject_client = false;
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "connected");
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-1"));

    assert_eq!(hub.access(1).await.unwrap().token, "at-2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_during_a_renewal_is_not_undone_by_it() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;
    let gate = hub.hold_renewals();
    hub.nearly_expired(1);

    let renewing = hub.renewing();
    hub.atlassian.renewals_asked(1).await;
    hub.admin.delete("/api/atlassian").await;
    gate.notify_one();

    assert_eq!(renewing.await.unwrap().err().unwrap().message, "This organization is not connected to Atlassian");
    assert_eq!(hub.admin.get("/api/atlassian").await["state"], "none");
    assert_eq!(hub.count("SELECT count(*) FROM org_secret WHERE name LIKE 'atlassian.%'"), 0);
    assert_eq!(hub.atlassian.state().refresh_requests, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_during_a_renewal_keeps_its_own_tokens() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;
    let gate = hub.hold_renewals();
    hub.nearly_expired(1);

    // Atlassian has handed out at-2 and rt-2 for rt-1, but the answer is still on its way when
    // the owner connects again (at-3 and rt-3).
    let renewing = hub.renewing();
    hub.atlassian.renewals_asked(1).await;
    assert_eq!(connect(&mut hub.admin).await, "/settings/atlassian?atlassian=connected");
    gate.notify_one();

    assert_eq!(renewing.await.unwrap().unwrap().token, "at-3");
    assert_eq!(hub.secret(1, ACCESS_TOKEN).as_deref(), Some("at-3"));
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-3"));
    assert_eq!(hub.access(1).await.unwrap().token, "at-3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_during_a_refused_renewal_is_not_broken_by_it() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;
    hub.atlassian.state().valid_refresh = None;
    let gate = hub.hold_renewals();
    hub.nearly_expired(1);

    // Atlassian refuses rt-1, but the answer is still on its way when the owner connects again.
    let renewing = hub.renewing();
    hub.atlassian.renewals_asked(1).await;
    assert_eq!(connect(&mut hub.admin).await, "/settings/atlassian?atlassian=connected");
    gate.notify_one();
    let _ = renewing.await.unwrap();

    let connection = hub.admin.get("/api/atlassian").await;
    assert_eq!((connection["state"].clone(), connection["problem"].clone()), (json!("connected"), Value::Null));
    assert_eq!(hub.secret(1, ACCESS_TOKEN).as_deref(), Some("at-2"));
    assert_eq!(hub.secret(1, REFRESH_TOKEN).as_deref(), Some("rt-2"));
    assert_eq!(hub.access(1).await.unwrap().token, "at-2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_atlassian_rejected_is_renewed_at_once_unless_renewed_since() {
    let mut hub = Hub::start().await;
    connect(&mut hub.admin).await;

    let renewed = hub.app.run(|app| atlassian::access_after_rejection(app, 1, "at-1")).await.unwrap();
    assert_eq!(renewed.token, "at-2");
    // Another request that was turned away with the old token gets the new one.
    let again = hub.app.run(|app| atlassian::access_after_rejection(app, 1, "at-1")).await.unwrap();
    assert_eq!(again.token, "at-2");
    assert_eq!(hub.atlassian.state().refresh_requests, 1);
}

#[test]
fn a_connection_goes_with_its_organization() {
    let directory = directory();
    let app = App::new(Config::for_tests(directory), modules()).unwrap();

    app.db
        .write(|tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?;
            tx.execute("INSERT INTO atlassian_connection (org_id, state, connected_at) VALUES (2, 'connected', '2026-01-01')", [])?;
            tx.execute("DELETE FROM organization WHERE id = 2", [])?;
            Ok(())
        })
        .unwrap();
    let left: i64 = app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM atlassian_connection", [], |row| row.get(0))?)).unwrap();
    assert_eq!(left, 0);
}
