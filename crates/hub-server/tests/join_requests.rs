//! Joining an organization with its code (TEAM-62): an owner shares the code, somebody signed in
//! asks with it, and any owner of that organization says yes or no. Trying codes tells nobody
//! which organizations exist; asking gives nothing until an owner says yes; only that
//! organization's owners hear of a request, and nothing about another organization changes.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::resend::Resend;
use common::{join_org, other_org, Client};
use hub_app::auth;
use hub_app::services::outbox::Postman;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn directory() -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-join-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

/// Organization 1 ("team-hub"), owned by the instance's administrator, with Rita as a member;
/// organization 2 ("Other company", code `other`), owned by Olga and Otto, with Mia as a member.
/// E-mail is set up.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    otto: Client,
    mia: Client,
    rita: Client,
    admin_id: i64,
    olga_id: i64,
    otto_id: i64,
    mia_id: i64,
    rita_id: i64,
    resend: Arc<Resend>,
}

async fn scene() -> Scene {
    scene_with(None).await
}

/// The same; with `client_ip_header`, the server stands behind a proxy that names the caller's
/// address in that header.
async fn scene_with(client_ip_header: Option<&str>) -> Scene {
    let (resend, url) = Resend::start();
    let config = Config {
        resend_url: url,
        base_url: "https://hub.example/".to_string(),
        client_ip_header: client_ip_header.map(str::to_string),
        ..Config::for_tests(directory())
    };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!(saved["ready"], true, "{saved}");
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.dev").await;
    let (otto, otto_id) = olga.member("Otto Owner", "otto@other.dev").await;
    olga.patch(&format!("/api/users/{otto_id}"), json!({ "orgRole": "owner" })).await;
    let (mia, mia_id) = olga.member("Mia Member", "mia@other.dev").await;
    let (rita, rita_id) = admin.member("Rita Requester", "rita@one.dev").await;
    // Everybody has confirmed their address, which asking to join takes while mail goes out
    // (TEAM-64); `signup.rs` asks with one that is not.
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1", [])?)).unwrap();

    Scene { app, admin, olga, otto, mia, rita, admin_id, olga_id, otto_id, mia_id, rita_id, resend }
}

/// A person `owner` adds, with their address confirmed, which asking to join takes while mail goes
/// out (TEAM-64).
async fn confirmed_member(app: &App, owner: &mut Client, name: &str, email: &str) -> (Client, i64) {
    let (client, id) = owner.member(name, email).await;
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [id])?)).unwrap();

    (client, id)
}

async fn ask(client: &mut Client, code: &str) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/org/join", Some(json!({ "code": code }))).await
}

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).expect("a count")
}

/// Requests of anybody to `org_id`, whatever became of them.
fn requests(app: &App, org_id: i64) -> i64 {
    count(app, "SELECT count(*) FROM org_join_request WHERE org_id = ?1", [org_id])
}

