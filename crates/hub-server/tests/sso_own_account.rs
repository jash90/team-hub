//! Somebody whose organizations let their members in only with a company account (TEAM-220, `sso::required`) still has
//! an account of their own: with their password they get a session that acts in no organization
//! (`auth::create_account_session`), once they ask for it. What it reaches, that nothing of the company's is among it,
//! how it gets into other organizations, and what happens to it when an owner changes their mind.

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::company::{message, Hub, SSO};
use common::identity::{identify, let_in};
use common::routes::{asked, routes, METHODS};
use common::{join_org, Client};
use http_body_util::BodyExt;
use hub_app::auth::digest;
use hub_app::services::limits::answer_registration;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

const ONA: &str = "ona@acme.example";
const PASSWORD: &str = "long enough";
const CONFINED: &str = "You signed in through your organization, and that lets you into it alone. To do this, sign in with a password; if you have none, \u{201c}Forgot your password?\u{201d} sets one";

/// Organization 2 lets its members in only with a company account, and Ona is in no other.
struct Scene {
    hub: Hub,
    id: i64,
}

async fn scene() -> Scene {
    let mut hub = Hub::start().await;
    let (_, id) = hub.member("Ona Only", ONA, true).await;
    require(&mut hub, true).await;

    Scene { hub, id }
}

async fn require(hub: &mut Hub, on: bool) {
    let settings = hub.olga.patch(SSO, json!({ "required": on, "currentPassword": PASSWORD })).await;
    assert_eq!(settings["required"], json!(on));
}

/// Organization 1 lets its members in only with a company account as well.
fn require_in_the_first(hub: &Hub) {
    hub.exec("INSERT INTO org_sso (org_id, issuer, client_id, updated_at, tested_at, enabled, required) VALUES (1, 'https://login.example', 'c', '2026-01-01', '2026-01-01', 1, 1)");
}

async fn login(hub: &Hub, email: &str, password: &str, own_account: Option<bool>) -> (StatusCode, Value, Client) {
    let mut client = Client::new(hub.router.clone());
    let mut body = json!({ "email": email, "password": password });

    if let Some(own_account) = own_account {
        body["ownAccount"] = json!(own_account);
    }

    let (status, answer) = client.send(Method::POST, "/api/login", Some(body)).await;

    (status, answer, client)
}

