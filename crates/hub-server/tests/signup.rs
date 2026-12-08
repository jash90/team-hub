//! Signing up (TEAM-64): an account somebody registers for themselves belongs to no organization
//! until it founds one, as its owner, or asks to join one and an owner says yes. Until then its
//! session reaches nothing of any organization. While the instance sends mail, the address is
//! confirmed through a mailed link before the account founds or joins anything, and registering
//! tells nobody whether an address has an account.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::resend::Resend;
use common::Client;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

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
    client.send(Method::POST, "/api/register", Some(json!({ "name": "Nina Newcomer", "email": email, "password": "long enough" }))).await
}

/// A newcomer who registered from `address` on an instance without mail, signed in.
async fn newcomer(router: &axum::Router, address: &str, email: &str) -> Client {
    let mut client = browser(router, address);
    let (status, body) = register(&mut client, email).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(client.cookie.is_some(), "without mail the account is signed in at once");

    client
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
    let text = resend.last()["text"].as_str().expect("a text").to_string();
    let link = text.split_whitespace().find(|word| word.contains("/confirm#")).expect("a link to confirm the address");

    link.rsplit_once('#').unwrap().1.to_string()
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
    ("GET", "/api/m/wiki/spaces"),
    ("GET", "/api/m/agents/runs"),
    ("GET", "/api/m/github/settings"),
    ("GET", "/api/m/jira/settings"),
    ("GET", "/api/m/confluence/settings"),
    ("GET", "/api/m/timeline/projects/WEB"),
    ("GET", "/api/m/reports/projects/WEB/burndown"),
    ("GET", "/api/m/e2e/projects/WEB"),
    ("POST", "/api/issues"),
    ("POST", "/api/me/tokens"),
    ("POST", "/api/session/org"),
    ("POST", "/api/org/leave"),
    ("POST", "/api/notifications/read"),
    ("POST", "/api/users"),
    ("PATCH", "/api/org"),
];

#[tokio::test]
async fn a_new_account_belongs_to_no_organization_and_signs_in_to_none() {
    let scene = scene(true, false, false).await;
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

    // Organization 1 is as it was.
    let users = scene.admin.get("/api/users").await;
    assert!(users.as_array().unwrap().iter().all(|user| user["id"] != id), "the founder is none of organization 1's people");
    assert_eq!(scene.admin.get("/api/bootstrap").await["org"]["id"], 1);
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
async fn nobody_founds_an_organization_while_the_instance_takes_no_new_accounts() {
    let mut scene = scene(false, false, false).await;

    let (status, answer) = found(&mut scene.admin, "Shadow company").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"]["code"], "founding_closed");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM organization", []), 1);
}

#[tokio::test]
async fn an_api_token_founds_nothing() {
    let mut scene = scene(true, false, false).await;
    let token = scene.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client::new(scene.router.clone());
    script.bearer = Some(token);

    assert_eq!(found(&mut script, "Scripted").await.0, StatusCode::FORBIDDEN);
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

    nina.patch("/api/me", json!({ "email": "nina@elsewhere.dev", "currentPassword": "long enough" })).await;
    let (status, _) = nina.send(Method::POST, "/api/confirm-address", Some(json!({ "token": token }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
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

    let waiting = scene.admin.get("/api/org/join-requests").await;
    let request = waiting.as_array().unwrap().iter().find(|request| request["userId"] == id).expect("the request").clone();
    scene.admin.post(&format!("/api/org/join-requests/{}/approve", request["id"]), json!({})).await;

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
    let taken = register(&mut impostor, "MARTA@newco.dev").await;
    assert_eq!(taken, new, "the same answer whether the address had an account or not");
    assert!(impostor.cookie.is_none() && fresh.cookie.is_none());

    let mail = scene.resend.last();
    assert_eq!(mail["to"], json!(["marta@newco.dev"]));
    assert!(!mail["text"].as_str().unwrap().contains("/confirm#"), "no link that confirms anything: {mail}");
    assert!(mail["text"].as_str().unwrap().contains("https://hub.example/login"), "{mail}");
    assert_eq!(scene.resend.count(), 2, "one mail to each address");

    // Nothing of the account changed, and no second one was made.
    assert_eq!(count(&scene.app, "SELECT count(*) FROM user WHERE email = 'marta@newco.dev'", []), 1);
    assert_eq!(count(&scene.app, "SELECT id FROM user WHERE email = 'marta@newco.dev'", []), member_id);
    let (status, _) = impostor.send(Method::POST, "/api/login", Some(json!({ "email": "marta@newco.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "Marta's own password still works");
    assert_eq!(impostor.get("/api/bootstrap").await["org"]["id"], 1, "and she is where she was");
}

#[tokio::test]
async fn people_already_in_organizations_sign_in_as_before_and_who_left_signs_in_nowhere() {
    let mut scene = scene(true, false, false).await;
    let (_, rita_id) = scene.admin.member("Rita Member", "rita@one.dev").await;

    let mut admin = Client::new(scene.router.clone());
    admin.post("/api/login", json!({ "email": "admin@example.com", "password": "correct horse" })).await;
    let boot = admin.get("/api/bootstrap").await;
    assert_eq!((boot["org"]["id"].clone(), boot["user"]["orgRole"].clone(), boot["lobby"].clone()), (json!(1), json!("owner"), Value::Null));

    // Removed from her only organization, Rita is no newcomer: she signs in nowhere.
    scene.admin.delete(&format!("/api/users/{rita_id}/membership")).await;
    let (status, _) = Client::new(scene.router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": "rita@one.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1", [rita_id]), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_hears_by_mail_that_their_request_was_declined() {
    let mut scene = scene(true, true, false).await;
    let postman = hub_app::services::outbox::Postman::new(&scene.app, chrono::Utc::now);
    let code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    let mut nina = browser(&scene.router, "203.0.113.13");
    register(&mut nina, "nina@newco.dev").await;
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
    assert!(scene.resend.last()["text"].as_str().unwrap().contains("declined"));
}
