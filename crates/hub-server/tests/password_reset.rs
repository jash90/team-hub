//! Asking for a new password on the sign-in page (TEAM-171): the answer is the same whoever the
//! address belongs to, and the mailbox alone learns more. Somebody who can sign in gets a link that
//! works for 24 hours and once; an account nobody signs in to gets a letter that says so.

mod common;

use std::io::Read;
use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use common::resend::Resend;
use common::{other_org, Client};
use http_body_util::BodyExt;
use hub_app::services::invitations::{self, forgotten_password};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An instance behind a proxy that names the caller's address in `X-Real-IP`, with registration on,
/// set up by its administrator (signed in as `admin`, owner of organization 1). It sends mail once
/// `connect` has set that up.
struct Scene {
    app: App,
    router: axum::Router,
    admin: Client,
}

async fn scene(resend_url: String) -> Scene {
    let directory = std::env::temp_dir().join(format!("team-hub-reset-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config {
        resend_url,
        base_url: "https://hub.example/".to_string(),
        client_ip_header: Some("x-real-ip".to_string()),
        registration: true,
        ..Config::for_tests(directory)
    };
    let app = App::new(config, modules()).unwrap();
    let router = build_router(app.clone());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;

    Scene { app, router, admin }
}

async fn connect(admin: &mut Client) {
    let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!(saved["ready"], true, "{saved}");
}

async fn scene_with_mail() -> (Scene, Arc<Resend>) {
    let (resend, url) = Resend::start();
    let mut scene = scene(url).await;
    connect(&mut scene.admin).await;

    (scene, resend)
}

fn browser(router: &axum::Router, address: &str) -> Client {
    let mut client = Client::new(router.clone());
    client.headers.push(("x-real-ip".to_string(), address.to_string()));

    client
}

/// The whole answer to asking for a new password: its status, headers and the bytes of its body.
type Answer = (StatusCode, HeaderMap, Vec<u8>);

async fn ask_as(router: &axum::Router, address: &str, email: &str, cookie: Option<&str>) -> Answer {
    let mut request =
        Request::builder().method(Method::POST).uri("/api/password-reset").header(header::CONTENT_TYPE, "application/json").header("x-real-ip", address);

    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }

    let body = Body::from(json!({ "email": email, "language": "en" }).to_string());
    let response = router.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();

    (parts.status, parts.headers, body.collect().await.unwrap().to_bytes().to_vec())
}

async fn ask(router: &axum::Router, address: &str, email: &str) -> Answer {
    ask_as(router, address, email, None).await
}

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).expect("a count")
}

fn write(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).expect("a write");
}

/// How many links to set a new password the account of `email` has.
fn links(app: &App, email: &str) -> i64 {
    count(app, "SELECT count(*) FROM password_link p JOIN user u ON u.id = p.user_id WHERE u.email = ?1", [email])
}

/// Waits until `done` holds, for 15 seconds at most: the mail goes out after the answer.
async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }

        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    panic!("{what} did not happen within 15 seconds");
}

fn text(mail: &Value) -> &str {
    mail["text"].as_str().expect("a text")
}

/// The token of the link in the last mail.
fn link_token(resend: &Resend) -> String {
    let mail = resend.last();

    text(&mail).split("https://hub.example/invite#").nth(1).unwrap_or_else(|| panic!("a link in {mail}")).lines().next().unwrap().to_string()
}

async fn login(router: &axum::Router, email: &str, password: &str) -> StatusCode {
    Client::new(router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": email, "password": password }))).await.0
}

async fn offer(router: &axum::Router, token: &str) -> (StatusCode, Value) {
    Client::new(router.clone()).send(Method::POST, "/api/invitations/offer", Some(json!({ "token": token }))).await
}

async fn accept(client: &mut Client, token: &str, password: &str) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": password }))).await
}

