//! Signing up (TEAM-64): an account somebody registers for themselves belongs to no organization
//! until it founds one, as its owner, or asks to join one and an owner says yes. Until then its
//! session reaches nothing of any organization. While the instance sends mail, the address is
//! confirmed through a mailed link before the account founds or joins anything, and registering
//! tells nobody whether an address has an account.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::resend::Resend;
use common::Client;
use http_body_util::BodyExt;
use hub_app::config::DEFAULT_ORG_QUOTA_BYTES;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

fn directory() -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-signup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

/// An instance behind a proxy that names the caller's address in `X-Real-IP`, set up by its
/// administrator (signed in as `admin`, owner of organization 1), with registration as given and
/// e-mail set up when `mail`.
struct Scene {
    app: App,
    router: axum::Router,
    admin: Client,
    resend: Arc<Resend>,
}

async fn scene(registration: bool, mail: bool, demo: bool) -> Scene {
    let (resend, url) = Resend::start();
    let config = Config {
        resend_url: url,
        base_url: "https://hub.example/".to_string(),
        client_ip_header: Some("x-real-ip".to_string()),
        registration,
        ..Config::for_tests(directory())
    };
    let app = App::new(config, modules()).unwrap();
    let router = build_router(app.clone());
    let mut admin = Client::new(router.clone());
    admin.setup(demo).await;

    if mail {
        let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
        assert_eq!(saved["ready"], true, "{saved}");
    }

    Scene { app, router, admin, resend }
}

/// A browser at `address`.
fn browser(router: &axum::Router, address: &str) -> Client {
    let mut client = Client::new(router.clone());
    client.headers.push(("x-real-ip".to_string(), address.to_string()));

    client
}

async fn register(client: &mut Client, email: &str) -> (StatusCode, Value) {
    register_with(client, email, "long enough", "en").await
}

async fn register_with(client: &mut Client, email: &str, password: &str, language: &str) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/register", Some(json!({ "name": "Nina Newcomer", "email": email, "password": password, "language": language }))).await
}

async fn login(client: &mut Client, email: &str, password: &str) -> StatusCode {
    client.send(Method::POST, "/api/login", Some(json!({ "email": email, "password": password }))).await.0
}

/// A newcomer who registered from `address` on an instance without mail, signed in.
async fn newcomer(router: &axum::Router, address: &str, email: &str) -> Client {
    let mut client = browser(router, address);
    let (status, body) = register(&mut client, email).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(client.cookie.is_some(), "without mail the account is signed in at once");

    client
}

/// A newcomer who registered from `address` on an instance with mail, signed in, with their
/// address confirmed through the link mailed to it.
async fn confirmed(scene: &Scene, address: &str, email: &str) -> Client {
    let mut client = browser(&scene.router, address);
    let (status, body) = register(&mut client, email).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = confirmation_token(&scene.resend);
    assert_eq!(login(&mut client, email, "long enough").await, StatusCode::OK);
    let (status, body) = client.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    client
}

/// Whether the newcomer of `client`, whose id is `id`, still waits in the lobby, in no
/// organization, with the one session in none they had: what somebody else founding or being let
/// in leaves alone.
async fn still_in_the_lobby(app: &App, client: &mut Client, id: i64) {
    let boot = client.get("/api/bootstrap").await;
    assert!(boot["lobby"].is_object() && boot["org"].is_null(), "{boot}");
    assert_eq!(count(app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id IS NULL", [id]), 1);
}

async fn found(client: &mut Client, name: &str) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/orgs", Some(json!({ "name": name }))).await
}

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).expect("a count")
}

fn user_id(app: &App, email: &str) -> i64 {
    count(app, "SELECT id FROM user WHERE email = ?1", [email])
}

/// The token of the last link that confirms an address, out of the mail that carried it.
fn confirmation_token(resend: &Resend) -> String {
    link_token(resend, "/confirm#")
}

/// The token of the link after `path` in the last mail.
fn link_token(resend: &Resend, path: &str) -> String {
    let text = resend.last()["text"].as_str().expect("a text").to_string();
    let link = text.split_whitespace().find(|word| word.contains(path)).unwrap_or_else(|| panic!("a link to {path} in {text}"));

    link.rsplit_once('#').unwrap().1.to_string()
}

fn write(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).expect("a write");
}

/// Every route a member reaches in their organization, core and modules', with the method it
/// takes; none of them is for a session in no organization.
const ORG_SCOPED: &[(&str, &str)] = &[
    ("GET", "/api/users"),
    ("GET", "/api/projects"),
    ("GET", "/api/projects/WEB"),
    ("GET", "/api/projects/WEB/board"),
    ("GET", "/api/projects/WEB/backlog"),
    ("GET", "/api/issues/WEB-1"),
    ("GET", "/api/search?q=project%20%3D%20WEB"),
    ("GET", "/api/quick?q=a"),
    ("GET", "/api/dashboard"),
    ("GET", "/api/activity"),
    ("GET", "/api/filters"),
    ("GET", "/api/notifications"),
    ("GET", "/api/notifications/unread"),
    ("GET", "/api/org"),
    ("GET", "/api/me/orgs"),
    ("GET", "/api/me/tokens"),
    ("GET", "/api/me/keys"),
    ("GET", "/api/me/mail"),
    ("GET", "/api/me/invitations"),
    ("GET", "/api/org/join-code"),
    ("GET", "/api/org/join-requests"),
    ("GET", "/api/invitations"),
    ("GET", "/api/runners"),
    ("GET", "/api/schedule"),
    ("GET", "/api/task-kinds"),
    ("GET", "/api/stream"),
    ("GET", "/api/attachments/1"),
    ("GET", "/api/admin/mail"),
    ("GET", "/api/admin/access"),
    ("GET", "/api/org/storage"),
    ("GET", "/api/org/export"),
    ("GET", "/api/org/export/1/download"),
    ("GET", "/api/admin/orgs"),
    ("GET", "/api/m/wiki/spaces"),
    ("GET", "/api/m/agents/runs"),
    ("GET", "/api/m/github/settings"),
    ("GET", "/api/m/gitlab/connection"),
    ("GET", "/api/m/jira/settings"),
    ("GET", "/api/m/confluence/settings"),
    ("GET", "/api/m/timeline/projects/WEB"),
    ("GET", "/api/m/reports/projects/WEB/burndown"),
    ("GET", "/api/m/e2e/projects/WEB"),
    ("GET", "/api/m/fields/projects/WEB/fields"),
    ("GET", "/api/m/automation/projects/WEB/rules"),
    ("POST", "/api/issues"),
    ("POST", "/api/me/tokens"),
    ("POST", "/api/session/org"),
    // Answered with the link of the letter: a session in none answers them only for somebody who is in one (TEAM-220).
    ("POST", "/api/me/invitations/1/accept"),
    ("DELETE", "/api/me/invitations/1"),
    ("POST", "/api/org/leave"),
    ("POST", "/api/notifications/read"),
    ("POST", "/api/users"),
    ("POST", "/api/projects/WEB/members"),
    ("PATCH", "/api/org"),
    ("POST", "/api/org/export"),
    ("POST", "/api/issues/WEB-1/attachments"),
    ("PUT", "/api/admin/orgs/1/quota"),
    ("PUT", "/api/m/confluence/imports/ENG/two-way"),
];