/// Ona signed in to her own account alone.
async fn alone(hub: &Hub) -> Client {
    let (status, answer, mut client) = login(hub, ONA, PASSWORD, Some(true)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(acts_in(&mut client).await, Acts::Alone);

    client
}

#[derive(Debug, PartialEq)]
enum Acts {
    In(i64),
    /// Signed in, in no organization.
    Alone,
    SignedOut,
}

async fn acts_in(client: &mut Client) -> Acts {
    let boot = client.get("/api/bootstrap").await;

    match (boot["org"]["id"].as_i64(), boot["lobby"].is_object()) {
        (Some(org), false) => Acts::In(org),
        (None, true) => {
            assert!(boot["user"].is_null() && boot["orgs"] == json!([]) && boot["projects"] == json!([]) && boot["users"] == json!([]), "{boot}");
            Acts::Alone
        }
        (None, false) => Acts::SignedOut,
        both => panic!("{both:?}: {boot}"),
    }
}

fn is_blocked(answer: &(StatusCode, Value)) -> bool {
    answer.0 == StatusCode::FORBIDDEN && answer.1["error"]["code"] == "sso_required"
}

/// The company's door stays shut to `client`.
async fn stays_out(client: &mut Client, case: &str) {
    assert!(is_blocked(&client.send(Method::POST, "/api/session/org", Some(json!({ "orgId": 2 }))).await), "{case}");
    assert_ne!(acts_in(client).await, Acts::In(2), "{case}");
}

fn memberships(hub: &Hub, id: i64) -> String {
    hub.text(&format!("SELECT group_concat(org_id) FROM (SELECT org_id FROM org_member WHERE user_id = {id} AND active = 1 ORDER BY org_id)"))
}

/// An invitation of Ona into organization 1, answered with the link "a link".
fn invite(hub: &Hub, id: i64) {
    hub.exec(&format!(
        "INSERT INTO invitation (org_id, user_id, token_hash, email, name, role, sent_at, expires_at, mailed, invited_by)
         VALUES (1, {id}, '{}', '{ONA}', 'Ona', 'member', '2026-01-01', '2999-01-01', 1, 1)",
        digest("a link"),
    ));
}

// ---- The session ----

#[tokio::test(flavor = "multi_thread")]
async fn a_right_password_opens_ones_own_account_only_for_whoever_asks_for_it() {
    let Scene { hub, id } = scene().await;

    // Whoever sends the password alone reads what they read before, and is signed in to nothing.
    for unasked in [None, Some(false)] {
        let (status, answer, client) = login(&hub, ONA, PASSWORD, unasked).await;
        assert!(is_blocked(&(status, answer.clone())), "{answer}");
        assert!(client.cookie.is_none() && hub.count(&format!("SELECT count(*) FROM session WHERE user_id = {id} AND org_id IS NULL")) == 0);
    }

    let mut ona = alone(&hub).await;
    let lobby = ona.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!(lobby["user"]["email"], ONA);
    assert_eq!(lobby["companyOnly"], json!([{ "id": 2, "name": "Other company" }]));
    assert!(lobby.get("opens").is_none() && lobby["invitations"] == json!([]), "{lobby}");
    stays_out(&mut ona, "her own session").await;

    // A wrong password, and an address nobody has, read the same as ever.
    let wrong = login(&hub, ONA, "a wrong one", Some(true)).await;
    let nobody = login(&hub, "nobody@acme.example", "a wrong one", Some(true)).await;
    assert_eq!((wrong.0, &wrong.1["error"]["code"]), (StatusCode::UNAUTHORIZED, &json!("bad_credentials")));
    assert_eq!((wrong.0, wrong.1), (nobody.0, nobody.1));
}

/// Asking for it changes nothing where a password opens an organization, nor for whoever signs in nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_nothing_more_than_what_is_left_when_no_organization_opens() {
    let Scene { mut hub, id } = scene().await;
    for (email, password, org) in [("olga@other.example", PASSWORD, 2), ("admin@example.com", "correct horse", 1)] {
        let (_, answer, mut client) = login(&hub, email, password, Some(true)).await;
        assert_eq!(acts_in(&mut client).await, Acts::In(org), "{email}: {answer}");
    }

    join_org(&hub.app, 1, id);
    let (_, _, mut ona) = login(&hub, ONA, PASSWORD, Some(true)).await;
    assert_eq!(acts_in(&mut ona).await, Acts::In(1));
    hub.exec(&format!("DELETE FROM org_member WHERE org_id = 1 AND user_id = {id}"));

    // An organization that is not asked for its own sign-in any more, since the operator switched it off.
    let app = App::new(Config { sso: false, ..hub.app.config.clone() }, modules()).unwrap();
    let mut off = Client::new(build_router(app));
    off.post("/api/login", json!({ "email": ONA, "password": PASSWORD, "ownAccount": true })).await;
    assert_eq!(acts_in(&mut off).await, Acts::In(2));

    // Suspended by the administrator, or taken out of the only organization: nowhere, as before.
    hub.admin.post("/api/admin/accounts/suspend", json!({ "email": ONA, "reason": "Spam" })).await;
    assert_eq!(login(&hub, ONA, PASSWORD, Some(true)).await.0, StatusCode::UNAUTHORIZED);
    hub.admin.post(&format!("/api/admin/accounts/{id}/restore"), json!({})).await;
    hub.olga.delete(&format!("/api/users/{id}/membership")).await;
    assert_eq!(login(&hub, ONA, PASSWORD, Some(true)).await.0, StatusCode::UNAUTHORIZED);
}