/// A newcomer who registered from `address`, signed in to no organization.
async fn newcomer(scene: &Scene, address: &str, email: &str) -> Client {
    let mut client = browser(&scene.router, address);
    client.post("/api/register", json!({ "name": "Nina Newcomer", "email": email, "password": "long enough", "language": "en" })).await;
    client.post("/api/login", json!({ "email": email, "password": "long enough" })).await;

    client
}

/// Somebody of organization 1 whose account has no password, as an import leaves them.
fn passwordless(app: &App, email: &str) {
    write(app, "INSERT INTO user (email, name, role, active, color, created_at) VALUES (?1, 'Zofia Import', 'member', 1, '#fff', '2026-01-01')", [email]);
    write(app, "INSERT INTO org_member (org_id, user_id, active, created_at) SELECT 1, id, 1, '2026-01-01' FROM user WHERE email = ?1", [email]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mailed_link_sets_a_new_password_once_and_ends_every_session_and_token() {
    let (mut scene, resend) = scene_with_mail().await;
    let (mut anna, _) = scene.admin.member("Anna Nowak", "anna@hub.dev").await;
    let api_token = anna.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();

    let mut guest = browser(&scene.router, "203.0.113.1");
    guest.post("/api/password-reset", json!({ "email": " ANNA@hub.dev ", "language": "pl" })).await;
    eventually("the link", || links(&scene.app, "anna@hub.dev") == 1).await;

    let mail = resend.last();
    assert_eq!((resend.count(), &mail["to"], &mail["subject"]), (1, &json!(["anna@hub.dev"]), &json!("Ustaw nowe hasło do TeamHub")));
    assert!(text(&mail).contains("Ktoś, zapewne Ty, poprosił o nowe hasło"), "{mail}");
    assert!(text(&mail).contains("tokeny API przestaną działać"), "{mail}");
    assert_eq!(login(&scene.router, "anna@hub.dev", "long enough").await, StatusCode::OK, "until the link is used, nothing changes");

    let token = link_token(&resend);
    let (status, offered) = offer(&scene.router, &token).await;
    assert_eq!((status, &offered["kind"], &offered["email"]), (StatusCode::OK, &json!("password"), &json!("anna@hub.dev")));
    let (status, answer) = accept(&mut guest, &token, "a new password").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(guest.get("/api/bootstrap").await["user"]["email"], "anna@hub.dev", "signed in with it");

    let mut runner = Client { bearer: Some(api_token), ..Client::new(scene.router.clone()) };
    assert_eq!(runner.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(anna.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&scene.router, "anna@hub.dev", "long enough").await, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&scene.router, "anna@hub.dev", "a new password").await, StatusCode::OK);
    assert_eq!(accept(&mut guest, &token, "once more").await.0, StatusCode::NOT_FOUND, "a link works once");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_is_the_same_to_the_byte_whoever_the_address_belongs_to() {
    let (mut scene, resend) = scene_with_mail().await;
    scene.admin.member("Marta Member", "marta@hub.dev").await;
    newcomer(&scene, "203.0.113.2", "nina@newco.dev").await;
    passwordless(&scene.app, "zofia@hub.dev");
    let (_, rita_id) = scene.admin.member("Rita Gone", "rita@hub.dev").await;
    scene.admin.delete(&format!("/api/users/{rita_id}/membership")).await;
    scene.admin.member("Sue Suspended", "sue@hub.dev").await;
    scene.admin.post("/api/admin/accounts/suspend", json!({ "email": "sue@hub.dev", "reason": "Spam" })).await;
    let before = resend.count();

    let unknown = ask(&scene.router, "203.0.113.3", "nobody@hub.dev").await;
    assert_eq!(unknown.0, StatusCode::OK);

    for email in ["marta@hub.dev", "nina@newco.dev", "zofia@hub.dev", "rita@hub.dev", "sue@hub.dev", "nobody@example.com"] {
        assert_eq!(ask(&scene.router, "203.0.113.3", email).await, unknown, "{email}");
    }

    // Five mailboxes hear of it; the two addresses nobody has, or reads, do not.
    eventually("five mails", || resend.count() == before + 5).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_does_not_wait_for_the_mail() {
    // Takes a connection and never answers, for as long as it is there.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut scene = scene(format!("http://{}", silent.local_addr().unwrap())).await;
    connect(&mut scene.admin).await;
    scene.admin.member("Anna Nowak", "anna@hub.dev").await;

    let answer = tokio::time::timeout(Duration::from_secs(5), ask(&scene.router, "203.0.113.4", "anna@hub.dev")).await;
    assert_eq!(answer.expect("an answer while the mail is still on its way").0, StatusCode::OK);

    // The mail was on its way all the same.
    let (mut stream, _) = silent.accept().unwrap();
    assert!(stream.read(&mut [0; 16]).unwrap() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_nobody_signs_in_to_gets_a_letter_without_a_link() {
    let (mut scene, resend) = scene_with_mail().await;
    passwordless(&scene.app, "zofia@hub.dev");
    let (_, rita_id) = scene.admin.member("Rita Gone", "rita@hub.dev").await;
    scene.admin.delete(&format!("/api/users/{rita_id}/membership")).await;
    let (_, sam_id) = scene.admin.member("Sam Off", "sam@hub.dev").await;
    scene.admin.patch(&format!("/api/users/{sam_id}"), json!({ "active": false })).await;

    for email in ["zofia@hub.dev", "rita@hub.dev", "sam@hub.dev"] {
        let before = resend.count();
        forgotten_password(&scene.app, email, "en").unwrap();
        let mail = resend.last();
        assert_eq!((resend.count(), &mail["to"]), (before + 1, &json!([email])));
        assert!(text(&mail).contains("a new password would not help") && text(&mail).contains("ask an owner of your organization for an invitation"), "{mail}");
        assert!(!text(&mail).contains("/invite#"), "no link that sets a password: {mail}");
        assert_eq!(links(&scene.app, email), 0);
    }

    forgotten_password(&scene.app, "zofia@hub.dev", "pl").unwrap();
    assert!(text(&resend.last()).contains("nowe hasło nic by nie dało"), "{}", resend.last());

    // Nothing is known about one address, and nobody reads the other.
    scene.admin.member("Ex Ample", "ex@example.com").await;
    let before = resend.count();
    forgotten_password(&scene.app, "nobody@hub.dev", "en").unwrap();
    forgotten_password(&scene.app, "ex@example.com", "en").unwrap();
    assert_eq!((resend.count(), links(&scene.app, "ex@example.com")), (before, 0));
}

/// The mailbox of a suspended account (TEAM-181) alone learns that it is suspended, and not why.
/// Registering with the address again is answered as any registration and changes nothing either.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_account_gets_a_letter_that_says_so_and_no_link() {
    let (mut scene, resend) = scene_with_mail().await;
    let (_, sue_id) = scene.admin.member("Sue Suspended", "sue@hub.dev").await;
    newcomer(&scene, "203.0.113.20", "nina@newco.dev").await;
    let nina_id = count(&scene.app, "SELECT id FROM user WHERE email = 'nina@newco.dev'", []);

    for (email, id) in [("sue@hub.dev", sue_id), ("nina@newco.dev", nina_id)] {
        // Another organization's invitation waits, which would not let them in.
        write(
            &scene.app,
            "INSERT INTO invitation (org_id, user_id, token_hash, email, sent_at, expires_at, mailed) VALUES (1, ?1, ?2, ?2, '2026-12-01', '2999-01-01', 1)",
            (id, email),
        );
        scene.admin.post("/api/admin/accounts/suspend", json!({ "email": email, "reason": "Invitations to strangers" })).await;

        for (language, says, writes) in [("en", "suspended the account with it", "write to the administrator"), ("pl", "zawiesił konto z tym adresem", "napisz do administratora")] {
            forgotten_password(&scene.app, email, language).unwrap();
            let mail = resend.last();
            assert_eq!(mail["to"], json!([email]));
            assert!(text(&mail).contains(says) && text(&mail).contains(writes) && text(&mail).contains("https://hub.example/login"), "{mail}");
            for untold in ["/invite#", "Invitations to strangers", "invitation to the organization", "zaproszenie do organizacji"] {
                assert!(!text(&mail).contains(untold), "{untold}: {mail}");
            }
            assert_eq!(links(&scene.app, email), 0);
        }

        let mut guest = browser(&scene.router, "203.0.113.21");
        let answer = |email: &str| json!({ "name": "Anybody", "email": email, "password": "long enough", "language": "en" });
        let again = guest.send(Method::POST, "/api/register", Some(answer(email))).await;
        assert_eq!(again, guest.send(Method::POST, "/api/register", Some(answer(&format!("new-{email}")))).await);
        assert_eq!(count(&scene.app, "SELECT active FROM user WHERE email = ?1", [email]), 0);
        assert_eq!((links(&scene.app, email), login(&scene.router, email, "long enough").await), (0, StatusCode::UNAUTHORIZED));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_that_waits_at_the_address_is_named_and_still_lets_the_person_in() {
    let (mut scene, resend) = scene_with_mail().await;
    let organization = scene.admin.get("/api/bootstrap").await["org"]["name"].as_str().unwrap().to_string();

    // A new address, somebody who left, and an import's account invited at an address it does not have yet.
    scene.admin.post("/api/invitations", json!({ "name": "Gus Guest", "email": "gus@corp.dev", "language": "en" })).await;
    let gus = link_token(&resend);
    let (_, rita_id) = scene.admin.member("Rita Gone", "rita@hub.dev").await;
    scene.admin.delete(&format!("/api/users/{rita_id}/membership")).await;
    scene.admin.post("/api/invitations", json!({ "name": "Rita", "email": "rita@hub.dev", "language": "en" })).await;
    let rita = link_token(&resend);
    passwordless(&scene.app, "jira-1@imported.invalid");
    let zofia_id = count(&scene.app, "SELECT id FROM user WHERE email = 'jira-1@imported.invalid'", []);
    scene.admin.post(&format!("/api/users/{zofia_id}/invitation"), json!({ "email": "zofia@hub.dev", "language": "en" })).await;
    let zofia = link_token(&resend);

    for (email, token) in [("gus@corp.dev", gus), ("rita@hub.dev", rita), ("zofia@hub.dev", zofia)] {
        let before = resend.count();
        forgotten_password(&scene.app, email, "en").unwrap();
        let mail = resend.last();
        assert_eq!((resend.count(), &mail["to"]), (before + 1, &json!([email])));
        assert!(text(&mail).contains(&format!("An invitation to the organization \u{201c}{organization}\u{201d} is waiting for you")), "{mail}");
        assert!(!text(&mail).contains("/invite#"), "the invitation's own link does it: {mail}");
        assert_eq!(count(&scene.app, "SELECT count(*) FROM password_link", []), 0);

        let mut person = Client::new(scene.router.clone());
        let (status, answer) = accept(&mut person, &token, "their own one").await;
        assert_eq!(status, StatusCode::OK, "{email}: {answer}");
        assert_eq!(person.get("/api/bootstrap").await["org"]["id"], 1);
    }

    // One that has expired is no way in any more.
    scene.admin.post("/api/invitations", json!({ "name": "Late Guest", "email": "late@corp.dev", "language": "en" })).await;
    write(&scene.app, "UPDATE invitation SET expires_at = '2000-01-01T00:00:00.000Z' WHERE email = 'late@corp.dev'", []);
    forgotten_password(&scene.app, "late@corp.dev", "en").unwrap();
    assert!(text(&resend.last()).contains("ask an owner of your organization for an invitation"), "{}", resend.last());
}

/// A new password puts nobody into an organization they have not said yes to: leaving it again would
/// make them a former member, who signs in nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_with_an_invitation_sets_a_new_password_and_still_answers_it_themselves() {
    let (mut scene, resend) = scene_with_mail().await;
    let organization = scene.admin.get("/api/bootstrap").await["org"]["name"].as_str().unwrap().to_string();
    let named = format!("An invitation to the organization \u{201c}{organization}\u{201d} is waiting for you. To accept it, open the link in the message with it");
    let mut before = newcomer(&scene, "203.0.113.5", "nina@newco.dev").await;
    scene.admin.post("/api/invitations", json!({ "name": "Nina", "email": "nina@newco.dev", "language": "en" })).await;
    let invitation = link_token(&resend);

    // Each letter with a link to set a new password names the organization: the lobby does not.
    let mut nina = browser(&scene.router, "203.0.113.5");
    nina.post("/api/register", json!({ "name": "Nina", "email": "nina@newco.dev", "password": "long enough", "language": "en" })).await;
    assert!(text(&resend.last()).contains(&named), "registering again: {}", resend.last());
    forgotten_password(&scene.app, "nina@newco.dev", "pl").unwrap();
    assert!(text(&resend.last()).contains(&format!("Czeka na Ciebie zaproszenie do organizacji „{organization}”")), "{}", resend.last());
    forgotten_password(&scene.app, "nina@newco.dev", "en").unwrap();
    assert!(text(&resend.last()).contains(&named), "{}", resend.last());

    let (status, answer) = accept(&mut nina, &link_token(&resend), "a new password").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let boot = nina.get("/api/bootstrap").await;
    assert!(boot["org"].is_null(), "{boot}");
    assert_eq!(boot["lobby"]["needsConfirmation"], false, "the link has proven the address");
    assert!(before.get("/api/bootstrap").await["lobby"].is_null(), "signed out where she was signed in");

    let (status, answer) = nina.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": invitation }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(nina.get("/api/bootstrap").await["org"]["id"], 1);
}

/// An invitation the letter names is one its reader can answer by its link, and not elsewhere: a
/// member finds theirs in their profile, and one for another account does not work for this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_letter_with_a_link_names_an_invitation_to_a_newcomers_own_account_alone() {
    let (mut scene, resend) = scene_with_mail().await;
    let (mut olga, _) = other_org(&scene.app, &mut scene.admin, "Olga Other", "olga@other.dev").await;
    scene.admin.member("Marta Member", "marta@hub.dev").await;
    olga.post("/api/invitations", json!({ "name": "Marta", "email": "marta@hub.dev", "language": "en" })).await;
    // An import's account is invited at an address somebody then registers with.
    passwordless(&scene.app, "jira-2@imported.invalid");
    let imported = count(&scene.app, "SELECT id FROM user WHERE email = 'jira-2@imported.invalid'", []);
    scene.admin.post(&format!("/api/users/{imported}/invitation"), json!({ "email": "nina@newco.dev", "language": "en" })).await;
    newcomer(&scene, "203.0.113.10", "nina@newco.dev").await;

    for email in ["marta@hub.dev", "nina@newco.dev"] {
        forgotten_password(&scene.app, email, "en").unwrap();
        let mail = resend.last();
        assert_eq!((&mail["to"], links(&scene.app, email)), (&json!([email]), 1));
        assert!(!text(&mail).contains("is waiting for you"), "{mail}");
    }
}

/// Of an invitation that went out by no letter the person may have no link, and somebody in no
/// organization has no profile to find it in: the link to set a new password lets them in, once mail
/// goes out as well as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_whose_invitation_went_out_by_no_letter_joins_with_the_new_password() {
    let (resend, url) = Resend::start();
    let mut scene = scene(url).await;
    let (mut olga, _) = other_org(&scene.app, &mut scene.admin, "Olga Other", "olga@other.dev").await;

    // Nina is added before the instance sends mail; the letter to Omar is refused.
    newcomer(&scene, "203.0.113.11", "nina@newco.dev").await;
    let added = scene.admin.post("/api/users", json!({ "name": "Nina", "email": "nina@newco.dev", "password": "typed by the owner" })).await;
    assert!(added["id"].is_null() && added["link"].is_string(), "an invitation, whose link the owner was handed: {added}");
    connect(&mut scene.admin).await;
    newcomer(&scene, "203.0.113.12", "omar@newco.dev").await;
    olga.post("/api/invitations", json!({ "name": "Omar", "email": "omar@newco.dev", "language": "en" })).await;
    resend.answer(403, json!({ "message": "The hub.dev domain is not verified" }));
    scene.admin.post("/api/users", json!({ "name": "Omar", "email": "omar@newco.dev", "password": "typed by the owner" })).await;
    assert_eq!(count(&scene.app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND mailed = 0", []), 2);

    for (email, waiting) in [("nina@newco.dev", json!([])), ("omar@newco.dev", json!([2]))] {
        forgotten_password(&scene.app, email, "en").unwrap();
        let mut person = Client::new(scene.router.clone());
        let (status, answer) = accept(&mut person, &link_token(&resend), "a new password").await;
        assert_eq!(status, StatusCode::OK, "{email}: {answer}");
        assert_eq!(person.get("/api/bootstrap").await["org"]["id"], 1, "{email}");
        // The older one, which was mailed, still waits for an answer.
        let received = person.get("/api/me/invitations").await;
        assert_eq!(received.as_array().unwrap().iter().map(|invitation| invitation["orgId"].clone()).collect::<Value>(), waiting, "{received}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_link_works_for_a_day_and_the_others_for_a_week() {
    let (mut scene, resend) = scene_with_mail().await;
    let (_, anna_id) = scene.admin.member("Anna Nowak", "anna@hub.dev").await;
    let hours = |app: &App| {
        let (sent, expires): (String, String) =
            app.read(|connection| Ok(connection.query_row("SELECT sent_at, expires_at FROM password_link", [], |row| Ok((row.get(0)?, row.get(1)?)))?)).unwrap();
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();

        (at(&expires) - at(&sent)).num_hours()
    };

    scene.admin.post(&format!("/api/users/{anna_id}/password-link"), json!({ "language": "en" })).await;
    assert_eq!(hours(&scene.app), 7 * 24, "sent by an owner");
    assert!(text(&resend.last()).contains("sends you a link to set a new password"), "{}", resend.last());
    invitations::password_link_for_operator(&scene.app, "anna@hub.dev").unwrap();
    assert_eq!(hours(&scene.app), 7 * 24, "printed by whoever runs the server");

    forgotten_password(&scene.app, "anna@hub.dev", "en").unwrap();
    assert_eq!(hours(&scene.app), 24);
    let token = link_token(&resend);
    assert_eq!(offer(&scene.router, &token).await.0, StatusCode::OK);
    write(&scene.app, "UPDATE password_link SET expires_at = ?1", [(chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)]);
    assert_eq!(offer(&scene.router, &token).await.0, StatusCode::NOT_FOUND);
    assert_eq!(accept(&mut Client::new(scene.router.clone()), &token, "a new password").await.0, StatusCode::NOT_FOUND);
    assert_eq!(login(&scene.router, "anna@hub.dev", "long enough").await, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn asking_again_replaces_the_link_until_the_mailbox_has_had_its_share() {
    let (mut scene, resend) = scene_with_mail().await;
    scene.admin.member("Anna Nowak", "anna@hub.dev").await;

    forgotten_password(&scene.app, "anna@hub.dev", "en").unwrap();
    let first = link_token(&resend);
    forgotten_password(&scene.app, "anna@hub.dev", "en").unwrap();
    let second = link_token(&resend);
    assert_eq!(offer(&scene.router, &first).await.0, StatusCode::NOT_FOUND);
    assert_eq!(offer(&scene.router, &second).await.0, StatusCode::OK);

    // Resend refuses the third for good: the link that did go out keeps working.
    resend.answer(403, json!({ "message": "The hub.dev domain is not verified" }));
    assert!(forgotten_password(&scene.app, "anna@hub.dev", "en").is_err());
    assert_eq!(offer(&scene.router, &second).await.0, StatusCode::OK);

    // Over the limit of three an hour nothing goes out, whoever asks, and nothing is replaced.
    let sent = resend.count();
    forgotten_password(&scene.app, "anna@hub.dev", "en").unwrap();
    assert_eq!(resend.count(), sent);
    assert_eq!(offer(&scene.router, &second).await.0, StatusCode::OK);
    assert_eq!(ask(&scene.router, "203.0.113.6", "anna@hub.dev").await, ask(&scene.router, "203.0.113.6", "nobody@hub.dev").await);
}

/// Registering with a member's address brings them no link, so it must not be a way to keep them
/// from getting one.
#[tokio::test(flavor = "multi_thread")]
async fn registering_with_an_address_uses_up_none_of_its_new_passwords() {
    let (mut scene, resend) = scene_with_mail().await;
    scene.admin.member("Anna Nowak", "anna@hub.dev").await;

    for n in 0..5 {
        let mut stranger = browser(&scene.router, &format!("198.51.100.{n}"));
        stranger.post("/api/register", json!({ "name": "Impostor", "email": "anna@hub.dev", "password": "impostor password", "language": "en" })).await;
    }
    assert_eq!(resend.count(), 3, "registering has sent its share");
    assert!(text(&resend.last()).contains("https://hub.example/forgot"), "which leads here: {}", resend.last());

    for sent in 4..=6 {
        forgotten_password(&scene.app, "anna@hub.dev", "en").unwrap();
        assert_eq!(resend.count(), sent);
        assert_eq!(offer(&scene.router, &link_token(&resend)).await.0, StatusCode::OK);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_caller_asks_ten_times_an_hour_whether_or_not_the_addresses_have_accounts() {
    let (mut scene, _resend) = scene_with_mail().await;
    scene.admin.member("Anna Nowak", "anna@hub.dev").await;

    for n in 0..10 {
        assert_eq!(ask(&scene.router, "203.0.113.7", &format!("nobody{n}@hub.dev")).await.0, StatusCode::OK);
    }

    let refused = ask(&scene.router, "203.0.113.7", "nobody@hub.dev").await;
    assert_eq!(refused.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(serde_json::from_slice::<Value>(&refused.2).unwrap()["error"]["code"], "too_many_links");
    assert_eq!(ask(&scene.router, "203.0.113.7", "anna@hub.dev").await, refused, "the same for an address that has one");
    assert_eq!(ask(&scene.router, "198.51.100.7", "anna@hub.dev").await.0, StatusCode::OK, "another caller is counted on their own");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_mail_the_page_is_told_and_nothing_is_kept() {
    let (_resend, url) = Resend::start();
    let mut scene = scene(url).await;
    scene.admin.member("Anna Nowak", "anna@hub.dev").await;
    let mut visitor = Client::new(scene.router.clone());
    assert_eq!(visitor.get("/api/bootstrap").await["mailReady"], false);

    let refused = ask(&scene.router, "203.0.113.8", "anna@hub.dev").await;
    assert_eq!(refused.0, StatusCode::CONFLICT);
    assert_eq!(serde_json::from_slice::<Value>(&refused.2).unwrap()["error"]["code"], "no_mail");
    assert_eq!(ask(&scene.router, "203.0.113.8", "nobody@hub.dev").await, refused);
    assert_eq!(links(&scene.app, "anna@hub.dev"), 0);

    connect(&mut scene.admin).await;
    assert_eq!(visitor.get("/api/bootstrap").await["mailReady"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_whose_session_has_ended_asks_like_any_other_and_a_typo_is_refused() {
    let (scene, _resend) = scene_with_mail().await;

    let answer = ask_as(&scene.router, "203.0.113.9", "nobody@hub.dev", Some("th_session=ended")).await;
    assert_eq!(answer, ask(&scene.router, "203.0.113.9", "nobody@hub.dev").await);
    assert_eq!(answer.0, StatusCode::OK);
    assert_eq!(ask(&scene.router, "203.0.113.9", "anna at hub").await.0, StatusCode::BAD_REQUEST);
}