/// The notifications of `user_id`: their organization, kind and text.
fn notifications(app: &App, user_id: i64) -> Vec<(i64, String, String)> {
    app.read(|connection| {
        hub_app::db::query_all(connection, "SELECT org_id, kind, text FROM notification WHERE user_id = ?1 ORDER BY id", [user_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
    })
    .unwrap()
}

fn ids(list: &Value) -> Vec<i64> {
    list.as_array().expect("a list").iter().map(|item| item["id"].as_i64().unwrap()).collect()
}

fn member(app: &App, org_id: i64, user_id: i64) -> Option<(String, bool)> {
    app.read(|connection| {
        hub_app::db::query_one(connection, "SELECT role, active = 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_see_and_replace_the_code_and_a_replaced_one_joins_nothing() {
    let mut scene = scene().await;

    assert_eq!(scene.olga.get("/api/org/join-code").await["code"], "other");
    let first = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();
    assert_eq!(first.len(), 32, "organization 1 got a random code: {first}");
    assert_eq!(scene.mia.refused(Method::GET, "/api/org/join-code", None).await, StatusCode::FORBIDDEN, "a member does not hand out the code");
    assert_eq!(scene.mia.refused(Method::POST, "/api/org/join-code", None).await, StatusCode::FORBIDDEN);

    let fresh = scene.olga.post("/api/org/join-code", json!({})).await["code"].as_str().unwrap().to_string();
    assert_ne!(fresh, "other");
    assert_eq!(scene.otto.get("/api/org/join-code").await["code"], fresh.as_str(), "every owner sees the new code");
    assert_eq!(scene.admin.get("/api/org/join-code").await["code"], first.as_str(), "another organization keeps its own");

    let (status, body) = ask(&mut scene.rita, "other").await;
    assert_eq!((status, body), (StatusCode::OK, Value::Null));
    assert_eq!(requests(&scene.app, 2), 0, "the replaced code asks nobody");

    ask(&mut scene.rita, &format!("https://hub.example/join#{}", fresh.to_uppercase())).await;
    assert_eq!(requests(&scene.app, 2), 1, "the new one does, typed or as its link");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_asks_to_join_its_own_organization_alone() {
    let mut scene = scene().await;

    ask(&mut scene.rita, "other").await;

    assert_eq!(requests(&scene.app, 2), 1);
    assert_eq!(requests(&scene.app, 1), 0);
    let waiting = scene.olga.get("/api/org/join-requests").await;
    assert_eq!(waiting.as_array().unwrap().len(), 1, "{waiting}");
    assert_eq!(waiting[0]["userId"], scene.rita_id);
    assert_eq!(waiting[0]["name"], "Rita Requester");
    assert_eq!(waiting[0]["email"], "rita@one.dev");
    assert_eq!(scene.admin.get("/api/org/join-requests").await, json!([]), "organization 1 has nothing to answer");

    let own = scene.rita.get("/api/me/join-requests").await;
    assert_eq!(own.as_array().unwrap().len(), 1);
    assert_eq!(own[0]["organization"], "Other company");
    assert_eq!(member(&scene.app, 2, scene.rita_id), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_answers_as_a_right_one_does() {
    let mut scene = scene().await;
    let own_code = scene.admin.get("/api/org/join-code").await["code"].as_str().unwrap().to_string();

    let right = ask(&mut scene.rita, "other").await;
    let answers = [
        ask(&mut scene.rita, "not-a-code").await,
        ask(&mut scene.rita, "").await,
        // Asked again while the first one waits.
        ask(&mut scene.rita, " OTHER ").await,
        // The organization she is in already.
        ask(&mut scene.rita, &own_code).await,
    ];

    assert_eq!(right, (StatusCode::OK, Value::Null));
    for answer in answers {
        assert_eq!(answer, right, "every code gets the same answer");
    }

    assert_eq!(requests(&scene.app, 2), 1, "one request, however often she asked");
    assert_eq!(requests(&scene.app, 1), 0, "asking to join one's own organization makes nothing");
    assert_eq!(notifications(&scene.app, scene.olga_id).len(), 1, "the owners heard once");

    // Somebody switched off in an organization is still one of its people: asking does not let
    // them back in, and says so no more than any other code would.
    scene.olga.patch(&format!("/api/users/{}", scene.mia_id), json!({ "active": false })).await;
    join_org(&scene.app, 1, scene.mia_id);
    let mut mia = Client::new(scene.admin.router.clone());
    mia.post("/api/login", json!({ "email": "mia@other.dev", "password": "long enough" })).await;
    assert_eq!(ask(&mut mia, "other").await, right);
    assert_eq!(requests(&scene.app, 2), 1);
    assert_eq!(member(&scene.app, 2, scene.mia_id), Some(("member".to_string(), false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn tries_are_limited_per_account() {
    let mut scene = scene().await;

    for attempt in 0..10 {
        assert_eq!(ask(&mut scene.rita, &format!("guess-{attempt}")).await.0, StatusCode::OK);
    }

    let (status, body) = ask(&mut scene.rita, "other").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(requests(&scene.app, 2), 0, "a refused try asks nobody, even with the right code");

    // Another account is counted on its own.
    let (mut ann, _) = confirmed_member(&scene.app, &mut scene.admin, "Ann", "ann@one.dev").await;
    assert_eq!(ask(&mut ann, "other").await.0, StatusCode::OK);
    assert_eq!(requests(&scene.app, 2), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn tries_are_limited_per_address_across_accounts() {
    let mut scene = scene_with(Some("x-real-ip")).await;
    let mut people = Vec::new();

    for n in 0..4 {
        let (mut person, _) = confirmed_member(&scene.app, &mut scene.admin, &format!("Person {n}"), &format!("person{n}@one.dev")).await;
        person.headers.push(("x-real-ip".to_string(), "203.0.113.9".to_string()));
        people.push(person);
    }

    // Ten tries each from three accounts: the address's thirty.
    for person in people.iter_mut().take(3) {
        for attempt in 0..10 {
            assert_eq!(ask(person, &format!("guess-{attempt}")).await.0, StatusCode::OK);
        }
    }

    assert_eq!(ask(&mut people[3], "other").await.0, StatusCode::TOO_MANY_REQUESTS, "a fourth account from the same address is refused");

    people[3].headers = vec![("x-real-ip".to_string(), "198.51.100.7".to_string())];
    assert_eq!(ask(&mut people[3], "other").await.0, StatusCode::OK, "from another address it is not");
    assert_eq!(requests(&scene.app, 2), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_five_requests_wait_and_the_limit_comes_before_the_code() {
    let mut scene = scene().await;
    scene
        .app
        .db
        .write(|tx| {
            for org in 3..=8 {
                tx.execute(
                    "INSERT INTO organization (id, name, join_code, created_at) VALUES (?1, ?2, ?3, '2026-01-01')",
                    (org, format!("Company {org}"), format!("code-{org}")),
                )?;
            }
            Ok(())
        })
        .unwrap();

    for org in 3..=7 {
        assert_eq!(ask(&mut scene.rita, &format!("code-{org}")).await.0, StatusCode::OK);
    }

    let (status, body) = ask(&mut scene.rita, "code-8").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(ask(&mut scene.rita, "no-such-code").await.0, StatusCode::CONFLICT, "a wrong code is refused alike: the limit tells nothing about codes");
    assert_eq!(requests(&scene.app, 8), 0);

    let first = ids(&scene.rita.get("/api/me/join-requests").await)[0];
    scene.rita.delete(&format!("/api/me/join-requests/{first}")).await;
    assert_eq!(ask(&mut scene.rita, "code-8").await.0, StatusCode::OK, "a withdrawn one makes room");
    assert_eq!(requests(&scene.app, 8), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn approval_adds_the_membership_and_moves_nothing_else() {
    let mut scene = scene().await;
    let token = scene.rita.post("/api/me/tokens", json!({ "name": "ci" })).await["token"].as_str().unwrap().to_string();
    let mut machine = Client { bearer: Some(token), ..Client::new(scene.admin.router.clone()) };
    ask(&mut scene.rita, "other").await;
    let request = ids(&scene.otto.get("/api/org/join-requests").await)[0];

    // Any owner answers, not only the first.
    scene.otto.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("member".to_string(), true)));
    assert_eq!(member(&scene.app, 1, scene.rita_id), Some(("member".to_string(), true)), "her first organization stays as it was");
    let sessions = count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id != 1", [scene.rita_id]);
    assert_eq!(sessions, 0, "her sessions stay where they were");
    assert_eq!(scene.rita.get("/api/bootstrap").await["user"]["orgRole"], "member");
    assert!(ids(&machine.get("/api/users").await).contains(&scene.rita_id), "her token still works where it did");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM api_token WHERE user_id = ?1 AND org_id = 1", [scene.rita_id]), 1);

    assert_eq!(scene.olga.get("/api/org/join-requests").await, json!([]));
    assert_eq!(scene.rita.get("/api/me/join-requests").await, json!([]));
    let people = ids(&scene.olga.get("/api/users").await);
    assert!(people.contains(&scene.rita_id), "she is one of organization 2's people now: {people:?}");
    assert_eq!(scene.olga.refused(Method::POST, &format!("/api/org/join-requests/{request}/approve"), Some(json!({}))).await, StatusCode::NOT_FOUND);

    // She hears it where she asked from, organization 1.
    let told = notifications(&scene.app, scene.rita_id);
    assert_eq!(told, vec![(1, "join_answer".to_string(), "Your request to join Other company was accepted".to_string())]);
    let listed = scene.rita.get("/api/notifications").await;
    assert_eq!(listed[0]["text"], "Your request to join Other company was accepted");
    assert_eq!(listed[0]["issueKey"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_former_member_comes_back_as_a_member() {
    let mut scene = scene().await;
    join_org(&scene.app, 2, scene.rita_id);
    scene.olga.patch(&format!("/api/users/{}", scene.rita_id), json!({ "orgRole": "owner" })).await;
    scene.olga.delete(&format!("/api/users/{}/membership", scene.rita_id)).await;
    assert_eq!(member(&scene.app, 2, scene.rita_id), None);

    assert!(ids(&scene.olga.get("/api/bootstrap").await["formerUsers"]).contains(&scene.rita_id), "shown as a former member");

    ask(&mut scene.rita, "other").await;
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];
    scene.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("member".to_string(), true)), "a member again, not the owner she was");
    let former = ids(&scene.olga.get("/api/bootstrap").await["formerUsers"]);
    assert!(!former.contains(&scene.rita_id), "no longer shown as a former member: {former:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_request_grants_nothing_and_holds_the_door_for_a_while() {
    let mut scene = scene().await;
    ask(&mut scene.rita, "other").await;
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];

    scene.olga.post(&format!("/api/org/join-requests/{request}/reject"), json!({})).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), None);
    assert_eq!(scene.olga.get("/api/org/join-requests").await, json!([]));
    assert_eq!(scene.rita.get("/api/me/join-requests").await, json!([]));
    assert_eq!(
        notifications(&scene.app, scene.rita_id),
        vec![(1, "join_answer".to_string(), "Your request to join Other company was declined".to_string())]
    );
    assert_eq!(scene.otto.refused(Method::POST, &format!("/api/org/join-requests/{request}/approve"), Some(json!({}))).await, StatusCode::NOT_FOUND);

    // Asking again straight away reaches nobody: the owners said no.
    assert_eq!(ask(&mut scene.rita, "other").await, (StatusCode::OK, Value::Null));
    assert_eq!(requests(&scene.app, 2), 1);
    assert_eq!(notifications(&scene.app, scene.olga_id).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_requester_withdraws_their_own_request_and_nobody_elses() {
    let mut scene = scene().await;
    let (mut ann, _) = confirmed_member(&scene.app, &mut scene.admin, "Ann", "ann@one.dev").await;
    ask(&mut scene.rita, "other").await;
    ask(&mut ann, "other").await;
    let own = ids(&scene.rita.get("/api/me/join-requests").await);
    let anns = ids(&ann.get("/api/me/join-requests").await);

    assert_eq!(ann.refused(Method::DELETE, &format!("/api/me/join-requests/{}", own[0]), None).await, StatusCode::NOT_FOUND, "not hers to withdraw");
    scene.rita.delete(&format!("/api/me/join-requests/{}", own[0])).await;

    assert_eq!(scene.rita.get("/api/me/join-requests").await, json!([]));
    assert_eq!(ids(&scene.olga.get("/api/org/join-requests").await), anns, "Ann's still waits");
    assert_eq!(scene.rita.refused(Method::DELETE, &format!("/api/me/join-requests/{}", own[0]), None).await, StatusCode::NOT_FOUND);
    assert_eq!(scene.olga.refused(Method::POST, &format!("/api/org/join-requests/{}/approve", own[0]), Some(json!({}))).await, StatusCode::NOT_FOUND);
    assert_eq!(member(&scene.app, 2, scene.rita_id), None);

    // Withdrawn is not refused: she may ask again.
    ask(&mut scene.rita, "other").await;
    assert_eq!(scene.rita.get("/api/me/join-requests").await.as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_organizations_active_owners_hear_of_a_request() {
    let mut scene = scene().await;
    let (_, idle_id) = confirmed_member(&scene.app, &mut scene.olga, "Idle Owner", "idle@other.dev").await;
    scene.olga.patch(&format!("/api/users/{idle_id}"), json!({ "orgRole": "owner" })).await;
    scene.olga.patch(&format!("/api/users/{idle_id}"), json!({ "active": false })).await;

    ask(&mut scene.rita, "other").await;

    let told = |user_id| notifications(&scene.app, user_id);
    assert_eq!(told(scene.olga_id), vec![(2, "join_request".to_string(), "Rita Requester asks to join the organization".to_string())]);
    assert_eq!(told(scene.otto_id).len(), 1);
    assert!(told(scene.mia_id).is_empty(), "a member is not asked");
    assert!(told(idle_id).is_empty(), "an owner switched off is not asked");
    assert!(told(scene.admin_id).is_empty(), "the owner of another organization hears nothing");
    assert!(told(scene.rita_id).is_empty());

    let listed = scene.olga.get("/api/notifications").await;
    assert_eq!(listed[0]["kind"], "join_request");
    assert_eq!(listed[0]["issueKey"], Value::Null);
    assert_eq!(scene.admin.get("/api/notifications").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_are_mailed_and_the_requester_hears_the_answer_by_mail() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    let sent = |resend: &Resend| -> Vec<Value> { resend.sent.lock().unwrap().iter().map(|(_, body)| body.clone()).collect() };
    let before = scene.resend.count();

    ask(&mut scene.rita, "other").await;
    assert_eq!(scene.resend.count(), before, "nothing goes out while the request is saved");
    postman.round().unwrap();

    let mails: Vec<Value> = sent(scene.resend.as_ref())[before..].to_vec();
    let mut to: Vec<String> = mails.iter().map(|mail| mail["to"][0].as_str().unwrap().to_string()).collect();
    to.sort();
    assert_eq!(to, vec!["olga@other.dev".to_string(), "otto@other.dev".to_string()], "the owners alone");
    let text = mails[0]["text"].as_str().unwrap();
    assert!(text.contains("Rita Requester (rita@one.dev) asks to join the organization \u{201c}Other company\u{201d}"), "{text}");
    assert!(text.contains("https://hub.example/settings/organization?org=2\n"), "the organization's page, in that organization: {text}");
    assert!(mails[0]["headers"]["List-Unsubscribe"].is_null(), "nobody chooses this mail off");

    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];
    scene.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;
    postman.round().unwrap();

    let answer = scene.resend.last();
    assert_eq!(answer["to"], json!(["rita@one.dev"]));
    assert!(answer["text"].as_str().unwrap().contains("was accepted"), "{answer}");
    let total = scene.resend.count();

    // A request withdrawn before its mail went out is mailed to nobody.
    let (mut ann, _) = confirmed_member(&scene.app, &mut scene.admin, "Ann", "ann@one.dev").await;
    ask(&mut ann, "other").await;
    let anns = ids(&ann.get("/api/me/join-requests").await)[0];
    ann.delete(&format!("/api/me/join-requests/{anns}")).await;
    postman.round().unwrap();
    assert_eq!(scene.resend.count(), total);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_gives_no_access_before_it_is_approved() {
    let mut scene = scene().await;
    scene.olga.post("/api/projects", json!({ "key": "OTH", "name": "Other work" })).await;
    ask(&mut scene.rita, "other").await;

    assert_eq!(scene.rita.refused(Method::GET, "/api/projects/OTH", None).await, StatusCode::NOT_FOUND);
    assert_eq!(scene.rita.refused(Method::POST, "/api/me/invitations/2/accept", Some(json!({}))).await, StatusCode::NOT_FOUND);
    assert_eq!(member(&scene.app, 2, scene.rita_id), None);
    assert!(!ids(&scene.olga.get("/api/users").await).contains(&scene.rita_id), "not one of organization 2's people");
    let acting = scene.app.read(|connection| auth::acting_in(connection, scene.rita_id, 2)).unwrap();
    assert!(acting.is_none(), "nothing acts as her in organization 2");

    let mut again = Client::new(scene.admin.router.clone());
    again.post("/api/login", json!({ "email": "rita@one.dev", "password": "long enough" })).await;
    assert_eq!(count(&scene.app, "SELECT count(*) FROM session WHERE user_id = ?1 AND org_id = 2", [scene.rita_id]), 0, "a new session starts in her own organization");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_of_one_organization_neither_sees_nor_answers_anothers_requests() {
    let mut scene = scene().await;
    ask(&mut scene.rita, "other").await;
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];

    assert_eq!(scene.admin.get("/api/org/join-requests").await, json!([]));
    for path in [format!("/api/org/join-requests/{request}/approve"), format!("/api/org/join-requests/{request}/reject")] {
        assert_eq!(scene.admin.refused(Method::POST, &path, Some(json!({}))).await, StatusCode::NOT_FOUND, "{path}: as a missing one");
        assert_eq!(scene.mia.refused(Method::POST, &path, Some(json!({}))).await, StatusCode::FORBIDDEN, "{path}: a member answers nothing");
    }
    assert_eq!(scene.mia.refused(Method::GET, "/api/org/join-requests", None).await, StatusCode::FORBIDDEN);

    assert_eq!(ids(&scene.olga.get("/api/org/join-requests").await), vec![request], "it still waits");
    assert_eq!(member(&scene.app, 2, scene.rita_id), None);
    assert_eq!(member(&scene.app, 1, scene.rita_id), Some(("member".to_string(), true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_api_token_does_not_ask_or_withdraw() {
    let mut scene = scene().await;
    let token = scene.rita.post("/api/me/tokens", json!({ "name": "ci" })).await["token"].as_str().unwrap().to_string();
    let mut machine = Client { bearer: Some(token), ..Client::new(scene.admin.router.clone()) };

    assert_eq!(ask(&mut machine, "other").await.0, StatusCode::FORBIDDEN);
    assert_eq!(requests(&scene.app, 2), 0);

    ask(&mut scene.rita, "other").await;
    let own = ids(&machine.get("/api/me/join-requests").await);
    assert_eq!(machine.refused(Method::DELETE, &format!("/api/me/join-requests/{}", own[0]), None).await, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_an_invitation_closes_the_request_it_made_needless() {
    let mut scene = scene().await;
    ask(&mut scene.rita, "other").await;
    scene.olga.post("/api/invitations", json!({ "name": "Rita", "email": "rita@one.dev", "language": "en" })).await;
    let text = scene.resend.last()["text"].as_str().unwrap().to_string();
    let token = text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string();

    scene.rita.post("/api/invitations/accept", json!({ "token": token })).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("member".to_string(), true)));
    assert_eq!(scene.olga.get("/api/org/join-requests").await, json!([]), "nothing left to answer");
    assert_eq!(scene.rita.get("/api/me/join-requests").await, json!([]));
}

/// How many times organization `org_id`'s owners were told its requests changed.
fn told_requests_changed(app: &App, org_id: i64) -> i64 {
    count(app, "SELECT count(*) FROM event WHERE kind = 'org.join_requests' AND org_id = ?1", [org_id])
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_an_invitation_takes_back_what_the_owners_were_told_of_the_request() {
    let mut scene = scene().await;
    // What Olga was told of somebody else's request stays.
    scene.app.write(hub_app::Actor::system("test"), |tx| hub_app::services::notifications::notify_in_org(tx, scene.olga_id, 2, "join_request", "Somebody else asks")).unwrap();
    ask(&mut scene.rita, "other").await;
    assert_eq!(notifications(&scene.app, scene.otto_id).len(), 1, "the owners were told");
    scene.olga.post("/api/invitations", json!({ "name": "Rita", "email": "rita@one.dev", "language": "en" })).await;
    let text = scene.resend.last()["text"].as_str().unwrap().to_string();
    let token = text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string();
    let before = told_requests_changed(&scene.app, 2);

    scene.rita.post("/api/invitations/accept", json!({ "token": token })).await;

    assert_eq!(told_requests_changed(&scene.app, 2), before + 1, "the owners' list of requests is told it changed");
    assert_eq!(notifications(&scene.app, scene.olga_id), vec![(2, "join_request".to_string(), "Somebody else asks".to_string())], "her request is no news any more");
    assert!(notifications(&scene.app, scene.otto_id).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_an_invitation_from_the_profile_takes_back_what_the_owners_were_told_too() {
    let mut scene = scene().await;
    // Rita has shown she reads her mail, so she answers in her profile, without the link.
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [scene.rita_id])?)).unwrap();
    ask(&mut scene.rita, "other").await;
    scene.olga.post("/api/invitations", json!({ "name": "Rita", "email": "rita@one.dev", "language": "en" })).await;
    let before = told_requests_changed(&scene.app, 2);

    scene.rita.post("/api/me/invitations/2/accept", json!({})).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("member".to_string(), true)));
    assert_eq!(told_requests_changed(&scene.app, 2), before + 1);
    assert!(notifications(&scene.app, scene.olga_id).is_empty() && notifications(&scene.app, scene.otto_id).is_empty(), "nothing is left to answer");
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_an_invitation_without_a_request_tells_the_owners_nothing() {
    let mut scene = scene().await;
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [scene.rita_id])?)).unwrap();
    scene.olga.post("/api/invitations", json!({ "name": "Rita", "email": "rita@one.dev", "language": "en" })).await;
    let before = told_requests_changed(&scene.app, 2);

    scene.rita.post("/api/me/invitations/2/accept", json!({})).await;

    assert_eq!(told_requests_changed(&scene.app, 2), before, "no request was closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_mailed_only_to_whoever_still_owns_the_organization_when_it_goes() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    let before = scene.resend.count();

    ask(&mut scene.rita, "other").await;
    // Otto is no longer an owner by the time the mail goes out.
    scene.olga.patch(&format!("/api/users/{}", scene.otto_id), json!({ "orgRole": "member" })).await;
    postman.round().unwrap();

    let to: Vec<Value> = scene.resend.sent.lock().unwrap()[before..].iter().map(|(_, mail)| mail["to"].clone()).collect();
    assert_eq!(to, vec![json!(["olga@other.dev"])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_request_is_mailed_to_the_requester() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    ask(&mut scene.rita, "other").await;
    postman.round().unwrap();
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];

    scene.olga.post(&format!("/api/org/join-requests/{request}/reject"), json!({})).await;
    let before = scene.resend.count();
    postman.round().unwrap();

    assert_eq!(scene.resend.count(), before + 1);
    let answer = scene.resend.last();
    assert_eq!(answer["to"], json!(["rita@one.dev"]));
    let text = answer["text"].as_str().unwrap();
    assert!(text.contains("Your request to join the organization \u{201c}Other company\u{201d} on TeamHub was declined."), "{text}");
    assert!(text.contains("https://hub.example/settings/profile"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_week_after_a_refusal_the_person_may_ask_again() {
    let mut scene = scene().await;
    ask(&mut scene.rita, "other").await;
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];
    scene.olga.post(&format!("/api/org/join-requests/{request}/reject"), json!({})).await;
    let refused_days_ago = |days: i64| {
        let at = (Utc::now() - chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        scene.app.db.write(|tx| Ok(tx.execute("UPDATE org_join_request SET decided_at = ?1 WHERE id = ?2", (&at, request))?)).unwrap();
    };

    refused_days_ago(6);
    ask(&mut scene.rita, "other").await;
    assert_eq!(requests(&scene.app, 2), 1, "six days on, the door is still held");

    refused_days_ago(8);
    ask(&mut scene.rita, "other").await;

    assert_eq!(requests(&scene.app, 2), 2);
    assert_eq!(scene.olga.get("/api/org/join-requests").await.as_array().unwrap().len(), 1);
    assert_eq!(notifications(&scene.app, scene.olga_id).len(), 2, "the owners hear of the new request");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_is_told_in_another_organization_once_the_person_left_the_one_they_asked_from() {
    let mut scene = scene().await;
    scene
        .app
        .db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third', 'third', '2026-01-01')", [])?))
        .unwrap();
    join_org(&scene.app, 3, scene.rita_id);
    ask(&mut scene.rita, "other").await;
    scene.admin.delete(&format!("/api/users/{}/membership", scene.rita_id)).await;
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];

    scene.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;

    // Organization 3 is the one she acts in now: not 1, which she left, nor 2, which she cannot
    // switch to yet.
    assert_eq!(
        notifications(&scene.app, scene.rita_id),
        vec![(3, "join_answer".to_string(), "Your request to join Other company was accepted".to_string())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_is_told_in_the_organization_the_person_asked_from() {
    let mut scene = scene().await;
    scene
        .app
        .db
        .write(|tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third', 'third', '2026-01-01')", [])?;
            tx.execute(
                "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (3, ?1, 'member', 1, '2026-01-01')",
                [scene.rita_id],
            )?;
            // She acts in organization 3, not in 1, the first she is in.
            tx.execute("UPDATE session SET org_id = 3 WHERE user_id = ?1", [scene.rita_id])?;
            Ok(())
        })
        .unwrap();
    ask(&mut scene.rita, "other").await;
    let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];

    scene.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;

    assert_eq!(
        notifications(&scene.app, scene.rita_id),
        vec![(3, "join_answer".to_string(), "Your request to join Other company was accepted".to_string())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_request_takes_back_what_the_owners_were_told_and_asking_again_mails_nobody_twice() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    // What Olga was told of somebody else's request stays.
    scene.app.write(hub_app::Actor::system("test"), |tx| hub_app::services::notifications::notify_in_org(tx, scene.olga_id, 2, "join_request", "Somebody else asks")).unwrap();
    let before = scene.resend.count();

    ask(&mut scene.rita, "other").await;
    postman.round().unwrap();
    assert_eq!(scene.resend.count(), before + 2, "both owners are mailed");
    let own = ids(&scene.rita.get("/api/me/join-requests").await)[0];
    scene.rita.delete(&format!("/api/me/join-requests/{own}")).await;

    assert_eq!(notifications(&scene.app, scene.olga_id), vec![(2, "join_request".to_string(), "Somebody else asks".to_string())], "her request is no news any more");
    assert!(notifications(&scene.app, scene.otto_id).is_empty());

    ask(&mut scene.rita, "other").await;
    postman.round().unwrap();

    assert_eq!(ids(&scene.olga.get("/api/org/join-requests").await).len(), 1, "the new request waits");
    assert_eq!(notifications(&scene.app, scene.otto_id).len(), 1, "and is told");
    assert_eq!(scene.resend.count(), before + 2, "but the owners were mailed about her today already");

    // A day after those mails went out, her next request is mailed again.
    let again = ids(&scene.rita.get("/api/me/join-requests").await)[0];
    scene.rita.delete(&format!("/api/me/join-requests/{again}")).await;
    scene.app.write(hub_app::Actor::system("test"), |tx| Ok(tx.execute("UPDATE mail_outbox SET sent_at = '2026-01-01T00:00:00.000Z' WHERE sent_at IS NOT NULL", [])?)).unwrap();
    ask(&mut scene.rita, "other").await;
    postman.round().unwrap();
    assert_eq!(scene.resend.count(), before + 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_withdrawn_before_its_mail_went_out_does_not_silence_the_next_one() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    let before = scene.resend.count();

    ask(&mut scene.rita, "other").await;
    let own = ids(&scene.rita.get("/api/me/join-requests").await)[0];
    scene.rita.delete(&format!("/api/me/join-requests/{own}")).await;
    postman.round().unwrap();
    assert_eq!(scene.resend.count(), before, "the withdrawn request's mail does not go");

    ask(&mut scene.rita, "other").await;
    postman.round().unwrap();
    assert_eq!(scene.resend.count(), before + 2, "nobody was mailed about her, so both owners are now");
}

/// A person whose account the instance's administrator suspends (TEAM-181) is let in nowhere they had
/// asked: the owners there, to whom they are a stranger, find what a withdrawn request leaves.
#[tokio::test(flavor = "multi_thread")]
async fn suspending_an_account_withdraws_its_requests_and_the_owners_are_not_told_why() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    let before = scene.resend.count();
    let last_event = "SELECT count(*) FROM (SELECT * FROM event WHERE org_id = 2 ORDER BY id DESC LIMIT 1) WHERE kind = 'org.join_requests' AND actor_id = ?1 AND actor_label IS NULL";
    let request = waiting_request(&mut scene).await;

    scene.admin.post("/api/admin/accounts/suspend", json!({ "email": "rita@one.dev", "reason": "Spam" })).await;

    assert_eq!(scene.olga.get("/api/org/join-requests").await, json!([]));
    assert_eq!(scene.olga.refused(Method::POST, &format!("/api/org/join-requests/{request}/approve"), Some(json!({ "role": "owner" }))).await, StatusCode::NOT_FOUND);
    assert_eq!(member(&scene.app, 2, scene.rita_id), None);
    assert!(notifications(&scene.app, scene.olga_id).is_empty() && notifications(&scene.app, scene.otto_id).is_empty());
    postman.round().unwrap();
    assert_eq!(scene.resend.count(), before + 1, "no owner is mailed about it any more");
    assert_eq!(scene.resend.last()["to"], json!(["rita@one.dev"]), "she alone is mailed that she is suspended, and why");
    assert_eq!(count(&scene.app, last_event, [scene.rita_id]), 1, "said to be hers");

    // Restored, she asks again.
    scene.admin.post(&format!("/api/admin/accounts/{}/restore", scene.rita_id), json!({})).await;
    assert_eq!(scene.olga.get("/api/org/join-requests").await, json!([]));
    scene.rita.post("/api/login", json!({ "email": "rita@one.dev", "password": "long enough" })).await;
    waiting_request(&mut scene).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_made_a_member_no_longer_reads_who_asked_to_join() {
    let mut scene = scene().await;
    ask(&mut scene.rita, "other").await;
    assert_eq!(scene.otto.get("/api/bootstrap").await["unreadNotifications"], 1);

    scene.olga.patch(&format!("/api/users/{}", scene.otto_id), json!({ "orgRole": "member" })).await;

    assert_eq!(scene.otto.get("/api/notifications").await, json!([]));
    assert_eq!(scene.otto.get("/api/bootstrap").await["unreadNotifications"], 0);
    assert_eq!(scene.olga.get("/api/notifications").await.as_array().unwrap().len(), 1, "an owner still does");
}

// ---------- the owner chooses the role ----------

async fn waiting_request(scene: &mut Scene) -> i64 {
    ask(&mut scene.rita, "other").await;
    ids(&scene.olga.get("/api/org/join-requests").await)[0]
}

/// The owner who says yes chooses the role: an owner, or a member, which is what a client that
/// names none gets (an empty body, `{}` or `null`), as before there was a choice.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_who_accepts_chooses_the_role() {
    let mut scene = scene().await;
    let request = waiting_request(&mut scene).await;

    scene.otto.post(&format!("/api/org/join-requests/{request}/approve"), json!({ "role": "owner" })).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("owner".to_string(), true)));
    let role: String = scene
        .app
        .read(|connection| Ok(connection.query_row("SELECT detail FROM org_audit WHERE kind = 'join_request.approved' AND org_id = 2", [], |row| row.get(0))?))
        .unwrap();
    assert!(role.contains("\"role\":\"owner\""), "the audit says with what role: {role}");
    // As an owner she reads the requests of organization 2 now.
    assert_eq!(scene.olga.get("/api/org/join-requests").await, json!([]));

    for (index, body) in [None, Some(json!({})), Some(json!({ "role": null })), Some(json!({ "role": "member" }))].into_iter().enumerate() {
        let (mut ann, ann_id) = confirmed_member(&scene.app, &mut scene.admin, "Ann", &format!("ann{index}@one.dev")).await;
        ask(&mut ann, "other").await;
        let request = ids(&scene.olga.get("/api/org/join-requests").await)[0];
        let (status, answer) = scene.olga.send(Method::POST, &format!("/api/org/join-requests/{request}/approve"), body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body:?}: {answer}");
        assert_eq!(member(&scene.app, 2, ann_id), Some(("member".to_string(), true)), "{body:?}");
    }
}

/// A role that is neither is refused, and the request still waits.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_role_is_refused_and_the_request_still_waits() {
    let mut scene = scene().await;
    let request = waiting_request(&mut scene).await;

    for body in [json!({ "role": "admin" }), json!({ "role": "Owner" }), json!("owner")] {
        let (status, answer) = scene.olga.send(Method::POST, &format!("/api/org/join-requests/{request}/approve"), Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
    }

    assert_eq!(member(&scene.app, 2, scene.rita_id), None);
    assert_eq!(ids(&scene.olga.get("/api/org/join-requests").await), vec![request]);
    // A member of the organization chooses nothing: only an owner answers.
    assert_eq!(scene.mia.refused(Method::POST, &format!("/api/org/join-requests/{request}/approve"), Some(json!({ "role": "owner" }))).await, StatusCode::FORBIDDEN);
}

/// Somebody who left or was removed has no membership left, so they come back with the role chosen
/// now, whatever they had before.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_member_comes_back_with_the_role_chosen_now() {
    let mut scene = scene().await;
    join_org(&scene.app, 2, scene.rita_id);
    scene.olga.delete(&format!("/api/users/{}/membership", scene.rita_id)).await;
    let request = waiting_request(&mut scene).await;

    scene.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({ "role": "owner" })).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("owner".to_string(), true)), "an owner, though she was a member");
}

/// Somebody who became one of the people here while the request waited stays as they are: an owner
/// saying yes with another role changes nothing about them.
#[tokio::test(flavor = "multi_thread")]
async fn the_chosen_role_does_not_change_somebody_who_joined_meanwhile() {
    let mut scene = scene().await;
    let request = waiting_request(&mut scene).await;
    join_org(&scene.app, 2, scene.rita_id);

    scene.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({ "role": "owner" })).await;

    assert_eq!(member(&scene.app, 2, scene.rita_id), Some(("member".to_string(), true)));
    let details: String = scene
        .app
        .read(|connection| Ok(connection.query_row("SELECT detail FROM org_audit WHERE kind = 'join_request.approved' AND org_id = 2", [], |row| row.get(0))?))
        .unwrap();
    assert!(details.contains("\"role\":\"member\""), "the role she has: {details}");
}

/// Somebody whose request waits accepts an invitation instead: the owners are mailed once, that
/// they joined, and the mail about the request that had not gone out yet does not go. One that went
/// out already is followed by the news that they joined.
#[tokio::test(flavor = "multi_thread")]
async fn accepting_an_invitation_mails_the_owners_that_the_person_joined_and_not_that_they_ask() {
    let mut scene = scene().await;
    let postman = Postman::new(&scene.app, Utc::now);
    ask(&mut scene.rita, "other").await;
    scene.olga.post("/api/invitations", json!({ "name": "Rita", "email": "rita@one.dev", "language": "en" })).await;
    let text = scene.resend.last()["text"].as_str().unwrap().to_string();
    let token = text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string();
    let before = scene.resend.count();

    scene.rita.post("/api/invitations/accept", json!({ "token": token })).await;
    postman.round().unwrap();

    let mails: Vec<Value> = scene.resend.sent.lock().unwrap()[before..].iter().map(|(_, mail)| mail.clone()).collect();
    let mut to: Vec<String> = mails.iter().map(|mail| mail["to"][0].as_str().unwrap().to_string()).collect();
    to.sort();
    assert_eq!(to, ["olga@other.dev", "otto@other.dev"], "one mail to each owner");
    assert!(mails.iter().all(|mail| mail["text"].as_str().unwrap().contains("Rita Requester (rita@one.dev) accepted an invitation")), "{mails:?}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM mail_outbox WHERE kind = 'join_request' AND error = 'The request was answered or withdrawn meanwhile'", []), 2);

    // Ann's request was mailed before she accepted her invitation.
    let (mut ann, _) = confirmed_member(&scene.app, &mut scene.admin, "Ann", "ann@one.dev").await;
    ask(&mut ann, "other").await;
    postman.round().unwrap();
    scene.olga.post("/api/invitations", json!({ "name": "Ann", "email": "ann@one.dev", "language": "en" })).await;
    let text = scene.resend.last()["text"].as_str().unwrap().to_string();
    let token = text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string();
    let before = scene.resend.count();

    ann.post("/api/invitations/accept", json!({ "token": token })).await;
    postman.round().unwrap();

    let texts: Vec<String> = scene.resend.sent.lock().unwrap()[before..].iter().map(|(_, mail)| mail["text"].as_str().unwrap().to_string()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts.iter().all(|text| text.contains("Ann (ann@one.dev) accepted an invitation")), "{texts:?}");
}