// ---- What it reaches ----

/// The routes that answer it anything but what they answer a stranger, as the sources spell them. Everything else says
/// that it is in no organization, or is public.
const REACHED: [(&str, &str); 13] = [
    ("GET", "/api/bootstrap"),
    ("POST", "/api/confirm-address"),
    ("PATCH", "/api/me"),
    ("POST", "/api/me/confirm-address"),
    ("GET", "/api/me/deletion"),
    ("POST", "/api/me/deletion"),
    ("DELETE", "/api/me/invitations/{org_id}"),
    ("POST", "/api/me/invitations/{org_id}/accept"),
    ("GET", "/api/me/join-requests"),
    ("DELETE", "/api/me/join-requests/{id}"),
    ("POST", "/api/org/join"),
    ("POST", "/api/orgs"),
    ("POST", "/api/session/org"),
];

/// Every route there is, asked as Ona and as a stranger.
#[tokio::test(flavor = "multi_thread")]
async fn no_route_gives_it_anything_of_an_organization() {
    let Scene { hub, id } = scene().await;
    let mut stranger = Client::new(hub.router.clone());
    let (mut reached, mut closed) = (BTreeSet::new(), 0);

    for (prefix, path) in routes() {
        let asked = asked(&prefix, &path);

        for method in METHODS {
            // A session of her own for each: some of them end it.
            hub.exec(&format!(
                "INSERT OR REPLACE INTO session (id, user_id, csrf, created_at, expires_at, org_id) VALUES ('{}', {id}, 'csrf', '2026-01-01', '2999-01-01', NULL)",
                digest("alone"),
            ));
            let mut ona = Client { cookie: Some("th_session=alone".to_string()), csrf: Some("csrf".to_string()), ..Client::new(hub.router.clone()) };
            let hers = ona.send(method.clone(), &asked, Some(json!({}))).await;
            let strangers = stranger.send(method.clone(), &asked, Some(json!({}))).await;
            stranger = Client::new(hub.router.clone());

            assert!(!hers.1.to_string().contains("Olga"), "{method} {asked}: {}", hers.1);

            if hers.1["error"]["code"] == "no_organization" || (method == Method::HEAD && hers.0 == StatusCode::FORBIDDEN) {
                closed += 1;
            } else if hers != strangers {
                let method = if method == Method::HEAD { Method::GET } else { method };
                reached.insert((method.to_string(), format!("{prefix}{path}")));
            }

        }
    }

    let listed: BTreeSet<(String, String)> = REACHED.iter().map(|(method, path)| (method.to_string(), path.to_string())).collect();
    assert_eq!(reached, listed, "what a session in no organization reaches");
    assert!(closed > 300, "only {closed} calls were refused for want of an organization");
}

/// A file of the company's: its id.
async fn upload(owner: &Client, issue: &str) -> i64 {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/issues/{issue}/attachments"))
        .header(header::COOKIE, owner.cookie.clone().unwrap())
        .header("x-csrf-token", owner.csrf.clone().unwrap())
        .header("x-filename", "secret.txt")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("secret file"))
        .unwrap();
    let response = owner.router.clone().oneshot(request).await.unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    let answer: Value = serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();

    answer["id"].as_i64().or_else(|| answer["attachments"].as_array()?.last()?["id"].as_i64()).unwrap_or_else(|| panic!("{answer}"))
}