#[tokio::test]
async fn a_new_account_belongs_to_no_organization_and_signs_in_to_none() {
    // Organization 1 has the example projects, and none of them shows.
    let scene = scene(true, false, true).await;
    let mut nina = browser(&scene.router, "203.0.113.1");
    // What the request says about the role does not count.
    let (status, body) = nina
        .send(
            Method::POST,
            "/api/register",
            Some(json!({ "name": "Nina Newcomer", "email": " Nina@NewCo.dev ", "password": "long enough", "role": "admin" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["email"], "nina@newco.dev");
    assert_eq!(body["user"]["role"], "member");

    let id = user_id(&scene.app, "nina@newco.dev");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_member WHERE user_id = ?1", [id]), 0, "in no organization, not in the first");

    let boot = nina.get("/api/bootstrap").await;
    assert!(boot["user"].is_null(), "no member of any organization: {boot}");
    assert!(boot["org"].is_null());
    assert_eq!(boot["orgs"], json!([]));
    assert_eq!(boot["projects"], json!([]));
    assert_eq!(boot["users"], json!([]));
    assert!(boot["csrf"].is_string(), "the session writes with its token");
    assert_eq!(boot["lobby"]["user"]["name"], "Nina Newcomer");
    assert_eq!(boot["lobby"]["needsConfirmation"], false, "without mail nothing is confirmed");
    assert_eq!(boot["lobby"]["canFound"], true);
    assert_eq!(boot["lobby"]["joinRequests"], json!([]));

    // Signs in again to a session in no organization.
    let mut again = browser(&scene.router, "203.0.113.1");
    let (status, body) = again.send(Method::POST, "/api/login", Some(json!({ "email": "NINA@newco.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let boot = again.get("/api/bootstrap").await;
    assert!(boot["user"].is_null() && boot["lobby"]["user"]["id"] == id, "{boot}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id IS NULL", [id]), 2);
}

#[tokio::test]
async fn a_session_in_no_organization_reaches_nothing_of_any() {
    let mut scene = scene(true, false, true).await;
    let mut nina = newcomer(&scene.router, "203.0.113.2", "nina@newco.dev").await;
    let projects = scene.admin.get("/api/projects").await;
    assert!(!projects.as_array().unwrap().is_empty(), "organization 1 has the example projects");
    // `fields` is off until its screens are there (TEAM-217), `gitlab` until an administrator wants it, and
    // a module that is off has no routes for anybody.
    for module in ["fields", "gitlab"] {
        scene.admin.put(&format!("/api/admin/modules/{module}"), json!({ "enabled": true })).await;
    }

    for (method, path) in ORG_SCOPED {
        let method = Method::from_bytes(method.as_bytes()).unwrap();
        let body = (method != Method::GET).then(|| json!({ "name": "x", "orgId": 1, "email": "x@newco.dev" }));
        let (status, answer) = nina.send(method.clone(), path, body).await;

        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {answer}");
        assert_eq!(answer["error"]["code"], "no_organization", "{method} {path}: {answer}");
    }

    // A tab that names an organization is told to load again, and no organization's data comes.
    nina.headers.push(("x-org".to_string(), "1".to_string()));
    let (status, answer) = nina.send(Method::GET, "/api/bootstrap", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"]["code"], "org_changed");
    nina.headers.pop();

    // A write without the session's token is refused as any other.
    let csrf = nina.csrf.take();
    assert_eq!(found(&mut nina, "No token").await.0, StatusCode::FORBIDDEN);
    nina.csrf = csrf;
}

#[tokio::test]
async fn a_newcomer_reaches_the_way_in_and_their_own_account() {
    let scene = scene(true, false, false).await;
    let mut nina = newcomer(&scene.router, "203.0.113.3", "nina@newco.dev").await;

    assert_eq!(nina.get("/api/me/join-requests").await, json!([]));
    let changed = nina.patch("/api/me", json!({ "name": "Nina Nowa" })).await;
    assert_eq!(changed["name"], "Nina Nowa");
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["user"]["name"], "Nina Nowa");

    // A role is an organization's, and they are in none.
    let (status, answer) = nina.send(Method::PATCH, "/api/me", Some(json!({ "orgRole": "owner" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "no_organization");

    // The address needs the current password, as anybody's.
    let (status, _) = nina.send(Method::PATCH, "/api/me", Some(json!({ "email": "other@newco.dev" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = nina.send(Method::POST, "/api/logout", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    nina.cookie = None;
    assert!(nina.get("/api/bootstrap").await["lobby"].is_null());
}

#[tokio::test]
async fn the_founder_owns_a_new_empty_organization_cut_off_from_the_first() {
    let mut scene = scene(true, false, true).await;
    let mut nina = newcomer(&scene.router, "203.0.113.4", "nina@newco.dev").await;
    let id = user_id(&scene.app, "nina@newco.dev");
    // Signed in in another browser as well.
    let mut elsewhere = browser(&scene.router, "203.0.113.4");
    assert_eq!(login(&mut elsewhere, "nina@newco.dev", "long enough").await, StatusCode::OK);
    // Somebody else waits in no organization meanwhile.
    let mut olaf = newcomer(&scene.router, "198.51.100.4", "olaf@newco.dev").await;
    let olaf_id = user_id(&scene.app, "olaf@newco.dev");

    let (status, body) = found(&mut nina, "  NewCo  ").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["organization"]["name"], "NewCo");
    let org_id = body["organization"]["id"].as_i64().unwrap();
    assert_ne!(org_id, 1);
    assert!(body["csrf"].is_string(), "the session writes with a new token");

    let role: String = scene
        .app
        .read(|connection| Ok(connection.query_row("SELECT role FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, id), |row| row.get(0))?))
        .unwrap();
    assert_eq!(role, "owner");
    assert_eq!(count(&scene.app, "SELECT founded_by FROM organization WHERE id = ?1", [org_id]), id);

    // The same session acts in it now, as its owner, and sees nothing of organization 1.
    let boot = nina.get("/api/bootstrap").await;
    assert!(boot["lobby"].is_null(), "{boot}");
    assert_eq!(boot["org"]["id"], org_id);
    assert_eq!(boot["user"]["orgRole"], "owner");
    assert_eq!(boot["projects"], json!([]), "no example data, and none of the first organization's projects");
    assert_eq!(boot["users"].as_array().unwrap().len(), 1, "only the founder: {}", boot["users"]);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM project WHERE org_id = ?1", [org_id]), 0);
    let (status, _) = nina.send(Method::GET, "/api/projects/WEB", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the first organization's project does not exist here");
    assert!(nina.get("/api/org/join-code").await["code"].as_str().is_some_and(|code| code.len() == 32), "an owner shares a fresh code");

    // The other browser acts in it too: no session of hers is left in no organization.
    let boot = elsewhere.get("/api/bootstrap").await;
    assert!(boot["lobby"].is_null(), "{boot}");
    assert_eq!(boot["org"]["id"], org_id);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id IS NULL", [id]), 0);
    // Only her sessions moved.
    still_in_the_lobby(&scene.app, &mut olaf, olaf_id).await;

    // Organization 1 is as it was.
    let users = scene.admin.get("/api/users").await;
    assert!(users.as_array().unwrap().iter().all(|user| user["id"] != id), "the founder is none of organization 1's people");
    assert_eq!(scene.admin.get("/api/bootstrap").await["org"]["id"], 1);
}

/// `client` attaches a file of `size` bytes to issue `key`, as the browser sends it.
async fn attach(client: &Client, key: &str, size: usize) -> StatusCode {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/issues/{key}/attachments"))
        .header(header::CONTENT_TYPE, "text/plain")
        .header("x-filename", "notes.txt");

    for (name, value) in client.cookie.iter().map(|cookie| ("cookie", cookie)).chain(client.csrf.iter().map(|csrf| ("x-csrf-token", csrf))) {
        request = request.header(name, value.as_str());
    }

    for (name, value) in &client.headers {
        request = request.header(name.as_str(), value.as_str());
    }

    let response = client.router.clone().oneshot(request.body(Body::from(vec![b'a'; size])).unwrap()).await.unwrap();
    let status = response.status();
    let _ = response.into_body().collect().await;

    status
}

#[tokio::test]
async fn a_founded_organization_keeps_no_files_yet_and_has_the_default_quota() {
    let mut scene = scene(true, false, false).await;
    let mut nina = newcomer(&scene.router, "203.0.113.9", "nina@newco.dev").await;
    let (status, body) = found(&mut nina, "NewCo").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let org_id = body["organization"]["id"].as_i64().unwrap();

    // Its storage has no row yet (TEAM-63): it uses nothing, under the instance's default.
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_storage WHERE org_id = ?1", [org_id]), 0);
    let storage = nina.get("/api/org/storage").await;
    assert_eq!(
        (storage["orgId"].as_i64(), storage["name"].as_str(), storage["usedBytes"].as_i64(), storage["quotaBytes"].as_i64(), storage["customQuota"].as_bool()),
        (Some(org_id), Some("NewCo"), Some(0), Some(DEFAULT_ORG_QUOTA_BYTES), Some(false)),
        "{storage}"
    );

    // Its first file counts against its own quota, and the operator sees it with the others.
    nina.post("/api/projects", json!({ "key": "NEW", "name": "New things" })).await;
    nina.post("/api/issues", json!({ "projectKey": "NEW", "summary": "First issue" })).await;
    assert_eq!(attach(&nina, "NEW-1", 12).await, StatusCode::OK);
    assert_eq!(nina.get("/api/org/storage").await["usedBytes"].as_i64(), Some(12));
    let instance = scene.admin.get("/api/admin/orgs").await;
    let listed = instance["organizations"].as_array().unwrap().iter().find(|org| org["orgId"].as_i64() == Some(org_id)).cloned();
    assert_eq!(listed.map(|org| (org["usedBytes"].as_i64(), org["quotaBytes"].as_i64())), Some((Some(12), Some(DEFAULT_ORG_QUOTA_BYTES))), "{instance}");
    let first = instance["organizations"].as_array().unwrap().iter().find(|org| org["orgId"].as_i64() == Some(1)).cloned();
    assert_eq!(first.map(|org| org["usedBytes"].as_i64()), Some(Some(0)), "organization 1 is charged nothing: {instance}");
}

#[tokio::test]
async fn an_account_founds_one_organization_at_most() {
    let scene = scene(true, false, false).await;
    let mut nina = newcomer(&scene.router, "203.0.113.5", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "First").await.0, StatusCode::OK);

    let (status, answer) = found(&mut nina, "Second").await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(nina.get("/api/bootstrap").await["orgs"].as_array().unwrap().len(), 1);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM organization", []), 2);
}

#[tokio::test]
async fn a_member_founds_nothing_while_the_instance_takes_no_new_accounts() {
    let mut scene = scene(false, false, false).await;
    let (mut anna, _) = scene.admin.member("Anna", "anna@example.com").await;

    let (status, answer) = found(&mut anna, "Shadow company").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "founding_closed");
    assert!(anna.get("/api/bootstrap").await.get("newOrgQuotaBytes").is_none(), "her profile offers none");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM organization", []), 1);
}

#[tokio::test]
async fn an_api_token_founds_nothing() {
    let mut scene = scene(true, false, false).await;
    let token = scene.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client::new(scene.router.clone());
    script.bearer = Some(token);

    let (status, answer) = found(&mut script, "Scripted").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("not with an API token"), "{answer}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM organization", []), 1);
}

#[tokio::test]
async fn one_address_founds_three_organizations_a_day() {
    let scene = scene(true, false, false).await;

    for number in 0..3 {
        let mut client = newcomer(&scene.router, "203.0.113.6", &format!("founder{number}@newco.dev")).await;
        let (status, body) = found(&mut client, &format!("Company {number}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // Registered from elsewhere, founding from the same address again.
    let mut fourth = newcomer(&scene.router, "198.51.100.6", "founder3@newco.dev").await;
    fourth.headers = vec![("x-real-ip".to_string(), "203.0.113.6".to_string())];
    let (status, answer) = found(&mut fourth, "Company 3").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert!(fourth.get("/api/bootstrap").await["lobby"].is_object(), "still in no organization");

    fourth.headers = vec![("x-real-ip".to_string(), "198.51.100.6".to_string())];
    assert_eq!(found(&mut fourth, "Company 3").await.0, StatusCode::OK, "another address is counted on its own");
}

#[tokio::test]
async fn one_address_creates_five_accounts_an_hour() {
    let scene = scene(true, false, false).await;

    for number in 0..5 {
        assert_eq!(register(&mut browser(&scene.router, "203.0.113.7"), &format!("person{number}@newco.dev")).await.0, StatusCode::OK);
    }

    assert_eq!(register(&mut browser(&scene.router, "203.0.113.7"), "person5@newco.dev").await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(register(&mut browser(&scene.router, "198.51.100.7"), "person6@newco.dev").await.0, StatusCode::OK);
}

#[tokio::test]
async fn with_mail_an_unconfirmed_address_neither_founds_nor_joins() {
    let mut scene = scene(true, true, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = browser(&scene.router, "203.0.113.8");

    let (status, body) = register(&mut nina, "nina@newco.dev").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "confirmationSent": true }), "nobody is signed in until the address is confirmed");
    assert!(nina.cookie.is_none());
    let mail = scene.resend.last();
    assert_eq!(mail["to"], json!(["nina@newco.dev"]));
    assert!(mail["text"].as_str().unwrap().contains("https://hub.example/confirm#"), "{mail}");
    let token = confirmation_token(&scene.resend);

    // Signs in with the password, to a session in no organization that must confirm first.
    nina.post("/api/login", json!({ "email": "nina@newco.dev", "password": "long enough" })).await;
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], true);

    let (status, answer) = found(&mut nina, "NewCo").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "address_unconfirmed");
    let (status, answer) = nina.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "address_unconfirmed");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request", []), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM organization", []), 1);

    // A link asked for again replaces the first; the first then works no more.
    let sent = nina.post("/api/me/confirm-address", json!({ "language": "en" })).await;
    assert_eq!(sent["sent"], true);
    let second = confirmation_token(&scene.resend);
    assert_ne!(second, token);
    let (status, answer) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");

    // The link confirms nothing for somebody signed out, nor for another account: whoever made an
    // account with somebody else's address does not get it confirmed by that person's click.
    let (status, _) = Client::new(scene.router.clone()).send(Method::POST, "/api/confirm-address", Some(json!({ "token": second }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = scene.admin.send(Method::POST, "/api/confirm-address", Some(json!({ "token": second }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], true);

    // Signed in to the account it was made for, it confirms the address, once.
    let (status, answer) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": second }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": second }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a link works once");

    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], false);
    assert_eq!(nina.post("/api/me/confirm-address", json!({})).await["sent"], false, "nothing left to confirm");
    let (status, body) = nina.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_link_is_for_the_address_it_went_to() {
    let scene = scene(true, true, false).await;
    let mut nina = browser(&scene.router, "203.0.113.9");
    register(&mut nina, "nina@newco.dev").await;
    let token = confirmation_token(&scene.resend);
    nina.post("/api/login", json!({ "email": "nina@newco.dev", "password": "long enough" })).await;

    // Changed and changed back, the address does not get its old link back.
    nina.patch("/api/me", json!({ "email": "nina@elsewhere.dev", "currentPassword": "long enough" })).await;
    let (status, _) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    nina.patch("/api/me", json!({ "email": "nina@newco.dev", "currentPassword": "long enough" })).await;
    let (status, _) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], true);

    // A link kept for another address than the account's works for nobody, however it was kept.
    nina.post("/api/me/confirm-address", json!({ "language": "en" })).await;
    let fresh = confirmation_token(&scene.resend);
    let id = user_id(&scene.app, "nina@newco.dev");
    write(&scene.app, "UPDATE user SET email = 'nina@third.dev' WHERE id = ?1", [id]);
    let (status, _) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": fresh }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(count(&scene.app, "SELECT email_proven FROM user WHERE id = ?1", [id]), 0);
}

#[tokio::test]
async fn a_link_stops_working_when_it_expires() {
    let scene = scene(true, true, false).await;
    let mut nina = browser(&scene.router, "203.0.113.14");
    register(&mut nina, "nina@newco.dev").await;
    let token = confirmation_token(&scene.resend);
    nina.post("/api/login", json!({ "email": "nina@newco.dev", "password": "long enough" })).await;

    write(&scene.app, "UPDATE address_link SET expires_at = '2000-01-01T00:00:00.000Z'", []);
    let (status, answer) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_eq!(answer["error"]["code"], "no_link");
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], true);
}

#[tokio::test]
async fn without_mail_nothing_is_confirmed_and_a_newcomer_founds_and_joins() {
    let mut scene = scene(true, false, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    let mut nina = newcomer(&scene.router, "203.0.113.10", "nina@newco.dev").await;
    assert_eq!(nina.post("/api/me/confirm-address", json!({})).await["sent"], false);
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);

    let mut olaf = newcomer(&scene.router, "203.0.113.10", "olaf@newco.dev").await;
    let (status, body) = olaf.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE org_id = 1 AND asked_from IS NULL", []), 1);
}

#[tokio::test]
async fn a_newcomer_who_asks_to_join_waits_with_nothing_and_is_let_in_by_an_owner() {
    let mut scene = scene(true, false, true).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = newcomer(&scene.router, "203.0.113.11", "nina@newco.dev").await;
    let id = user_id(&scene.app, "nina@newco.dev");

    nina.post("/api/org/join", json!({ "code": format!("https://hub.example/join#{code}") })).await;
    let boot = nina.get("/api/bootstrap").await;
    let requests = boot["lobby"]["joinRequests"].as_array().unwrap().clone();
    assert_eq!(requests.len(), 1, "{boot}");
    assert_eq!(requests[0]["organization"], "team-hub");
    assert!(boot["user"].is_null() && boot["projects"] == json!([]), "asking gives nothing");
    let (status, _) = nina.send(Method::GET, "/api/projects", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Withdrawn and asked again.
    nina.delete(&format!("/api/me/join-requests/{}", requests[0]["id"])).await;
    assert_eq!(nina.get("/api/me/join-requests").await, json!([]));
    nina.post("/api/org/join", json!({ "code": code })).await;

    let mut elsewhere = browser(&scene.router, "203.0.113.11");
    assert_eq!(login(&mut elsewhere, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let mut olaf = newcomer(&scene.router, "198.51.100.11", "olaf@newco.dev").await;
    let olaf_id = user_id(&scene.app, "olaf@newco.dev");
    let waiting = scene.admin.get("/api/org/join-requests").await;
    let request = waiting.as_array().unwrap().iter().find(|request| request["userId"] == id).expect("the request").clone();
    scene.admin.post(&format!("/api/org/join-requests/{}/approve", request["id"]), json!({})).await;
    assert_eq!(elsewhere.get("/api/bootstrap").await["org"]["id"], 1, "her other browser is let in too");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id IS NULL", [id]), 0);
    still_in_the_lobby(&scene.app, &mut olaf, olaf_id).await;

    // The session that waited acts in the organization now, as a member, with its token.
    let boot = nina.get("/api/bootstrap").await;
    assert!(boot["lobby"].is_null(), "{boot}");
    assert_eq!(boot["org"]["id"], 1);
    assert_eq!(boot["user"]["orgRole"], "member");
    assert!(!boot["projects"].as_array().unwrap().is_empty());
    assert_eq!(nina.get("/api/users").await.as_array().unwrap().iter().filter(|user| user["id"] == id).count(), 1);
    // A newcomer no more: founding one now makes it their second organization.
    assert_eq!(found(&mut nina, "Side project").await.0, StatusCode::OK);
}

#[tokio::test]
async fn with_mail_registering_answers_an_address_in_use_as_a_new_one_and_its_owner_is_told() {
    let mut scene = scene(true, true, false).await;
    let (_, member_id) = scene.admin.member("Marta Member", "marta@newco.dev").await;

    let mut fresh = browser(&scene.router, "203.0.113.12");
    let new = register(&mut fresh, "fresh@newco.dev").await;
    let mut impostor = browser(&scene.router, "203.0.113.12");
    let taken = register_with(&mut impostor, "MARTA@newco.dev", "impostor password", "en").await;
    assert_eq!(taken, new, "the same answer whether the address had an account or not");
    assert!(impostor.cookie.is_none() && fresh.cookie.is_none());

    let mail = scene.resend.last();
    assert_eq!(mail["to"], json!(["marta@newco.dev"]));
    assert!(!mail["text"].as_str().unwrap().contains("/confirm#"), "no link that confirms anything: {mail}");
    assert!(!mail["text"].as_str().unwrap().contains("/invite#"), "nor one that sets a password: she asks for that herself: {mail}");
    assert!(mail["text"].as_str().unwrap().contains("https://hub.example/forgot\n"), "{mail}");
    assert_eq!(scene.resend.count(), 2, "one mail to each address");

    // Nothing of the account changed, and no second one was made.
    assert_eq!(count(&scene.app, "SELECT count(*) FROM user WHERE email = 'marta@newco.dev'", []), 1);
    assert_eq!(count(&scene.app, "SELECT id FROM user WHERE email = 'marta@newco.dev'", []), member_id);
    assert_eq!(login(&mut impostor, "marta@newco.dev", "impostor password").await, StatusCode::UNAUTHORIZED, "the typed password is nobody's");
    assert_eq!(login(&mut impostor, "marta@newco.dev", "long enough").await, StatusCode::OK, "Marta's own password still works");
    let boot = impostor.get("/api/bootstrap").await;
    assert_eq!(boot["org"]["id"], 1, "and she is where she was");
    assert_eq!(boot["user"]["name"], "Marta Member");
}

#[tokio::test]
async fn people_already_in_organizations_sign_in_as_before_and_who_left_signs_in_nowhere() {
    let mut scene = scene(true, false, false).await;
    let (_, rita_id) = scene.admin.member("Rita Member", "rita@one.dev").await;
    let (_, sam_id) = scene.admin.member("Sam Member", "sam@one.dev").await;

    let mut admin = Client::new(scene.router.clone());
    admin.post("/api/login", json!({ "email": "admin@example.com", "password": "correct horse" })).await;
    let boot = admin.get("/api/bootstrap").await;
    assert_eq!((boot["org"]["id"].clone(), boot["user"]["orgRole"].clone(), boot["lobby"].clone()), (json!(1), json!("owner"), Value::Null));

    // Removed from her only organization, Rita is no newcomer: she signs in nowhere.
    scene.admin.delete(&format!("/api/users/{rita_id}/membership")).await;
    let (status, _) = Client::new(scene.router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": "rita@one.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1", [rita_id]), 0);

    // Switched off in his only organization, Sam is no newcomer either.
    scene.admin.patch(&format!("/api/users/{sam_id}"), json!({ "active": false })).await;
    let (status, _) = Client::new(scene.router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": "sam@one.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id IS NULL", [sam_id]), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_hears_by_mail_that_their_request_was_declined() {
    let mut scene = scene(true, true, false).await;
    let postman = hub_app::services::outbox::Postman::new(&scene.app, chrono::Utc::now);
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = browser(&scene.router, "203.0.113.13");
    // Registered in Polish, which is the language the answer comes in.
    register_with(&mut nina, "nina@newco.dev", "long enough", "pl").await;
    let token = confirmation_token(&scene.resend);
    nina.post("/api/login", json!({ "email": "nina@newco.dev", "password": "long enough" })).await;
    nina.post("/api/confirm-address", json!({ "token": token })).await;
    nina.post("/api/org/join", json!({ "code": code })).await;
    postman.round().unwrap();

    let request = scene.admin.get("/api/org/join-requests").await[0]["id"].clone();
    scene.admin.post(&format!("/api/org/join-requests/{request}/reject"), json!({})).await;
    let before = scene.resend.count();
    postman.round().unwrap();

    assert_eq!(scene.resend.count(), before + 1, "the answer goes out to somebody in no organization too");
    assert_eq!(scene.resend.last()["to"], json!(["nina@newco.dev"]));
    assert!(scene.resend.last()["text"].as_str().unwrap().contains("została odrzucona"), "{}", scene.resend.last());
}

#[tokio::test]
async fn an_invited_newcomer_joins_with_their_own_session_and_keeps_their_password() {
    let mut scene = scene(true, true, false).await;
    let mut nina = browser(&scene.router, "203.0.113.15");
    register(&mut nina, "nina@newco.dev").await;
    assert_eq!(login(&mut nina, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let mut elsewhere = browser(&scene.router, "203.0.113.15");
    assert_eq!(login(&mut elsewhere, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let id = user_id(&scene.app, "nina@newco.dev");
    let mut olaf = browser(&scene.router, "198.51.100.15");
    register(&mut olaf, "olaf@newco.dev").await;
    assert_eq!(login(&mut olaf, "olaf@newco.dev", "long enough").await, StatusCode::OK);
    let olaf_id = user_id(&scene.app, "olaf@newco.dev");

    scene.admin.post("/api/invitations", json!({ "name": "Nina", "email": "nina@newco.dev", "orgRole": "member", "language": "en" })).await;
    let token = link_token(&scene.resend, "/invite#");

    // The account signs in already: answering takes its session, and sets no password.
    let offer = nina.post("/api/invitations/offer", json!({ "token": token })).await;
    assert_eq!((offer["needsPassword"].clone(), offer["yours"].clone()), (json!(false), json!(true)), "{offer}");
    let (status, answer) = Client::new(scene.router.clone()).send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "taken over" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "nobody signed out sets her password: {answer}");

    let (status, answer) = nina.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let boot = nina.get("/api/bootstrap").await;
    assert!(boot["lobby"].is_null(), "{boot}");
    assert_eq!(boot["org"]["id"], 1);
    assert_eq!(elsewhere.get("/api/bootstrap").await["org"]["id"], 1, "her other browser is in it too, still signed in");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id IS NULL", [id]), 0);
    still_in_the_lobby(&scene.app, &mut olaf, olaf_id).await;
    assert_eq!(login(&mut browser(&scene.router, "203.0.113.15"), "nina@newco.dev", "long enough").await, StatusCode::OK, "her password is hers");
}

#[tokio::test]
async fn an_address_a_newcomer_took_goes_to_whoever_reads_its_mail() {
    let scene = scene(true, true, false).await;
    // Somebody registers with an address that is not theirs, and never confirms it.
    let mut squatter = browser(&scene.router, "198.51.100.16");
    register_with(&mut squatter, "nina@newco.dev", "squatter pass", "en").await;
    assert_eq!(login(&mut squatter, "nina@newco.dev", "squatter pass").await, StatusCode::OK);

    // The owner of the address registers: the answer is the same, and the mail carries a link to
    // set a new password, which nobody else can send to an account in no organization.
    let mut nina = browser(&scene.router, "203.0.113.16");
    let (status, body) = register_with(&mut nina, "nina@newco.dev", "nina's own", "en").await;
    assert_eq!((status, body), (StatusCode::OK, json!({ "confirmationSent": true })));
    let mail = scene.resend.last();
    assert_eq!(mail["to"], json!(["nina@newco.dev"]));
    assert!(!mail["text"].as_str().unwrap().contains("/confirm#"), "{mail}");
    let token = link_token(&scene.resend, "/invite#");

    assert_eq!(nina.post("/api/invitations/offer", json!({ "token": token })).await["kind"], "password");
    let (status, answer) = nina.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "nina's own" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // The link proved the address; whoever squatted it is out.
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], false);
    assert!(squatter.get("/api/bootstrap").await["lobby"].is_null(), "the squatter's session ended");
    assert_eq!(login(&mut squatter, "nina@newco.dev", "squatter pass").await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_newcomer_sees_that_an_owner_declined_their_request() {
    let mut scene = scene(true, false, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = newcomer(&scene.router, "203.0.113.17", "nina@newco.dev").await;
    nina.post("/api/org/join", json!({ "code": code })).await;
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["declinedRequests"], json!([]));

    let request = scene.admin.get("/api/org/join-requests").await[0]["id"].clone();
    scene.admin.post(&format!("/api/org/join-requests/{request}/reject"), json!({})).await;

    let lobby = nina.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!(lobby["joinRequests"], json!([]));
    let declined = lobby["declinedRequests"].as_array().unwrap();
    assert_eq!(declined.len(), 1, "{lobby}");
    assert_eq!(declined[0]["organization"], "team-hub");
}

#[tokio::test]
async fn a_request_made_with_one_address_does_not_wait_under_another() {
    let mut scene = scene(true, true, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    // A second organization, with its own owner.
    let mut olga = confirmed(&scene, "198.51.100.18", "olga@otherco.dev").await;
    assert_eq!(found(&mut olga, "OtherCo").await.0, StatusCode::OK);
    let other_code = olga.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    // Nina asks both; Olaf asks the first as well.
    let mut nina = confirmed(&scene, "203.0.113.18", "nina@newco.dev").await;
    let nina_id = user_id(&scene.app, "nina@newco.dev");
    nina.post("/api/org/join", json!({ "code": code })).await;
    nina.post("/api/org/join", json!({ "code": other_code })).await;
    let mut olaf = confirmed(&scene, "192.0.2.18", "olaf@newco.dev").await;
    let olaf_id = user_id(&scene.app, "olaf@newco.dev");
    olaf.post("/api/org/join", json!({ "code": code })).await;
    assert_eq!(scene.admin.get("/api/org/join-requests").await.as_array().unwrap().len(), 2);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM notification WHERE kind = 'join_request' AND read_at IS NULL", []), 3);

    // Another address, which nobody has shown they read: the owners were asked under the old one,
    // in every organization she asked.
    nina.patch("/api/me", json!({ "name": "The CEO", "email": "ceo@team-hub.dev", "currentPassword": "long enough" })).await;
    let waiting = scene.admin.get("/api/org/join-requests").await;
    let waiting = waiting.as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0]["userId"], olaf_id, "Olaf's request still waits");
    assert_eq!(olga.get("/api/org/join-requests").await, json!([]));
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE user_id = ?1 AND decision = 'withdrawn'", [nina_id]), 2);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE user_id = ?1 AND decision IS NULL", [olaf_id]), 1);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM notification WHERE kind = 'join_request' AND read_at IS NULL", []), 1, "the owners' word of Olaf stays");

    let (status, answer) = nina.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "address_unconfirmed");
}

#[tokio::test]
async fn a_member_asks_to_join_only_with_a_confirmed_address() {
    let mut scene = scene(true, true, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    // A founder is a member of her own organization, and changes her address to somebody else's.
    let mut nina = confirmed(&scene, "203.0.113.31", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);
    nina.patch("/api/me", json!({ "email": "ceo@team-hub.dev", "currentPassword": "long enough" })).await;

    let (status, answer) = nina.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "address_unconfirmed");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request", []), 0);
    assert_eq!(scene.admin.get("/api/org/join-requests").await, json!([]));

    // A member confirms the new address with a link asked for, and asks then.
    assert_eq!(nina.post("/api/me/confirm-address", json!({ "language": "en" })).await["sent"], true);
    assert_eq!(scene.resend.last()["to"], json!(["ceo@team-hub.dev"]));
    let token = confirmation_token(&scene.resend);
    let (status, answer) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = nina.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE decision IS NULL", []), 1);
}

#[tokio::test]
async fn changing_ones_own_address_is_limited_as_registering_is() {
    let scene = scene(true, false, false).await;
    let mut nina = newcomer(&scene.router, "203.0.113.32", "nina@newco.dev").await;
    let change = |email: &str| Some(json!({ "email": email, "currentPassword": "long enough" }));

    // An address in use is refused, which tells that somebody has it: the refusal counts too.
    let (status, answer) = nina.send(Method::PATCH, "/api/me", change("admin@example.com")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");

    for number in 1..10 {
        let (status, answer) = nina.send(Method::PATCH, "/api/me", change(&format!("nina{number}@newco.dev"))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }

    let (status, answer) = nina.send(Method::PATCH, "/api/me", change("nina10@newco.dev")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert_eq!(answer["error"]["code"], "too_many_address_changes");
    // The same address again, or none, is no change.
    let (status, answer) = nina.send(Method::PATCH, "/api/me", Some(json!({ "name": "Nina N.", "email": "NINA9@newco.dev" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Counted for the account from anywhere.
    nina.headers = vec![("x-real-ip".to_string(), "198.51.100.32".to_string())];
    assert_eq!(nina.send(Method::PATCH, "/api/me", change("nina10@newco.dev")).await.0, StatusCode::TOO_MANY_REQUESTS);

    // And for the address, whichever account: a member through the members' route as well.
    let mut olaf = newcomer(&scene.router, "198.51.100.33", "olaf@newco.dev").await;
    assert_eq!(found(&mut olaf, "OlafCo").await.0, StatusCode::OK);
    let olaf_id = user_id(&scene.app, "olaf@newco.dev");
    olaf.headers = vec![("x-real-ip".to_string(), "203.0.113.32".to_string())];
    let (status, answer) = olaf.send(Method::PATCH, &format!("/api/users/{olaf_id}"), change("olaf1@newco.dev")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    olaf.headers = vec![("x-real-ip".to_string(), "198.51.100.33".to_string())];
    let (status, answer) = olaf.send(Method::PATCH, &format!("/api/users/{olaf_id}"), change("olaf1@newco.dev")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn an_owner_of_an_organization_founded_here_types_no_password_for_anybody_while_mail_goes_out() {
    let mut scene = scene(true, true, false).await;
    let mut nina = confirmed(&scene, "203.0.113.34", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);
    let users_before = count(&scene.app, "SELECT count(*) FROM user", []);

    // Refused alike for a free address and for one with an account, so the refusal tells nothing.
    for email in ["victim@corp.dev", "admin@example.com"] {
        let (status, answer) = nina.send(Method::POST, "/api/users", Some(json!({ "name": "Victim", "email": email, "password": "chosen by nina" }))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{email}: {answer}");
    }
    assert_eq!(count(&scene.app, "SELECT count(*) FROM user", []), users_before);
    assert_eq!(login(&mut browser(&scene.router, "203.0.113.34"), "victim@corp.dev", "chosen by nina").await, StatusCode::UNAUTHORIZED);

    // Without a password the address is invited, here as well: only whoever reads its mail
    // answers, and until then nobody is in the organization under it.
    let (status, answer) = nina.send(Method::POST, "/api/users", Some(json!({ "name": "Victim", "email": "victim@corp.dev", "password": null }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["expiresAt"].is_string() && answer["id"].is_null(), "a pending invitation, no account: {answer}");
    assert_eq!(scene.resend.last()["to"], json!(["victim@corp.dev"]));
    let victim = user_id(&scene.app, "victim@corp.dev");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_member WHERE user_id = ?1", [victim]), 0, "nobody is in the organization yet");
    let token = link_token(&scene.resend, "/invite#");
    assert_eq!(Client::new(scene.router.clone()).post("/api/invitations/offer", json!({ "token": token })).await["needsPassword"], true, "the holder sets the password");

    // The instance's own organization, whose owner the administrator appointed, types one as before.
    let (status, answer) = scene.admin.send(Method::POST, "/api/users", Some(json!({ "name": "Ann", "email": "ann@example.com", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn without_mail_an_owner_of_an_organization_founded_here_types_a_password() {
    let scene = scene(true, false, false).await;
    let mut nina = newcomer(&scene.router, "203.0.113.35", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);

    let (status, answer) = nina.send(Method::POST, "/api/users", Some(json!({ "name": "Ann", "email": "ann@newco.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(login(&mut browser(&scene.router, "203.0.113.35"), "ann@newco.dev", "long enough").await, StatusCode::OK);
}

#[tokio::test]
async fn changing_the_password_signs_the_account_out_everywhere_else() {
    let mut scene = scene(true, false, false).await;
    let mut nina = newcomer(&scene.router, "203.0.113.19", "nina@newco.dev").await;
    let mut elsewhere = browser(&scene.router, "203.0.113.19");
    assert_eq!(login(&mut elsewhere, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let id = user_id(&scene.app, "nina@newco.dev");

    nina.patch("/api/me", json!({ "password": "a new password", "currentPassword": "long enough" })).await;
    assert!(elsewhere.get("/api/bootstrap").await["lobby"].is_null(), "the other browser is signed out");
    assert!(nina.get("/api/bootstrap").await["lobby"].is_object(), "the browser that changed it stays");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1", [id]), 1);

    // A member changes their own account through the same route.
    let changed = scene.admin.patch("/api/me", json!({ "name": "Bartek Owner" })).await;
    assert_eq!(changed["name"], "Bartek Owner");
    assert_eq!(scene.admin.get("/api/bootstrap").await["user"]["name"], "Bartek Owner");
}

#[tokio::test]
async fn the_registration_language_is_the_language_of_later_mail() {
    let scene = scene(true, false, false).await;
    assert_eq!(register_with(&mut browser(&scene.router, "203.0.113.20"), "nina@newco.dev", "long enough", "pl").await.0, StatusCode::OK);
    assert_eq!(register_with(&mut browser(&scene.router, "203.0.113.20"), "olaf@newco.dev", "long enough", "xx").await.0, StatusCode::OK);

    let language = |email: &str| -> String {
        scene.app.read(|connection| Ok(connection.query_row("SELECT language FROM user WHERE email = ?1", [email], |row| row.get(0))?)).unwrap()
    };
    assert_eq!(language("nina@newco.dev"), "pl");
    assert_eq!(language("olaf@newco.dev"), "", "an unknown language is left to the browser");
}

#[tokio::test]
async fn a_newcomer_founds_nothing_once_the_instance_stops_taking_new_accounts() {
    let directory = directory();
    let open = |registration: bool| {
        let config = Config { client_ip_header: Some("x-real-ip".to_string()), registration, ..Config::for_tests(directory.clone()) };
        let app = App::new(config, modules()).unwrap();
        (build_router(app.clone()), app)
    };

    {
        let (router, _app) = open(true);
        Client::new(router.clone()).setup(false).await;
        newcomer(&router, "203.0.113.21", "nina@newco.dev").await;
    }

    // The operator turned registration off; the account was made before that.
    let (router, app) = open(false);
    let mut nina = browser(&router, "203.0.113.21");
    assert_eq!(login(&mut nina, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let lobby = nina.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!(lobby["canFound"], false, "{lobby}");
    let (status, answer) = found(&mut nina, "Late company").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "founding_closed");
    assert_eq!(count(&app, "SELECT count(*) FROM organization", []), 1);
}

#[tokio::test]
async fn an_invitation_the_mail_cannot_carry_hands_an_owner_of_an_organization_founded_here_no_link() {
    let scene = scene(true, true, false).await;
    let mut nina = confirmed(&scene, "203.0.113.70", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);

    // Resend is over the day's quota, the first time and when asked again.
    for _ in 0..2 {
        scene.resend.answer(429, json!({ "name": "daily_quota_exceeded", "message": "You have reached your daily email sending quota" }));
    }
    let (status, answer) = nina.send(Method::POST, "/api/users", Some(json!({ "name": "Victim", "email": "victim@corp.dev", "password": null }))).await;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert!(answer["link"].is_null(), "no link for the owner to set the password with: {answer}");

    // Nothing was kept for the address: no account, no invitation, no link to set a password.
    assert_eq!(count(&scene.app, "SELECT count(*) FROM user WHERE email = 'victim@corp.dev'", []), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM invitation WHERE email = 'victim@corp.dev'", []), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM password_link WHERE email = 'victim@corp.dev'", []), 0);
}

async fn invite_address(client: &mut Client, email: &str) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/invitations", Some(json!({ "name": "Guest", "email": email, "language": "en" }))).await
}

#[tokio::test]
async fn an_organization_sends_fifty_invitations_a_day_and_another_still_invites() {
    let scene = scene(true, true, false).await;
    let mut nina = confirmed(&scene, "203.0.113.71", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);

    for n in 0..45 {
        let (status, answer) = invite_address(&mut nina, &format!("guest{n}@corp.dev")).await;
        assert_eq!(status, StatusCode::OK, "{n}: {answer}");
    }
    // Sending one again counts as well.
    for _ in 0..5 {
        let (status, answer) = invite_address(&mut nina, "guest0@corp.dev").await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }

    let sent = scene.resend.count();
    let (status, answer) = invite_address(&mut nina, "guest99@corp.dev").await;
    assert_eq!((status, answer["error"]["code"].clone()), (StatusCode::TOO_MANY_REQUESTS, json!("too_many_invitations")), "{answer}");
    let (status, answer) = nina.send(Method::POST, "/api/users", Some(json!({ "name": "Guest", "email": "guest98@corp.dev", "password": null }))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "adding a person invites too: {answer}");
    assert_eq!(scene.resend.count(), sent, "nothing went out");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM user WHERE email IN ('guest99@corp.dev', 'guest98@corp.dev')", []), 0);

    // Another organization is counted on its own.
    let mut owen = confirmed(&scene, "203.0.113.72", "owen@other.dev").await;
    assert_eq!(found(&mut owen, "OtherCo").await.0, StatusCode::OK);
    let (status, answer) = invite_address(&mut owen, "guest99@corp.dev").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn one_address_asks_for_ten_links_an_hour_whichever_accounts_ask() {
    let scene = scene(true, true, false).await;
    let mut clients = Vec::new();

    for (n, email) in ["ana@newco.dev", "bea@newco.dev", "cyd@newco.dev"].into_iter().enumerate() {
        let (status, body) = register(&mut browser(&scene.router, &format!("198.51.100.{}", 80 + n)), email).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut client = browser(&scene.router, "203.0.113.73");
        assert_eq!(login(&mut client, email, "long enough").await, StatusCode::OK);
        clients.push(client);
    }

    for client in clients.iter_mut().take(2) {
        for _ in 0..5 {
            let (status, answer) = client.send(Method::POST, "/api/me/confirm-address", Some(json!({ "language": "en" }))).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
    }

    let (status, answer) = clients[2].send(Method::POST, "/api/me/confirm-address", Some(json!({ "language": "en" }))).await;
    assert_eq!((status, answer["error"]["code"].clone()), (StatusCode::TOO_MANY_REQUESTS, json!("too_many_links")), "{answer}");
}

#[tokio::test]
async fn one_recipient_gets_three_mails_an_hour_from_registering_and_the_answer_stays_the_same() {
    let mut scene = scene(true, true, false).await;
    scene.admin.member("Marta Member", "marta@newco.dev").await;
    let before = scene.resend.count();
    let mut answers = Vec::new();

    for n in 0..4 {
        let mut stranger = browser(&scene.router, &format!("198.51.100.{}", 90 + n));
        answers.push(register_with(&mut stranger, "marta@newco.dev", "impostor password", "en").await);
    }
    assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:?}");
    assert_eq!(answers[0].0, StatusCode::OK);
    assert_eq!(scene.resend.count(), before + 3, "the fourth mail is not sent");

    // A newcomer's address: the link of the last mail that went out keeps working.
    let mut nina = browser(&scene.router, "203.0.113.74");
    for _ in 0..3 {
        register(&mut nina, "nina@newco.dev").await;
    }
    let token = link_token(&scene.resend, "/invite#");
    let sent = scene.resend.count();
    let answer = register(&mut browser(&scene.router, "203.0.113.75"), "nina@newco.dev").await;
    assert_eq!(answer, answers[0], "the same answer");
    assert_eq!(scene.resend.count(), sent, "nothing more went out");
    let (status, offer) = nina.send(Method::POST, "/api/invitations/offer", Some(json!({ "token": token }))).await;
    assert_eq!((status, offer["kind"].clone()), (StatusCode::OK, json!("password")), "{offer}");
}

async fn register_to_join(client: &mut Client, email: &str, join_code: &str) -> (StatusCode, Value) {
    let body = json!({ "name": "Nina Newcomer", "email": email, "password": "long enough", "language": "en", "joinCode": join_code });

    client.send(Method::POST, "/api/register", Some(body)).await
}

fn requests_of(app: &App, user_id: i64) -> i64 {
    count(app, "SELECT count(*) FROM org_join_request WHERE user_id = ?1", [user_id])
}

#[tokio::test]
async fn with_mail_a_join_link_registers_and_asks_to_join_once_the_address_is_confirmed() {
    let mut scene = scene(true, true, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    let mut plain = browser(&scene.router, "203.0.113.40");
    let without = register(&mut plain, "plain@newco.dev").await;
    let mut nina = browser(&scene.router, "203.0.113.40");
    let with = register_to_join(&mut nina, "nina@newco.dev", &format!("https://hub.example/join#{code}")).await;
    assert_eq!(with, without, "the answer is the same with a code or without");
    let token = confirmation_token(&scene.resend);
    let id = user_id(&scene.app, "nina@newco.dev");

    // Nothing reaches the owners before the address is confirmed.
    assert_eq!(requests_of(&scene.app, id), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM notification WHERE kind = 'join_request'", []), 0);
    assert_eq!(login(&mut nina, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let lobby = nina.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!((lobby["needsConfirmation"].clone(), lobby["pendingJoin"].clone(), lobby["joinRequests"].clone()), (json!(true), json!(true), json!([])));
    assert_eq!(plain_lobby(&scene.router, "plain@newco.dev").await["pendingJoin"], false, "who gave no code waits for nothing");

    // Confirming sends the request she would have made: it waits for an owner, and lets her in nowhere.
    let logged = count(&scene.app, "SELECT count(*) FROM org_audit", []);
    let (status, answer) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({ "confirmed": true, "joinAsked": true }));
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE user_id = ?1 AND org_id = 1 AND decision IS NULL", [id]), 1);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_member WHERE user_id = ?1", [id]), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code", []), 0, "the code is used once");
    let lobby = nina.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!(lobby["pendingJoin"], false);
    assert_eq!(lobby["joinRequests"].as_array().unwrap().len(), 1, "{lobby}");
    assert_eq!(nina.send(Method::GET, "/api/projects", None).await.0, StatusCode::FORBIDDEN);
    // As a request made by hand (TEAM-63): asking writes nothing to the audit log, the owner's answer does.
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_audit", []), logged, "asking is not in the log");
    let waiting = scene.admin.get("/api/org/join-requests").await;
    assert_eq!(waiting.as_array().unwrap().len(), 1, "the owner answers it");
    let request = waiting[0]["id"].as_i64().unwrap();
    scene.admin.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_audit", []), logged + 1);
    assert_eq!(
        count(&scene.app, "SELECT count(*) FROM org_audit WHERE org_id = 1 AND kind = 'join_request.approved' AND target_id = ?1", [id]),
        1,
        "the answer is in the log"
    );
}

/// The lobby of the account with `email` (password "long enough"), signed in from a new browser.
async fn plain_lobby(router: &axum::Router, email: &str) -> Value {
    let mut client = browser(router, "198.51.100.40");
    assert_eq!(login(&mut client, email, "long enough").await, StatusCode::OK);

    client.get("/api/bootstrap").await["lobby"].clone()
}

#[tokio::test]
async fn a_join_code_registered_with_an_address_in_use_is_kept_for_nobody() {
    let mut scene = scene(true, true, false).await;
    let mut olga = confirmed(&scene, "198.51.100.41", "olga@otherco.dev").await;
    assert_eq!(found(&mut olga, "OtherCo").await.0, StatusCode::OK);
    let code = olga.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let (_, marta) = scene.admin.member("Marta Member", "marta@newco.dev").await;

    // Olaf registers and has not confirmed his address yet.
    let mut olaf = browser(&scene.router, "203.0.113.41");
    register(&mut olaf, "olaf@newco.dev").await;
    let olaf_token = confirmation_token(&scene.resend);
    let olaf_id = user_id(&scene.app, "olaf@newco.dev");

    // Somebody registers with each address and Olga's code: the same answer as a new address gets.
    let mut fresh = browser(&scene.router, "192.0.2.41");
    let new = register_to_join(&mut fresh, "fresh@newco.dev", &code).await;
    for email in ["MARTA@newco.dev", "olaf@newco.dev"] {
        let mut impostor = browser(&scene.router, "192.0.2.41");
        assert_eq!(register_to_join(&mut impostor, email, &code).await, new, "{email}");
    }
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code", []), 1, "only the new account keeps a code");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code WHERE user_id = ?1", [user_id(&scene.app, "fresh@newco.dev")]), 1);

    // Olaf confirms his address: no request goes out in his name, nor in Marta's.
    assert_eq!(login(&mut olaf, "olaf@newco.dev", "long enough").await, StatusCode::OK);
    let (status, answer) = olaf.send(Method::POST, "/api/confirm-address", Some(json!({ "token": olaf_token }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["joinAsked"], false);
    assert_eq!(requests_of(&scene.app, olaf_id) + requests_of(&scene.app, marta), 0);
    assert_eq!(olga.get("/api/org/join-requests").await, json!([]));
}

#[tokio::test]
async fn a_code_its_owners_replace_before_the_confirmation_asks_nobody() {
    let mut scene = scene(true, true, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = browser(&scene.router, "203.0.113.42");
    register_to_join(&mut nina, "nina@newco.dev", &code).await;
    let token = confirmation_token(&scene.resend);
    scene.admin.post("/api/org/join-code", json!({})).await;

    assert_eq!(login(&mut nina, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let answer = nina.post("/api/confirm-address", json!({ "token": token })).await;
    assert_eq!(answer["joinAsked"], true, "a code was waiting, whosever it was: {answer}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request", []), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code", []), 0);
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], false);
}

#[tokio::test]
async fn a_join_code_waits_through_a_change_of_address_and_goes_out_once() {
    let mut scene = scene(true, true, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = browser(&scene.router, "203.0.113.43");
    register_to_join(&mut nina, "nina@nwco.dev", &code).await;
    assert_eq!(login(&mut nina, "nina@nwco.dev", "long enough").await, StatusCode::OK);
    let id = user_id(&scene.app, "nina@nwco.dev");

    // She mistyped the address: the right one gets a new link, and the code still waits.
    nina.patch("/api/me", json!({ "email": "nina@newco.dev", "currentPassword": "long enough" })).await;
    assert_eq!(nina.post("/api/me/confirm-address", json!({ "language": "en" })).await["sent"], true);
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["pendingJoin"], true);
    let answer = nina.post("/api/confirm-address", json!({ "token": confirmation_token(&scene.resend) })).await;
    assert_eq!(answer["joinAsked"], true);
    let requests = nina.get("/api/me/join-requests").await;
    assert_eq!(requests.as_array().unwrap().len(), 1, "{requests}");

    // Withdrawn, it stays withdrawn: the next confirmation asks nothing in her name.
    nina.delete(&format!("/api/me/join-requests/{}", requests[0]["id"])).await;
    nina.patch("/api/me", json!({ "email": "nina@new-co.dev", "currentPassword": "long enough" })).await;
    assert_eq!(nina.post("/api/me/confirm-address", json!({ "language": "en" })).await["sent"], true);
    let answer = nina.post("/api/confirm-address", json!({ "token": confirmation_token(&scene.resend) })).await;
    assert_eq!(answer, json!({ "confirmed": true, "joinAsked": false }));
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE user_id = ?1 AND decision IS NULL", [id]), 0);
    assert_eq!(requests_of(&scene.app, id), 1);
}

#[tokio::test]
async fn a_join_code_goes_with_the_account_to_whoever_takes_it_back_through_its_mail() {
    let mut scene = scene(true, true, false).await;
    let mut olga = confirmed(&scene, "198.51.100.49", "olga@otherco.dev").await;
    assert_eq!(found(&mut olga, "OtherCo").await.0, StatusCode::OK);
    let code = olga.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    // Somebody registers with Nina's address and OtherCo's code, and cannot confirm it.
    let mut squatter = browser(&scene.router, "192.0.2.49");
    register_to_join(&mut squatter, "nina@newco.dev", &code).await;
    let id = user_id(&scene.app, "nina@newco.dev");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code WHERE user_id = ?1", [id]), 1);

    // Nina takes the account back through the link to set a new password: the code is not hers,
    // and it neither goes out nor waits.
    let mut nina = browser(&scene.router, "203.0.113.49");
    register_with(&mut nina, "nina@newco.dev", "nina's own", "en").await;
    let token = link_token(&scene.resend, "/invite#");
    let (status, answer) = nina.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "nina's own" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code", []), 0);
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["pendingJoin"], false);
    assert_eq!(requests_of(&scene.app, id), 0);

    // Nor later, when she confirms another address of hers.
    nina.patch("/api/me", json!({ "email": "nina@mine.dev", "currentPassword": "nina's own" })).await;
    assert_eq!(nina.post("/api/me/confirm-address", json!({ "language": "en" })).await["sent"], true);
    let answer = nina.post("/api/confirm-address", json!({ "token": confirmation_token(&scene.resend) })).await;
    assert_eq!(answer, json!({ "confirmed": true, "joinAsked": false }));
    assert_eq!(requests_of(&scene.app, id), 0);
    assert_eq!(olga.get("/api/org/join-requests").await, json!([]));
}

#[tokio::test]
async fn a_join_code_is_not_sent_once_the_account_has_joined_an_organization_another_way() {
    let mut scene = scene(true, true, false).await;
    let mut olga = confirmed(&scene, "198.51.100.50", "olga@otherco.dev").await;
    assert_eq!(found(&mut olga, "OtherCo").await.0, StatusCode::OK);
    let code = olga.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    // Nina registers with OtherCo's code and, before confirming, accepts a mailed invitation.
    let mut nina = browser(&scene.router, "203.0.113.50");
    register_to_join(&mut nina, "nina@newco.dev", &code).await;
    assert_eq!(login(&mut nina, "nina@newco.dev", "long enough").await, StatusCode::OK);
    let id = user_id(&scene.app, "nina@newco.dev");
    scene.admin.post("/api/invitations", json!({ "name": "Nina", "email": "nina@newco.dev", "orgRole": "member", "language": "en" })).await;
    let token = link_token(&scene.resend, "/invite#");
    let (status, answer) = nina.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(nina.get("/api/bootstrap").await["org"]["id"], 1);

    // Months later, a member, she confirms a new address: nothing asks OtherCo in her name.
    nina.patch("/api/me", json!({ "email": "nina@mine.dev", "currentPassword": "long enough" })).await;
    assert_eq!(nina.post("/api/me/confirm-address", json!({ "language": "en" })).await["sent"], true);
    let answer = nina.post("/api/confirm-address", json!({ "token": confirmation_token(&scene.resend) })).await;
    assert_eq!(answer, json!({ "confirmed": true, "joinAsked": false }));
    assert_eq!(requests_of(&scene.app, id), 0);
    assert_eq!(olga.get("/api/org/join-requests").await, json!([]));
}

#[tokio::test]
async fn without_mail_a_join_link_registers_and_asks_to_join_at_once() {
    let mut scene = scene(true, false, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    let logged = count(&scene.app, "SELECT count(*) FROM org_audit", []);
    let mut nina = browser(&scene.router, "203.0.113.44");
    let (status, answer) = register_to_join(&mut nina, "nina@newco.dev", &format!("https://hub.example/join#{code}")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(nina.cookie.is_some(), "signed in at once, as without a code");
    let mut keys: Vec<&String> = answer.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["csrf", "user"], "{answer}");
    let id = user_id(&scene.app, "nina@newco.dev");

    let boot = nina.get("/api/bootstrap").await;
    assert!(boot["user"].is_null() && boot["org"].is_null(), "still in no organization: {boot}");
    assert_eq!(boot["lobby"]["pendingJoin"], false);
    assert_eq!(boot["lobby"]["joinRequests"].as_array().unwrap().len(), 1, "{boot}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_member WHERE user_id = ?1", [id]), 0);
    assert_eq!(nina.send(Method::GET, "/api/projects", None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code", []), 0);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_audit", []), logged, "asking is not in the audit log, as when asked by hand");

    // A code nobody has: the same answer, and no request.
    let mut olaf = browser(&scene.router, "203.0.113.44");
    let (status, _) = register_to_join(&mut olaf, "olaf@newco.dev", "no-such-code").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(requests_of(&scene.app, user_id(&scene.app, "olaf@newco.dev")), 0);
}

#[tokio::test]
async fn the_form_that_adds_people_knows_whether_its_owner_types_a_password() {
    let mut scene = scene(true, true, false).await;
    let mut nina = confirmed(&scene, "203.0.113.45", "nina@newco.dev").await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);
    assert_eq!(nina.get("/api/invitations/ready").await, json!({ "ready": true, "invitesOnly": true }));
    assert_eq!(scene.admin.get("/api/invitations/ready").await, json!({ "ready": true, "invitesOnly": false }), "the instance's own organization");

    // The administrator, made an owner of NewCo, still types a password there.
    let admin_id = scene.admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [admin_id])?)).unwrap();
    let code = nina.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    scene.admin.post("/api/org/join", json!({ "code": code })).await;
    let request = nina.get("/api/org/join-requests").await[0]["id"].clone();
    nina.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;
    nina.patch(&format!("/api/users/{admin_id}"), json!({ "orgRole": "owner" })).await;
    let newco = nina.get("/api/bootstrap").await["org"]["id"].clone();
    scene.admin.post("/api/session/org", json!({ "orgId": newco })).await;
    assert_eq!(scene.admin.get("/api/bootstrap").await["org"]["id"], newco);
    assert_eq!(scene.admin.get("/api/invitations/ready").await, json!({ "ready": true, "invitesOnly": false }), "an administrator owning NewCo");
    let (status, answer) = scene.admin.send(Method::POST, "/api/users", Some(json!({ "name": "Bo", "email": "bo@newco.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["id"].is_i64(), "an account, not an invitation: {answer}");

    let quiet = self::scene(true, false, false).await;
    let mut olaf = newcomer(&quiet.router, "203.0.113.46", "olaf@newco.dev").await;
    assert_eq!(found(&mut olaf, "QuietCo").await.0, StatusCode::OK);
    assert_eq!(olaf.get("/api/invitations/ready").await, json!({ "ready": false, "invitesOnly": false }), "without mail its owner types one");
}

#[tokio::test]
async fn founding_ones_own_instead_withdraws_the_requests_that_wait() {
    let mut scene = scene(true, false, false).await;
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    // Olaf founds his own besides: what he asked for still waits.
    let mut olaf = newcomer(&scene.router, "203.0.113.47", "olaf@newco.dev").await;
    olaf.post("/api/org/join", json!({ "code": code })).await;
    assert_eq!(found(&mut olaf, "OlafCo").await.0, StatusCode::OK);
    assert_eq!(olaf.get("/api/me/join-requests").await.as_array().unwrap().len(), 1);

    // Nina founds hers instead: her request is withdrawn, and the owners' word of it goes.
    let mut nina = newcomer(&scene.router, "203.0.113.47", "nina@newco.dev").await;
    let id = user_id(&scene.app, "nina@newco.dev");
    nina.post("/api/org/join", json!({ "code": code })).await;
    assert_eq!(count(&scene.app, "SELECT count(*) FROM notification WHERE kind = 'join_request' AND actor_id = ?1", [id]), 1);
    let logged = count(&scene.app, "SELECT count(*) FROM org_audit", []);
    let (status, answer) = nina.send(Method::POST, "/api/orgs", Some(json!({ "name": "NinaCo", "withdrawRequests": true }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // The founding is the one entry it writes (TEAM-63): a person withdrawing their own request is
    // not in the log, as when they withdraw it by hand.
    let org = answer["organization"]["id"].as_i64().unwrap();
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_audit", []), logged + 1);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_audit WHERE org_id = ?1 AND kind = 'org.founded' AND actor_id = ?2", [org, id]), 1);
    assert_eq!(nina.get("/api/me/join-requests").await, json!([]));
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_join_request WHERE user_id = ?1 AND decision = 'withdrawn'", [id]), 1);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM notification WHERE kind = 'join_request' AND actor_id = ?1", [id]), 0);

    // A founding that fails withdraws nothing: one refused after its name passed,
    let (status, answer) = olaf.send(Method::POST, "/api/orgs", Some(json!({ "name": "Second", "withdrawRequests": true }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(olaf.get("/api/me/join-requests").await.as_array().unwrap().len(), 1);
    // and one whose name is refused.
    let mut ola = newcomer(&scene.router, "203.0.113.48", "ola@newco.dev").await;
    ola.post("/api/org/join", json!({ "code": code })).await;
    let (status, _) = ola.send(Method::POST, "/api/orgs", Some(json!({ "name": "", "withdrawRequests": true }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(ola.get("/api/me/join-requests").await.as_array().unwrap().len(), 1);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM org_audit", []), logged + 1, "a founding that fails writes nothing to any log");
}

#[tokio::test]
async fn without_mail_a_registration_that_could_not_send_its_request_yet_still_signs_in_and_keeps_the_code() {
    let scene = scene(true, false, false).await;
    let mut admin = scene.admin.clone();
    let code = admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    // The database refuses what sending the request does first, once the account is made.
    write(&scene.app, "CREATE TRIGGER refuse_forgetting BEFORE DELETE ON signup_join_code BEGIN SELECT RAISE(ABORT, 'disk trouble'); END", []);

    let mut nina = browser(&scene.router, "203.0.113.70");
    let (status, body) = register_to_join(&mut nina, "nina@newco.dev", &code).await;
    assert_eq!(status, StatusCode::OK, "the account and its session are made, so the answer is a success: {body}");
    assert!(nina.cookie.is_some(), "and signs in, as without mail it always does");
    let id = user_id(&scene.app, "nina@newco.dev");
    still_in_the_lobby(&scene.app, &mut nina, id).await;
    assert_eq!(requests_of(&scene.app, id), 0, "no request went out");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM signup_join_code WHERE user_id = ?1", [id]), 1, "the code stays kept for a later try");
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["pendingJoin"], true);

    // The lobby still asks with a code typed by hand.
    write(&scene.app, "DROP TRIGGER refuse_forgetting", []);
    let (status, body) = nina.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(requests_of(&scene.app, id), 1);
}
