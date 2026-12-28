//! An organization that lets its members in only through its identity provider (TEAM-220, `sso::required`): what it
//! takes to switch that on, that a member's password then opens no session there by whichever way they come, how they
//! get in through the provider instead, and who keeps the password.

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::company::{message, Browser, Hub, EVERYTHING, SSO};
use common::identity::{identify, let_in};
use common::oidc::{CLIENT_ID, CLIENT_SECRET, SUBJECT};
use common::{join_org, Client};
use http_body_util::BodyExt;
use hub_app::auth::digest;
use hub_app::services::limits::answer_registration;
use hub_app::services::org_deletion;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

const OLGA: &str = "olga@other.example";
const PASSWORD: &str = "long enough";
const START: &str = "/api/sso/required";
const BLOCKED: &str = "Your organization lets its members in only with a company account. Sign in with it in the browser";
const UNTESTED: &str = "Test the sign-in first: people can use it once a test has gone through";

/// Olga lets the members of organization 2 in only through its provider.
async fn require(hub: &mut Hub) {
    let settings = hub.olga.patch(SSO, json!({ "required": true, "currentPassword": PASSWORD })).await;
    assert_eq!(settings["required"], json!(true));
}

/// `answer` says that the password of `email` is right and opens nothing in organization 2.
fn blocked(answer: (StatusCode, Value), email: &str, case: &str) {
    let expected = json!({ "code": "sso_required", "message": BLOCKED, "about": { "email": email, "organizations": [{ "id": 2, "name": "Other company" }] } });
    assert_eq!(answer, (StatusCode::FORBIDDEN, json!({ "error": expected })), "{case}");
}

async fn login(hub: &Hub, email: &str, password: &str) -> (StatusCode, Value, Client) {
    let mut client = Client::new(hub.router.clone());
    let (status, answer) = client.send(Method::POST, "/api/login", Some(json!({ "email": email, "password": password }))).await;

    (status, answer, client)
}

/// `email` signs in with their password and comes into organization `org_id`.
async fn comes_into(hub: &Hub, email: &str, org_id: i64) -> Client {
    let (status, answer, mut client) = login(hub, email, PASSWORD).await;
    assert_eq!(status, StatusCode::OK, "{email}: {answer}");
    assert_eq!(client.get("/api/bootstrap").await["org"]["id"], json!(org_id), "{email}");

    client
}

fn asking(email: &str) -> Value {
    json!({ "email": email, "password": PASSWORD, "orgId": 2 })
}

/// `browser` goes to the provider with the password of `email` and is about to come back.
async fn trip(hub: &Hub, browser: &mut Browser, email: &str) -> String {
    let answer = browser.ok(Method::POST, START, Some(asking(email))).await;

    hub.provider.consent(answer["url"].as_str().unwrap())
}

/// Where the whole trip ends.
async fn arrives(hub: &Hub, browser: &mut Browser, email: &str) -> String {
    let back = trip(hub, browser, email).await;

    browser.landing(&back).await
}

/// Who came into organization 2 with a password although it asks for its own sign-in.
fn by_password(hub: &Hub) -> String {
    hub.text("SELECT group_concat(target_label || ' by ' || actor_name, ';') FROM (SELECT * FROM org_audit WHERE org_id = 2 AND kind = 'member.password_used' ORDER BY id)")
}

/// An invitation of `user_id` into organization 2, answered with the link "a link".
fn invite(hub: &Hub, user_id: i64, email: &str, role: &str) {
    hub.exec(&format!(
        "INSERT INTO invitation (org_id, user_id, token_hash, email, name, role, sent_at, expires_at, mailed, invited_by)
         VALUES (2, {user_id}, '{}', '{email}', 'Somebody', '{role}', '2026-01-01', '2999-01-01', 1, {})",
        digest("a link"),
        hub.olga_id,
    ));
}

async fn is_signed_out(client: &mut Client) -> bool {
    client.get("/api/bootstrap").await["user"].is_null() && client.refused(Method::GET, "/api/projects", None).await == StatusCode::UNAUTHORIZED
}