/// The side doors by name, each tried on something of the company's that is there: with her own session, and with what
/// a token, an app or a runner would need her yes for.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_the_companys_opens_through_a_side_door() {
    let Scene { mut hub, id } = scene().await;
    let key = hub.olga.post("/api/projects", json!({ "key": "OTH", "name": "Secret plans" })).await["key"].as_str().unwrap_or("OTH").to_string();
    let issue = hub.olga.post("/api/issues", json!({ "projectKey": key, "summary": "Secret summary" })).await["key"].as_str().unwrap().to_string();
    let attachment = upload(&hub.olga, &issue).await;
    hub.exec(&format!("INSERT INTO notification (user_id, org_id, kind, text, created_at) VALUES ({id}, 2, 'mention', 'Secret mention', '2026-01-01')"));
    let pairing = Client::new(hub.router.clone()).post("/api/desktop/pairings", json!({ "name": "Laptop", "runnerId": "desktop-1" })).await;
    let code = pairing["code"].as_str().unwrap();
    let mut ona = alone(&hub).await;

    for (method, path, body) in [
        (Method::GET, "/api/stream".to_string(), json!({})),
        (Method::GET, "/api/me/orgs".to_string(), json!({})),
        (Method::GET, "/api/users".to_string(), json!({})),
        (Method::GET, "/api/notifications".to_string(), json!({})),
        (Method::GET, format!("/api/projects/{key}"), json!({})),
        (Method::GET, format!("/api/issues/{issue}"), json!({})),
        (Method::GET, format!("/api/attachments/{attachment}"), json!({})),
        (Method::GET, "/api/search?q=secret".to_string(), json!({})),
        (Method::GET, "/api/me/tokens".to_string(), json!({})),
        (Method::POST, "/api/me/tokens".to_string(), json!({ "name": "a token" })),
        (Method::GET, "/api/me/keys".to_string(), json!({})),
        (Method::POST, format!("/api/desktop/pairings/{code}/approve"), json!({})),
        (Method::POST, "/api/oauth/requests/one/approve".to_string(), json!({})),
        (Method::POST, "/api/runner-credentials".to_string(), json!({ "name": "Cloud" })),
        (Method::POST, "/api/m/agents/runners/heartbeat".to_string(), json!({ "runnerId": "box", "name": "Box", "kinds": ["custom"], "version": "1" })),
        (Method::POST, "/api/m/agents/mcp".to_string(), json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })),
        (Method::DELETE, "/api/me/sso".to_string(), json!({})),
        (Method::POST, "/api/org/leave".to_string(), json!({})),
    ] {
        let (status, answer) = ona.send(method.clone(), &path, Some(body)).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::FORBIDDEN, &json!("no_organization")), "{method} {path}: {answer}");
        assert!(!answer.to_string().to_lowercase().contains("secret"), "{answer}");
    }

    // The header that says which organization a tab shows opens none either.
    ona.headers.push(("x-org".to_string(), "2".to_string()));
    assert_eq!(ona.send(Method::GET, "/api/projects", None).await.0, StatusCode::CONFLICT);
    ona.headers.clear();
    stays_out(&mut ona, "after all of them").await;
    assert_eq!(hub.count(&format!("SELECT (SELECT count(*) FROM api_token WHERE user_id = {id}) + (SELECT count(*) FROM desktop_pairing WHERE user_id = {id})")), 0);
}

// ---- One's own account ----