// ---- The switch ----

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_switches_it_on_with_their_password_once_it_was_tested() {
    let mut hub = Hub::start().await;
    let (mut mia, _) = hub.member("Mia Member", "mia@acme.example", true).await;
    let token = hub.olga.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(hub.router.clone()) };
    let mut inside = let_in(&hub.app, &hub.router, 2, hub.olga_id).await;
    let on = json!({ "required": true, "currentPassword": PASSWORD });

    // Neither a member, a token of the owner's, nor the owner as the provider lets them in.
    for client in [&mut mia, &mut script, &mut inside] {
        assert_eq!(client.refused(Method::PATCH, SSO, Some(on.clone())).await, StatusCode::FORBIDDEN);
    }

    for (body, status, says) in [
        (json!({ "required": true }), StatusCode::FORBIDDEN, "The current password is not right"),
        (json!({ "required": true, "currentPassword": "another one" }), StatusCode::FORBIDDEN, "The current password is not right"),
        (json!({ "required": true, "enabled": false, "currentPassword": PASSWORD }), StatusCode::CONFLICT, "Let your organization’s people sign in there first"),
    ] {
        let (refused, answer) = hub.olga.send(Method::PATCH, SSO, Some(body)).await;
        assert_eq!((refused, message(&answer)), (status, says.to_string()));
    }

    // The provider as it is now has to have been tried, and to have worked the last time.
    for state in ["tested_at = NULL", "tested_at = '2026-01-01', problem = 'token'"] {
        hub.exec(&format!("UPDATE org_sso SET {state}"));
        let (refused, answer) = hub.olga.send(Method::PATCH, SSO, Some(on.clone())).await;
        assert_eq!((refused, message(&answer)), (StatusCode::CONFLICT, UNTESTED.to_string()), "{state}");
    }

    assert_eq!(hub.olga.get(SSO).await["required"], json!(false));
    hub.exec("UPDATE org_sso SET problem = NULL");
    require(&mut hub).await;
    let logged = "SELECT detail FROM org_audit WHERE org_id = 2 AND kind = 'org.sso_changed' ORDER BY id DESC LIMIT 1";
    let changes = |hub: &Hub| serde_json::from_str::<Value>(&hub.text(logged)).unwrap()["changes"].clone();
    assert_eq!(changes(&hub), json!({ "required": { "from": false, "to": true } }));

    // Another setting, a new secret of the same application and a test that fails leave it on.
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    hub.olga.put(SSO, json!({ "issuer": hub.provider.url, "clientId": CLIENT_ID, "clientSecret": "renewed" })).await;
    hub.exec("UPDATE org_sso SET problem = 'token'");
    assert_eq!(hub.olga.get(SSO).await["required"], json!(true));
    // It goes without a password, as what it asks for is less.
    assert_eq!(hub.olga.patch(SSO, json!({ "required": false })).await["required"], json!(false));
    assert_eq!(changes(&hub), json!({ "required": { "from": true, "to": false } }));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_with_the_provider_it_was_switched_on_for() {
    let mut hub = Hub::start().await;
    let entered = json!({ "issuer": hub.provider.url, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET });
    hub.member("Mia Member", "mia@acme.example", true).await;

    for (how, method, body) in [
        ("switched off", Method::PATCH, json!({ "enabled": false })),
        ("another application", Method::PUT, json!({ "issuer": hub.provider.url, "clientId": "another" })),
        ("another issuer", Method::PUT, json!({ "issuer": format!("{}/", hub.provider.url), "clientId": CLIENT_ID, "clientSecret": "new" })),
        ("removed", Method::DELETE, json!({})),
    ] {
        hub.olga.put(SSO, entered.clone()).await;
        hub.exec("UPDATE org_sso SET tested_at = '2026-01-01'");
        hub.olga.patch(SSO, json!({ "enabled": true })).await;
        require(&mut hub).await;
        assert_eq!(login(&hub, "mia@acme.example", PASSWORD).await.0, StatusCode::FORBIDDEN, "{how}");

        let (status, answer) = hub.olga.send(method, SSO, Some(body)).await;
        assert_eq!((status, &answer["required"]), (StatusCode::OK, &json!(false)), "{how}");
        assert_eq!(hub.count("SELECT coalesce(sum(required), 0) FROM org_sso"), 0, "{how}: nor does it come back with the next test");
        comes_into(&hub, "mia@acme.example", 2).await;
    }
}

// ---- Passwords ----