#[tokio::test(flavor = "multi_thread")]
async fn the_name_the_address_and_the_password_are_changed_there() {
    let Scene { hub, id } = scene().await;
    let mut ona = alone(&hub).await;
    let mut other = alone(&hub).await;

    assert_eq!(ona.patch("/api/me", json!({ "name": "Ona Own" })).await["name"], "Ona Own");
    let refused = ona.send(Method::PATCH, "/api/me", Some(json!({ "email": "ona@new.example", "currentPassword": "a wrong one" }))).await;
    assert_eq!((refused.0, message(&refused.1)), (StatusCode::FORBIDDEN, "The current password is not right".to_string()));
    // Neither a role nor the place in the organization is hers to change from here.
    for patch in [json!({ "orgRole": "owner" }), json!({ "role": "admin" }), json!({ "active": false })] {
        assert_eq!(ona.send(Method::PATCH, "/api/me", Some(patch.clone())).await.1["error"]["code"], "no_organization", "{patch}");
    }

    ona.patch("/api/me", json!({ "email": "ona@new.example", "currentPassword": PASSWORD })).await;
    assert_eq!((acts_in(&mut ona).await, acts_in(&mut other).await), (Acts::Alone, Acts::SignedOut), "her other sessions end");
    assert_eq!(hub.text(&format!("SELECT email || email_proven FROM user WHERE id = {id}")), "ona@new.example0");
    ona.patch("/api/me", json!({ "password": "a new password", "currentPassword": PASSWORD })).await;
    assert_eq!(login(&hub, "ona@new.example", PASSWORD, Some(true)).await.0, StatusCode::UNAUTHORIZED);
    let (status, answer, mut again) = login(&hub, "ona@new.example", "a new password", Some(true)).await;
    assert_eq!((status, acts_in(&mut again).await), (StatusCode::OK, Acts::Alone), "{answer}");
    stays_out(&mut again, "with the new password").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_account_is_deleted_there_with_its_password() {
    let Scene { mut hub, id } = scene().await;
    // The administrator still does it for nobody who can do it themselves.
    let (status, _) = hub.admin.send(Method::POST, "/api/admin/accounts/delete", Some(json!({ "email": ONA, "organizations": [] }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let mut ona = alone(&hub).await;

    ona.get("/api/me/deletion").await;
    let refused = ona.send(Method::POST, "/api/me/deletion", Some(json!({ "password": "a wrong one", "organizations": [] }))).await;
    assert_eq!((refused.0, memberships(&hub, id).as_str()), (StatusCode::FORBIDDEN, "2"));
    ona.post("/api/me/deletion", json!({ "password": PASSWORD, "organizations": [] })).await;
    assert_eq!(hub.count(&format!("SELECT count(*) FROM user WHERE id = {id} AND deleted_at IS NOT NULL")), 1);
    assert_eq!((memberships(&hub, id).as_str(), hub.count(&format!("SELECT count(*) FROM session WHERE user_id = {id}"))), ("", 0));
}

/// A link to set a new password keeps the password and signs in to nothing, as before; the account opens with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_password_by_mail_opens_the_account_too() {
    let Scene { hub, id } = scene().await;
    hub.exec(&format!(
        "UPDATE user SET password_hash = NULL WHERE id = {id};
         INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (2, {id}, 'https://login.example', 'ona', '2026-01-01');
         INSERT INTO password_link (user_id, token_hash, email, sent_at, expires_at) VALUES ({id}, '{}', '{ONA}', '2026-01-01', '2999-01-01')",
        digest("a reset"),
    ));
    let mut client = Client::new(hub.router.clone());
    let answer = client.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": "a reset", "password": PASSWORD }))).await;
    assert!(is_blocked(&answer) && client.cookie.is_none(), "{answer:?}");
    alone(&hub).await;
}

// ---- Into other organizations ----

/// Each way into an organization that a password opens moves the session there, and no way takes it into the company's.
#[tokio::test(flavor = "multi_thread")]
async fn it_goes_into_an_organization_a_password_opens_by_every_way_there_is() {
    for way in ["the link of an invitation", "an invitation in the list", "a request an owner accepts", "founding one"] {
        let Scene { mut hub, id } = scene().await;
        let mut ona = alone(&hub).await;
        let mut waiting = alone(&hub).await;

        match way {
            "the link of an invitation" => {
                invite(&hub, id);
                ona.post("/api/invitations/accept", json!({ "token": "a link" })).await;
            }
            "an invitation in the list" => {
                invite(&hub, id);
                let listed = ona.get("/api/bootstrap").await["lobby"]["invitations"].clone();
                assert_eq!((listed.as_array().map(Vec::len), &listed[0]["orgId"]), (Some(1), &json!(1)), "{listed}");
                ona.post("/api/me/invitations/1/accept", json!({})).await;
            }
            "a request an owner accepts" => {
                hub.exec("UPDATE organization SET join_code = 'first' WHERE id = 1");
                ona.post("/api/org/join", json!({ "code": "first" })).await;
                assert_eq!(ona.get("/api/bootstrap").await["lobby"]["joinRequests"].as_array().map(Vec::len), Some(1));
                let request = hub.admin.get("/api/org/join-requests").await[0]["id"].clone();
                hub.admin.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;
            }
            _ => {
                hub.app.db.write(|tx| answer_registration(tx, &hub.app.config, true)).unwrap();
                assert_eq!(ona.get("/api/bootstrap").await["lobby"]["canFound"], json!(true));
                ona.post("/api/orgs", json!({ "name": "Ona's" })).await;
            }
        }

        let org = if way == "founding one" { hub.count("SELECT max(id) FROM organization") } else { 1 };
        assert_eq!(acts_in(&mut ona).await, Acts::In(org), "{way}");
        assert_eq!(acts_in(&mut waiting).await, Acts::In(org), "{way}: her other browser, which waited too");
        assert_eq!(memberships(&hub, id), if org == 1 { "1,2".to_string() } else { format!("2,{org}") }, "{way}");
        assert_eq!(ona.get("/api/projects").await, json!([]), "{way}");
        stays_out(&mut ona, way).await;
        // From now on a password opens that one, with nothing asked for.
        let (_, _, mut next) = login(&hub, ONA, PASSWORD, None).await;
        assert_eq!(acts_in(&mut next).await, Acts::In(org), "{way}");
    }
}

/// Another organization that asks for its own sign-in takes her in, and her session no further.
#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_wants_a_company_account_too_takes_the_person_and_not_the_session() {
    for way in ["the link", "the list", "a request"] {
        let Scene { mut hub, id } = scene().await;
        require_in_the_first(&hub);
        let mut ona = alone(&hub).await;
        let answer = match way {
            "a request" => {
                hub.exec("UPDATE organization SET join_code = 'first' WHERE id = 1");
                ona.post("/api/org/join", json!({ "code": "first" })).await;
                let request = hub.admin.get("/api/org/join-requests").await[0]["id"].clone();
                hub.admin.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;
                None
            }
            way => {
                invite(&hub, id);
                let (path, body) = if way == "the link" { ("/api/invitations/accept", json!({ "token": "a link" })) } else { ("/api/me/invitations/1/accept", json!({})) };
                Some(ona.send(Method::POST, path, Some(body)).await)
            }
        };

        assert!(answer.as_ref().is_none_or(is_blocked), "{way}: {answer:?}");
        assert_eq!(memberships(&hub, id), "1,2", "{way}");
        assert_eq!(acts_in(&mut ona).await, Acts::Alone, "{way}");
        assert_eq!(ona.get("/api/bootstrap").await["lobby"]["companyOnly"].as_array().map(Vec::len), Some(2), "{way}");
        assert_eq!(hub.count(&format!("SELECT count(*) FROM session WHERE user_id = {id} AND org_id IS NOT NULL AND sso_org_id IS NULL AND created_at > '2026-06-01' AND org_id = 1")), 0, "{way}");
    }
}

/// Somebody let in as an owner comes in with the password they waited with, and the history says so.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_let_in_as_an_owner_comes_in_and_is_written_down() {
    let Scene { mut hub, .. } = scene().await;
    require_in_the_first(&hub);
    hub.exec("UPDATE organization SET join_code = 'first' WHERE id = 1");
    let mut ona = alone(&hub).await;
    ona.post("/api/org/join", json!({ "code": "first" })).await;
    let request = hub.admin.get("/api/org/join-requests").await[0]["id"].clone();
    hub.admin.post(&format!("/api/org/join-requests/{request}/approve"), json!({ "role": "owner" })).await;
    assert_eq!(acts_in(&mut ona).await, Acts::In(1));
    assert_eq!(hub.text("SELECT group_concat(target_label) FROM org_audit WHERE org_id = 1 AND kind = 'member.password_used'"), "Ona Only");
}

/// Whom she asked elsewhere is not the company's to read: whoever runs its provider could sign in as her.
#[tokio::test(flavor = "multi_thread")]
async fn the_answer_to_a_request_is_told_nowhere_in_the_company() {
    let Scene { mut hub, id } = scene().await;
    hub.exec("UPDATE organization SET join_code = 'first' WHERE id = 1");
    let mut ona = alone(&hub).await;
    ona.post("/api/org/join", json!({ "code": "first" })).await;
    let request = hub.admin.get("/api/org/join-requests").await[0]["id"].clone();
    hub.admin.post(&format!("/api/org/join-requests/{request}/reject"), json!({})).await;

    assert_eq!(hub.count(&format!("SELECT count(*) FROM notification WHERE user_id = {id}")), 0);
    let declined = ona.get("/api/bootstrap").await["lobby"]["declinedRequests"].clone();
    assert_eq!(declined.as_array().map(Vec::len), Some(1), "{declined}");
    let mut inside = let_in(&hub.app, &hub.router, 2, id).await;
    assert_eq!(inside.get("/api/notifications").await, json!([]));
}

// ---- An owner changes their mind ----

#[tokio::test(flavor = "multi_thread")]
async fn the_rule_switched_off_and_on_again_while_it_is_open() {
    let Scene { mut hub, id } = scene().await;
    let mut ona = alone(&hub).await;
    let mut second = alone(&hub).await;

    // Off: nothing moves by itself. The session says what opens now, and goes there when she says so.
    require(&mut hub, false).await;
    assert_eq!(acts_in(&mut ona).await, Acts::Alone);
    let lobby = ona.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!((&lobby["companyOnly"], &lobby["opens"]), (&json!([]), &json!({ "id": 2, "name": "Other company" })));
    ona.post("/api/session/org", json!({ "orgId": 2 })).await;
    assert_eq!(acts_in(&mut ona).await, Acts::In(2));
    assert_eq!(ona.send(Method::POST, "/api/session/org", Some(json!({ "orgId": 1 }))).await.0, StatusCode::NOT_FOUND, "one she is not in");

    // On again: the one that went in is nobody's, the other one is what it was.
    require(&mut hub, true).await;
    assert_eq!((acts_in(&mut ona).await, acts_in(&mut second).await), (Acts::SignedOut, Acts::Alone));
    stays_out(&mut second, "on again").await;

    // Other ways the password opens it: she owns the organization, or its provider is gone.
    hub.exec(&format!("UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = {id}"));
    assert_eq!(second.get("/api/bootstrap").await["lobby"]["opens"]["id"], json!(2));
    hub.exec(&format!("UPDATE org_member SET role = 'member' WHERE org_id = 2 AND user_id = {id}"));
    stays_out(&mut second, "a member again").await;
    hub.olga.delete(SSO).await;
    second.post("/api/session/org", json!({ "orgId": 2 })).await;
    assert_eq!(acts_in(&mut second).await, Acts::In(2));
}

/// Taken out of the organization, the person keeps the account they are signed in to; suspended, they are out.
#[tokio::test(flavor = "multi_thread")]
async fn it_ends_with_the_account_and_not_with_the_membership() {
    let Scene { mut hub, id } = scene().await;
    let mut ona = alone(&hub).await;
    hub.olga.delete(&format!("/api/users/{id}/membership")).await;
    let lobby = ona.get("/api/bootstrap").await["lobby"].clone();
    assert!(lobby["companyOnly"] == json!([]) && lobby.get("opens").is_none(), "{lobby}");
    assert_eq!(ona.send(Method::POST, "/api/session/org", Some(json!({ "orgId": 2 }))).await.0, StatusCode::NOT_FOUND);
    hub.admin.post("/api/admin/accounts/suspend", json!({ "email": ONA, "reason": "Spam" })).await;
    assert_eq!(acts_in(&mut ona).await, Acts::SignedOut);
    // One that was being opened as the suspension came is nobody's either.
    hub.exec(&format!(
        "INSERT INTO session (id, user_id, csrf, created_at, expires_at, org_id) VALUES ('{}', {id}, 'csrf', '2026-01-01', '2999-01-01', NULL)",
        digest("late"),
    ));
    let mut late = Client { cookie: Some("th_session=late".to_string()), ..Client::new(hub.router.clone()) };
    assert_eq!(acts_in(&mut late).await, Acts::SignedOut);
}

// ---- What a company session tells people to do ----

/// "Sign in with a password" is said only where that leads somewhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_company_session_sends_nobody_to_a_password_that_does_not_help() {
    const SHARED: &str = "This is the same in all your organizations, and each of them lets you in only with a company account. You can change it once an owner of one of them lets its members' passwords in again";
    const ONLY_WAY: &str = "Your company account is the only way into this organization. You can change it while an owner lets members' passwords in";
    let Scene { mut hub, id } = scene().await;
    identify(&hub.app, 2, id);
    let mut inside = let_in(&hub.app, &hub.router, 2, id).await;
    invite(&hub, id);
    let said = async |client: &mut Client, method: Method, path: &str, body: Value| {
        let (status, answer) = client.send(method, path, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");

        message(&answer)
    };

    // Her own account and the ways into others: a password does reach them (the tests above).
    for (method, path, body) in [
        (Method::PATCH, "/api/me", json!({ "password": "another one", "currentPassword": PASSWORD })),
        (Method::PATCH, "/api/me", json!({ "email": "ona@new.example", "currentPassword": PASSWORD })),
        (Method::POST, "/api/me/deletion", json!({ "password": PASSWORD, "organizations": [] })),
        (Method::POST, "/api/invitations/accept", json!({ "token": "a link" })),
        (Method::POST, "/api/me/invitations/1/accept", json!({})),
        (Method::POST, "/api/org/join", json!({ "code": "first" })),
    ] {
        assert_eq!(said(&mut inside, method, path, body).await, CONFINED, "{path}");
    }
    // Her company account: a password would not get her to the page.
    assert_eq!(said(&mut inside, Method::DELETE, "/api/me/sso", json!({})).await, ONLY_WAY);

    // What serves all her organizations, while one of them opens with a password, and while none does.
    join_org(&hub.app, 1, id);
    let shared = [
        (Method::PUT, "/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-1" })),
        (Method::PATCH, "/api/me/mail", json!({ "kinds": { "mention": "off" } })),
        (Method::POST, "/api/m/github/me/link", json!({})),
    ];
    for (method, path, body) in shared.clone() {
        assert_eq!(said(&mut inside, method, path, body).await, CONFINED, "{path}");
    }
    require_in_the_first(&hub);
    for (method, path, body) in shared {
        assert_eq!(said(&mut inside, method, path, body).await, SHARED, "{path}");
    }
    // The name serves them all too, and is changed in her own account.
    assert_eq!(said(&mut inside, Method::PATCH, "/api/me", json!({ "name": "Ona Own" })).await, CONFINED);
    alone(&hub).await.patch("/api/me", json!({ "name": "Ona Own" })).await;

    // An owner's password opens the organization, so an owner is told to use it.
    identify(&hub.app, 2, hub.olga_id);
    let mut olga = let_in(&hub.app, &hub.router, 2, hub.olga_id).await;
    assert_eq!(said(&mut olga, Method::DELETE, "/api/me/sso", json!({})).await, CONFINED);
}

/// A stream asked for with such a session is refused before anything is sent.
#[tokio::test(flavor = "multi_thread")]
async fn no_live_stream_opens_for_it() {
    let Scene { hub, .. } = scene().await;
    let ona = alone(&hub).await;
    let request = Request::builder().uri("/api/stream").header(header::COOKIE, ona.cookie.clone().unwrap()).body(Body::empty()).unwrap();
    let response = hub.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = tokio::time::timeout(Duration::from_secs(5), response.into_body().collect()).await.expect("the answer ends").unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&body).contains("no_organization"));
}