#[tokio::test(flavor = "multi_thread")]
async fn a_members_password_opens_nothing_there_and_every_other_organization_as_before() {
    let mut hub = Hub::start().await;
    let (mut mia, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    let (mut only, _) = hub.member("Ona Only", "ona@acme.example", true).await;
    join_org(&hub.app, 1, mia_id);
    let mut open = comes_into(&hub, "mia@acme.example", 1).await;
    let mut inside = let_in(&hub.app, &hub.router, 2, mia_id).await;
    let (mut hers, mut the_owners) = (open_stream(&mia).await, open_stream(&hub.olga).await);
    assert!(!ended(&mut hers).await);
    assert_eq!(by_password(&hub), "");

    require(&mut hub).await;
    // The sessions that were open there are nobody's now, their live streams with them.
    assert!(is_signed_out(&mut mia).await && is_signed_out(&mut only).await);
    assert!(ended(&mut hers).await);
    assert!(!ended(&mut the_owners).await);
    // What the provider let in goes on, and so does the other organization.
    assert_eq!(inside.get("/api/bootstrap").await["org"]["id"], json!(2));
    assert_eq!(open.get("/api/bootstrap").await["org"]["id"], json!(1));

    // Nor does she switch there, although it is still one of hers.
    blocked(open.send(Method::POST, "/api/session/org", Some(json!({ "orgId": 2 }))).await, "mia@acme.example", "switching");
    assert_eq!(open.get("/api/bootstrap").await["org"]["id"], json!(1));
    assert_eq!(open.get("/api/me/orgs").await.as_array().unwrap().len(), 2);
    let (status, answer) = open.send(Method::POST, "/api/session/org", Some(json!({ "orgId": 99 }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::NOT_FOUND, "Organization not found".to_string()));

    // Signing in picks the other one; with none left, only the right password is told why.
    comes_into(&hub, "mia@acme.example", 1).await;
    let (status, answer, client) = login(&hub, "ona@acme.example", PASSWORD).await;
    blocked((status, answer), "ona@acme.example", "signing in");
    assert!(client.cookie.is_none(), "{:?}", client.cookie);
    let wrong = login(&hub, "ona@acme.example", "a wrong one").await;
    let nobody = login(&hub, "nobody@acme.example", "a wrong one").await;
    assert_eq!((wrong.0, &wrong.1), (StatusCode::UNAUTHORIZED, &json!({ "error": { "code": "bad_credentials", "message": "Wrong e-mail or password" } })));
    assert_eq!((wrong.0, wrong.1), (nobody.0, nobody.1));
    assert_eq!(by_password(&hub), "", "nobody came in with one");

    // Switched off, or once she owns the organization, the sessions are hers again.
    hub.exec(&format!("UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = {mia_id}"));
    assert_eq!(mia.get("/api/bootstrap").await["org"]["id"], json!(2));
    assert!(is_signed_out(&mut only).await);
    hub.olga.patch(SSO, json!({ "required": false })).await;
    assert_eq!(only.get("/api/bootstrap").await["org"]["id"], json!(2));
}

/// The way back in when the provider no longer works; the organization reads each time it was taken.
#[tokio::test(flavor = "multi_thread")]
async fn owners_and_the_instances_administrator_keep_the_password_and_each_use_is_logged() {
    let mut hub = Hub::start().await;
    let admin_id = hub.count("SELECT id FROM user WHERE role = 'admin'");
    join_org(&hub.app, 2, admin_id);
    comes_into(&hub, OLGA, 2).await;
    require(&mut hub).await;
    assert_eq!(hub.olga.get("/api/bootstrap").await["org"]["id"], json!(2), "hers was open and stays");
    assert_eq!(by_password(&hub), "");

    comes_into(&hub, OLGA, 2).await;
    assert_eq!(by_password(&hub), "Olga Other by Olga Other");
    hub.admin.post("/api/session/org", json!({ "orgId": 2 })).await;
    assert_eq!(by_password(&hub), "Olga Other by Olga Other;Bartek Admin by Bartek Admin");
    hub.admin.post("/api/session/org", json!({ "orgId": 2 })).await;
    hub.admin.get("/api/projects").await;
    assert_eq!(by_password(&hub).split(';').count(), 2, "once for each time they came in");

    // As the provider lets her in, she used no password; without the switch nobody is written down.
    hub.signs_in(SUBJECT, OLGA);
    identify(&hub.app, 2, hub.olga_id);
    let_in(&hub.app, &hub.router, 2, hub.olga_id).await;
    hub.olga.patch(SSO, json!({ "required": false })).await;
    comes_into(&hub, OLGA, 2).await;
    assert_eq!(by_password(&hub).split(';').count(), 2);
    let entries = hub.olga.get("/api/org/audit").await;
    assert!(entries.to_string().contains("member.password_used"), "{entries}");
}

/// Nothing an organization stored before the operator switched single sign-on off locks anybody out.
#[tokio::test(flavor = "multi_thread")]
async fn while_the_instance_has_it_off_every_password_lets_in() {
    let mut hub = Hub::start().await;
    let (_, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    require(&mut hub).await;
    assert_eq!(login(&hub, "mia@acme.example", PASSWORD).await.0, StatusCode::FORBIDDEN);

    let app = App::new(Config { sso: false, ..hub.app.config.clone() }, modules()).unwrap();
    hub.router = build_router(app);
    let mut mia = comes_into(&hub, "mia@acme.example", 2).await;
    comes_into(&hub, OLGA, 2).await;
    assert_eq!(by_password(&hub), "");
    join_org(&hub.app, 1, mia_id);
    mia.post("/api/session/org", json!({ "orgId": 1 })).await;
    mia.post("/api/session/org", json!({ "orgId": 2 })).await;
    assert_eq!(hub.browser().send(Method::POST, START, Some(asking("mia@acme.example"))).await.0, StatusCode::NOT_FOUND);
}

// ---- Through the provider instead ----

#[tokio::test(flavor = "multi_thread")]
async fn whoever_has_the_password_goes_to_the_provider_and_is_connected_there() {
    let mut hub = Hub::start().await;
    // A contractor: the address is of no domain the organization has proven, and nobody has shown to read it.
    let (_, carl_id) = hub.member("Carl Contractor", "carl@contractor.example", false).await;
    join_org(&hub.app, 1, carl_id);
    require(&mut hub).await;
    hub.signs_in("carl-at-acme", "c.contractor@guests.example");

    let mut browser = hub.browser();
    let back = trip(&hub, &mut browser, "carl@contractor.example").await;
    assert!(browser.set[0].starts_with("th_sso=") && browser.set[0].contains("HttpOnly"), "{:?}", browser.set);
    assert!(!browser.is_signed_in(), "not before the provider says who it is");
    assert_eq!(hub.browser().landing(&back).await, "/sso?error=state", "another browser finishes nothing");
    assert_eq!(browser.landing(&back).await, "/");
    let mut carl = browser.person().await;
    let boot = carl.get("/api/bootstrap").await;
    assert_eq!((&boot["user"]["id"], &boot["org"]["id"]), (&json!(carl_id), &json!(2)));
    assert_eq!(carl.refused(Method::POST, "/api/session/org", Some(json!({ "orgId": 1 }))).await, StatusCode::FORBIDDEN, "the session is of that organization alone");
    assert_eq!(hub.logged(), ["member.sso_connected Carl Contractor"]);
    assert_eq!(hub.count("SELECT count(*) FROM sso_sign_in"), 0);

    // The next day it is the same, and nothing more is connected.
    assert_eq!(arrives(&hub, &mut hub.browser(), "carl@contractor.example").await, "/");
    assert_eq!(hub.logged().len(), 1);
    // Known now, an address of the organization's domain leads there without a password.
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/");
    assert_eq!(by_password(&hub), "");
}

/// The start tells nobody anything whose password is not right, and lets nobody around the sign-in they have.
#[tokio::test(flavor = "multi_thread")]
async fn it_starts_only_for_a_password_that_is_right_and_not_enough() {
    let mut hub = Hub::start().await;
    let (_, ada_id) = hub.member("Ada Member", "ada@acme.example", true).await;
    hub.elsewhere("Eve Elsewhere", "eve@acme.example").await;
    let not_asked = (StatusCode::CONFLICT, "This organization does not ask you for a company account. Sign in with your password".to_string());
    assert_eq!(hub.browser().message(Method::POST, START, Some(asking("ada@acme.example"))).await, not_asked, "the password is enough");

    require(&mut hub).await;
    let wrong = (StatusCode::UNAUTHORIZED, "Wrong e-mail or password".to_string());

    for (case, body, expected) in [
        ("a wrong password", json!({ "email": "ada@acme.example", "password": "a wrong one", "orgId": 2 }), &wrong),
        ("no account", asking("nobody@acme.example"), &wrong),
        ("an organization that does not ask for it", json!({ "email": "ada@acme.example", "password": PASSWORD, "orgId": 1 }), &not_asked),
        ("no organization at all", json!({ "email": "ada@acme.example", "password": PASSWORD, "orgId": 99 }), &not_asked),
        ("somebody of another organization", asking("eve@acme.example"), &not_asked),
        ("an owner", asking(OLGA), &not_asked),
    ] {
        let mut browser = hub.browser();
        assert_eq!(&browser.message(Method::POST, START, Some(body)).await, expected, "{case}");
        assert!(browser.cookies.is_empty(), "{case}");
    }

    // Wrong passwords count here as they do at signing in.
    for _ in 0..30 {
        hub.browser().send(Method::POST, START, Some(json!({ "email": "ada@acme.example", "password": "a wrong one", "orgId": 2 }))).await;
    }
    assert_eq!(hub.browser().send(Method::POST, START, Some(asking("ada@acme.example"))).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(login(&hub, "ada@acme.example", PASSWORD).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(hub.count("SELECT count(*) FROM sso_sign_in"), 0);
    assert_eq!(hub.count(&format!("SELECT count(*) FROM user_identity WHERE user_id = {ada_id}")), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn on_the_way_back_nobody_gets_into_an_account_that_is_not_theirs() {
    let mut hub = Hub::start().await;
    let (_, ada_id) = hub.member("Ada Member", "ada@acme.example", true).await;
    let (_, bob_id) = hub.member("Bob Member", "bob@acme.example", true).await;
    require(&mut hub).await;
    hub.signs_in("bob", "bob@acme.example");
    assert_eq!(arrives(&hub, &mut hub.browser(), "bob@acme.example").await, "/");

    // Whatever happened while she was at the provider.
    let was = hub.text(&format!("SELECT password_hash FROM user WHERE id = {ada_id}"));
    let before = hub.text(EVERYTHING);
    for (case, during, after, lands) in [
        ("the company account is Bob's", String::new(), String::new(), "/sso?error=taken"),
        (
            "her password was changed",
            format!("UPDATE user SET password_hash = 'another' WHERE id = {ada_id}"),
            format!("UPDATE user SET password_hash = '{was}' WHERE id = {ada_id}"),
            "/sso?error=state",
        ),
        (
            "an owner switched her off",
            format!("UPDATE org_member SET active = 0 WHERE user_id = {ada_id}"),
            format!("UPDATE org_member SET active = 1 WHERE user_id = {ada_id}"),
            "/sso?error=refused",
        ),
        (
            "the administrator suspended her",
            format!("UPDATE user SET active = 0 WHERE id = {ada_id}"),
            format!("UPDATE user SET active = 1 WHERE id = {ada_id}"),
            "/sso?error=refused",
        ),
        (
            "she runs the instance now",
            format!("UPDATE user SET role = 'admin' WHERE id = {ada_id}"),
            format!("UPDATE user SET role = 'member' WHERE id = {ada_id}"),
            "/sso?error=refused",
        ),
        (
            "the sign-in took too long",
            "UPDATE sso_sign_in SET created_at = '2026-01-01'".to_string(),
            String::new(),
            "/sso?error=state",
        ),
        (
            "the organization is to be deleted",
            "UPDATE organization SET delete_after = '2999-01-01' WHERE id = 2".to_string(),
            "UPDATE organization SET delete_after = NULL WHERE id = 2".to_string(),
            "/sso?error=frozen",
        ),
    ] {
        hub.signs_in(if case.contains("Bob") { "bob" } else { "ada" }, "ada@acme.example");
        let mut browser = hub.browser();
        let back = trip(&hub, &mut browser, "ada@acme.example").await;
        hub.exec(&during);
        assert_eq!(browser.landing(&back).await, lands, "{case}");
        assert!(browser.cookies.is_empty(), "{case}: {:?}", browser.cookies);
        hub.exec(&after);
        assert_eq!(hub.text(EVERYTHING), before, "{case}");
    }

    // Connected to one company account, she does not come in with another.
    hub.signs_in("ada", "ada@acme.example");
    assert_eq!(arrives(&hub, &mut hub.browser(), "ada@acme.example").await, "/");
    hub.signs_in("ada-2", "ada@acme.example");
    assert_eq!(arrives(&hub, &mut hub.browser(), "ada@acme.example").await, "/sso?error=taken");
    assert_eq!(hub.text("SELECT group_concat(user_id || subject) FROM (SELECT * FROM user_identity ORDER BY user_id)"), format!("{ada_id}ada,{bob_id}bob"));
}

// ---- Other ways in ----

#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_is_kept_and_then_asks_for_the_company_account() {
    let mut hub = Hub::start().await;
    require(&mut hub).await;

    // Somebody signed in to another organization, by the letter's link and from their profile.
    for (name, path, body) in [
        ("carl", "/api/invitations/accept", json!({ "token": "a link" })),
        ("cleo", "/api/me/invitations/2/accept", json!({})),
    ] {
        let email = format!("{name}@contractor.example");
        let id = hub.elsewhere(name, &email).await;
        invite(&hub, id, &email, "member");
        let mut person = comes_into(&hub, &email, 1).await;
        blocked(person.send(Method::POST, path, Some(body.clone())).await, &email, name);
        assert_eq!(hub.text(&format!("SELECT role || active FROM org_member WHERE org_id = 2 AND user_id = {id}")), "member1", "{name}");
        assert_eq!(hub.count("SELECT count(*) FROM invitation"), 0, "{name}");
        assert_eq!(person.get("/api/bootstrap").await["org"]["id"], json!(1), "{name}: the session stays where it was");

        hub.signs_in(name, &email);
        let mut browser = hub.browser();
        assert_eq!(arrives(&hub, &mut browser, &email).await, "/", "{name}");
        assert_eq!(browser.person().await.get("/api/bootstrap").await["org"]["id"], json!(2), "{name}");
    }

    // Somebody new sets the password that then says whose company account it is.
    hub.exec("INSERT INTO user (id, email, name, role, active, color, created_at) VALUES (50, 'nina@contractor.example', 'Nina', 'member', 1, '#fff', '2026-01-01')");
    invite(&hub, 50, "nina@contractor.example", "member");
    let mut browser = hub.browser();
    let (status, _, answer) = browser.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": "a link", "password": PASSWORD, "acceptTerms": true }))).await;
    blocked((status, answer), "nina@contractor.example", "somebody new");
    assert!(browser.cookies.is_empty(), "{:?}", browser.cookies);
    hub.signs_in("nina", "nina@contractor.example");
    assert_eq!(arrives(&hub, &mut browser, "nina@contractor.example").await, "/");

    // Invited to own it, they come in with the password they set.
    hub.exec("INSERT INTO user (id, email, name, role, active, color, created_at) VALUES (51, 'otto@contractor.example', 'Otto', 'member', 1, '#fff', '2026-01-01')");
    invite(&hub, 51, "otto@contractor.example", "owner");
    let mut browser = hub.browser();
    browser.ok(Method::POST, "/api/invitations/accept", Some(json!({ "token": "a link", "password": PASSWORD, "acceptTerms": true }))).await;
    assert_eq!(browser.person().await.get("/api/bootstrap").await["org"]["id"], json!(2));
    assert_eq!(by_password(&hub), "Otto by Otto");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_password_by_mail_is_kept_and_opens_what_is_open() {
    let mut hub = Hub::start().await;
    let (_, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    require(&mut hub).await;
    let link = |hub: &Hub, user_id: i64, email: &str| {
        hub.exec(&format!(
            "INSERT INTO password_link (user_id, token_hash, email, sent_at, expires_at) VALUES ({user_id}, '{}', '{email}', '2026-01-01', '2999-01-01')",
            digest("a link"),
        ))
    };
    let new = |password: &str| Some(json!({ "token": "a link", "password": password }));

    link(&hub, mia_id, "mia@acme.example");
    let mut client = Client::new(hub.router.clone());
    blocked(client.send(Method::POST, "/api/invitations/accept", new("the new password")).await, "mia@acme.example", "the reset");
    assert!(client.cookie.is_none());
    assert_eq!(login(&hub, "mia@acme.example", PASSWORD).await.0, StatusCode::UNAUTHORIZED, "the old one is gone");
    let (status, answer, _) = login(&hub, "mia@acme.example", "the new password").await;
    blocked((status, answer), "mia@acme.example", "the new one");

    // In another organization she is signed in at once; an owner is in this one.
    join_org(&hub.app, 1, mia_id);
    link(&hub, mia_id, "mia@acme.example");
    client.post("/api/invitations/accept", new(PASSWORD).unwrap()).await;
    assert_eq!(client.get("/api/bootstrap").await["org"]["id"], json!(1));
    let olga_id = hub.olga_id;
    link(&hub, olga_id, OLGA);
    let mut olga = Client::new(hub.router.clone());
    olga.post("/api/invitations/accept", new("the new password").unwrap()).await;
    assert_eq!(olga.get("/api/bootstrap").await["org"]["id"], json!(2));
    assert_eq!(by_password(&hub), "Olga Other by Olga Other");
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_new_who_is_let_in_by_an_owner_signs_in_there_next() {
    let mut hub = Hub::start().await;
    hub.exec(&format!(
        "INSERT INTO user (id, email, name, password_hash, email_proven, role, active, color, created_at)
         SELECT 60, 'nora@acme.example', 'Nora', password_hash, 1, 'member', 1, '#fff', '2026-01-01' FROM user WHERE id = {}",
        hub.olga_id,
    ));
    require(&mut hub).await;
    let (status, answer, mut nora) = login(&hub, "nora@acme.example", PASSWORD).await;
    assert_eq!(status, StatusCode::OK, "in no organization yet, nobody asks for anything: {answer}");
    nora.post("/api/org/join", json!({ "code": "other" })).await;
    let request = hub.olga.get("/api/org/join-requests").await[0]["id"].clone();
    hub.olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;

    // She is in, but not with the password she waited with: her session stays in no organization and says why.
    let boot = nora.get("/api/bootstrap").await;
    assert!(boot["user"].is_null() && boot["org"].is_null(), "{boot}");
    assert_eq!(boot["lobby"]["companyOnly"], json!([{ "id": 2, "name": "Other company" }]));
    let (status, answer, _) = login(&hub, "nora@acme.example", PASSWORD).await;
    blocked((status, answer), "nora@acme.example", "once she is in");
    hub.signs_in("nora", "nora@acme.example");
    assert_eq!(arrives(&hub, &mut hub.browser(), "nora@acme.example").await, "/");

    // An organization of one's own is founded and entered with the password.
    let eve_id = hub.elsewhere("Eve Elsewhere", "eve@acme.example").await;
    join_org(&hub.app, 2, eve_id);
    hub.app.db.write(|tx| answer_registration(tx, &hub.app.config, true)).unwrap();
    let mut eve = comes_into(&hub, "eve@acme.example", 1).await;
    let founded = eve.post("/api/orgs", json!({ "name": "Eve's" })).await["organization"]["id"].clone();
    assert_eq!(eve.get("/api/bootstrap").await["org"]["id"], founded);
}

/// A session whose organization is gone moves only where the password lets it.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_moved_only_where_the_password_opens() {
    for deleted in [false, true] {
        let mut hub = Hub::start().await;
        let (_, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
        let (_, ona_id) = hub.member("Ona Only", "ona@acme.example", true).await;
        hub.exec(&format!(
            "INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third', 'third', '2026-01-01'), (4, 'Fourth', 'fourth', '2026-01-01');
             UPDATE org_member SET org_id = 3 WHERE org_id = 2 AND user_id = {mia_id}; UPDATE org_member SET org_id = 3 WHERE org_id = 2 AND user_id = {ona_id};
             INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (3, {}, 'owner', 1, '2026-01-01')",
            hub.olga_id,
        ));
        require(&mut hub).await;
        // Both sit in the third organization; one has the fourth besides the one that asks for its sign-in.
        for id in [mia_id, ona_id] {
            join_org(&hub.app, 2, id);
        }
        join_org(&hub.app, 4, mia_id);
        let mut mia = comes_into(&hub, "mia@acme.example", 3).await;
        let mut ona = comes_into(&hub, "ona@acme.example", 3).await;
        hub.olga.post("/api/session/org", json!({ "orgId": 3 })).await;

        if deleted {
            hub.olga.post("/api/org/deletion", json!({ "confirm": "Third" })).await;
            org_deletion::run_due(&hub.app, chrono::Utc::now() + chrono::Duration::days(org_deletion::GRACE_DAYS + 1)).unwrap();
            assert_eq!(hub.olga.get("/api/bootstrap").await["org"]["id"], json!(2));
            assert_eq!(by_password(&hub), "Olga Other by Olga Other", "the owner's moved there, and that is on record");
        } else {
            for id in [mia_id, ona_id] {
                hub.olga.delete(&format!("/api/users/{id}/membership")).await;
            }
        }

        assert_eq!(mia.get("/api/bootstrap").await["org"]["id"], json!(4), "deleted: {deleted}");
        assert!(is_signed_out(&mut ona).await, "deleted: {deleted}");
        assert_eq!(hub.count(&format!("SELECT count(*) FROM session WHERE user_id = {ona_id} AND org_id = 3")), 0, "deleted: {deleted}");
    }
}

// ---- What goes on ----

/// API tokens, desktop apps and connected apps go on until the membership ends; new ones take the provider.
#[tokio::test(flavor = "multi_thread")]
async fn tokens_go_on_until_the_membership_ends_and_a_password_makes_no_new_ones() {
    let mut hub = Hub::start().await;
    let (mut mia, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    let token = mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(hub.router.clone()) };
    let pairing = |hub: &Hub| {
        let mut app = Client::new(hub.router.clone());

        async move { app.post("/api/desktop/pairings", json!({ "name": "Laptop", "runnerId": "desktop-1" })).await }
    };
    let approve = |asked: &Value| format!("/api/desktop/pairings/{}/approve", asked["code"].as_str().unwrap());
    let approved = pairing(&hub).await;
    mia.post(&approve(&approved), json!({})).await;

    require(&mut hub).await;
    assert_eq!(script.get("/api/bootstrap").await["org"]["id"], json!(2));
    let collected = Client::new(hub.router.clone())
        .post(&format!("/api/desktop/pairings/{}/token", approved["id"].as_str().unwrap()), json!({ "secret": approved["secret"] }))
        .await;
    let mut desktop = Client { bearer: Some(collected["token"].as_str().unwrap().to_string()), ..Client::new(hub.router.clone()) };
    desktop.get("/api/projects").await;

    // Her password says yes to no new app, whether a desktop app or one of the MCP sign-in.
    let asked = pairing(&hub).await;
    assert_eq!(mia.refused(Method::POST, &approve(&asked), Some(json!({}))).await, StatusCode::UNAUTHORIZED);
    assert_eq!(mia.refused(Method::POST, "/api/me/tokens", Some(json!({ "name": "another" }))).await, StatusCode::UNAUTHORIZED);
    assert_eq!(mia.refused(Method::POST, "/api/oauth/requests/one/approve", Some(json!({}))).await, StatusCode::UNAUTHORIZED);
    // As the provider lets her in, she does, and that one is of this organization alone.
    let mut inside = let_in(&hub.app, &hub.router, 2, mia_id).await;
    inside.post(&approve(&asked), json!({})).await;

    hub.olga.delete(&format!("/api/users/{mia_id}/membership")).await;
    for client in [&mut script, &mut desktop] {
        assert_eq!(client.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    }
}

async fn open_stream(client: &Client) -> Body {
    let request = Request::builder().uri("/api/stream").header(header::COOKIE, client.cookie.clone().unwrap()).body(Body::empty()).unwrap();
    let response = client.router.clone().oneshot(request).await.expect("the router answers");
    assert_eq!(response.status(), StatusCode::OK);

    response.into_body()
}

/// Whether the server closed the stream, rather than it only falling quiet.
async fn ended(stream: &mut Body) -> bool {
    loop {
        match tokio::time::timeout(Duration::from_millis(500), stream.frame()).await {
            Ok(Some(Ok(_))) => continue,
            Ok(_) => return true,
            Err(_) => return false,
        }
    }
}
