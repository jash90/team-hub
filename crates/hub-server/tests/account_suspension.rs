//! The instance's administrator suspends an account and restores it (TEAM-181, `services::accounts`).
//! Suspended, nobody acts as it: its sessions are over, its API tokens, apps and runners are refused,
//! no link lets it back in, and the work asked for in its name waits. The administrator finds it by its
//! exact address and sees who it is only when it owns an organization; the person's organizations are
//! told that it is suspended, never why, and a stranger organization learns nothing.
//!
//! Tested where the rest of it is: the mail with the reason in `suspension_mail.rs`, an app connected through OAuth in `oauth.rs`, asking for a new
//! password in `password_reset.rs`, a request to join in `join_requests.rs`, a scheduled task in `schedule.rs`, the linked GitHub account in
//! `github_link.rs`; a run of the server's agent, a test job, an import from Jira and a push to
//! Confluence with their modules (`modules/*/tests`).

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{act_in, join_org, other_org, test_app, Client};
use http_body_util::BodyExt;
use hub_app::services::invitations;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

const REASON: &str = "Invitations sent to strangers";
const SUSPENDED: &str = "The administrator of this instance suspended this account";

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

/// Organization 1 with its owner, the instance's administrator, and project WEB; organization 2,
/// "Other company", with its only owner Olga, Mia who belongs to it alone, and Kai, a member of both,
/// who acts in it.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    mia: Client,
    mia_id: i64,
    kai: Client,
}

async fn scene() -> Scene {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;
    let (mia, mia_id) = olga.member("Mia Member", "mia@other.example").await;
    let (_, kai_id) = admin.member("Kai Both", "kai@both.example").await;
    join_org(&app, 2, kai_id);
    let mut kai = signed_in(&admin, "kai@both.example").await;
    act_in(&app, kai_id, 2);
    kai.get("/api/bootstrap").await;

    Scene { app, admin, olga, mia, mia_id, kai }
}

async fn signed_in(like: &Client, email: &str) -> Client {
    let mut client = Client::new(like.router.clone());
    client.post("/api/login", json!({ "email": email, "password": "long enough" })).await;

    client
}

async fn login(like: &Client, email: &str) -> (StatusCode, Value) {
    Client::new(like.router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": email, "password": "long enough" }))).await
}

async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "machine" })).await["token"].as_str().expect("a token").to_string();

    Client { bearer: Some(token), ..Client::new(person.router.clone()) }
}

impl Scene {
    async fn suspend(&mut self, email: &str) {
        self.admin.post("/api/admin/accounts/suspend", json!({ "email": email, "reason": REASON })).await;
    }

    async fn restore(&mut self, email: &str) {
        let id = self.found(email).await["id"].clone();
        self.admin.post(&format!("/api/admin/accounts/{id}/restore"), json!({})).await;
    }

    async fn found(&mut self, email: &str) -> Value {
        self.admin.post("/api/admin/accounts/find", json!({ "email": email })).await
    }
}

fn fields(value: &Value) -> Vec<&str> {
    let mut fields: Vec<&str> = value.as_object().unwrap_or_else(|| panic!("an object: {value}")).keys().map(String::as_str).collect();
    fields.sort_unstable();

    fields
}

#[tokio::test]
async fn only_the_administrator_in_the_browser_suspends_and_neither_themselves_nor_another_administrator() {
    let mut s = scene().await;
    let mut script = with_token(&mut s.admin).await;
    let account = || Some(json!({ "email": "mia@other.example", "reason": REASON }));
    let restore = format!("/api/admin/accounts/{}/restore", s.mia_id);

    for (method, path) in [
        (Method::POST, "/api/admin/accounts/find"),
        (Method::POST, "/api/admin/accounts/suspend"),
        (Method::GET, "/api/admin/accounts/suspended"),
        (Method::POST, restore.as_str()),
    ] {
        for (who, client) in [("an owner", &mut s.olga), ("a member", &mut s.mia), ("the administrator's API token", &mut script)] {
            assert_eq!(client.refused(method.clone(), path, account()).await, StatusCode::FORBIDDEN, "{path} by {who}");
        }
    }

    for reason in ["", "   ", &"ż".repeat(501)] {
        let body = json!({ "email": "mia@other.example", "reason": reason });
        assert_eq!(s.admin.refused(Method::POST, "/api/admin/accounts/suspend", Some(body)).await, StatusCode::BAD_REQUEST, "{reason:?}");
    }

    let (_, igor_id) = s.admin.member("Igor Operator", "igor@example.com").await;
    s.admin.patch(&format!("/api/users/{igor_id}"), json!({ "role": "admin" })).await;

    for (email, status) in [
        ("admin@example.com", StatusCode::CONFLICT),
        ("igor@example.com", StatusCode::CONFLICT),
        ("nobody@other.example", StatusCode::NOT_FOUND),
        ("mia", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(s.admin.refused(Method::POST, "/api/admin/accounts/suspend", Some(json!({ "email": email, "reason": REASON }))).await, status, "{email}");
    }

    // Numbers are not a way to go through the accounts: only the address names one.
    assert_eq!(s.admin.refused(Method::POST, &format!("/api/admin/accounts/{}/suspend", s.mia_id), account()).await, StatusCode::NOT_FOUND);
    assert_eq!(s.admin.refused(Method::POST, &restore, Some(json!({}))).await, StatusCode::CONFLICT, "not suspended");
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE active = 0 OR suspended_at IS NOT NULL OR suspension_reason IS NOT NULL"), 0);

    // An address is found however it is typed. Suspended already, the reason stays the first one.
    s.suspend(" MIA@other.example ").await;
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/accounts/suspend", Some(json!({ "email": "mia@other.example", "reason": "Another" }))).await, StatusCode::CONFLICT);
    assert_eq!(s.found("mia@other.example").await["suspension"]["reason"], REASON);
    // An administrator's role taken away, they are suspended as anybody is; a suspended account is
    // not made one, by the only person who could.
    s.admin.patch(&format!("/api/users/{igor_id}"), json!({ "role": "member" })).await;
    s.suspend("igor@example.com").await;
    assert_eq!(s.admin.refused(Method::PATCH, &format!("/api/users/{igor_id}"), Some(json!({ "role": "admin" }))).await, StatusCode::CONFLICT);

    // Restored, all three are emptied.
    s.restore("mia@other.example").await;
    s.restore("igor@example.com").await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE active = 0 OR suspended_at IS NOT NULL OR suspension_reason IS NOT NULL"), 0);
}

#[tokio::test]
async fn the_administrator_sees_who_an_account_is_only_when_it_owns_an_organization() {
    let mut s = scene().await;
    exec(&s.app, "UPDATE user SET created_at = '2026-01-02T10:00:00.000Z'");

    let olga = s.found("olga@other.example").await;
    assert_eq!(fields(&olga), ["createdAt", "email", "id", "mailStopped", "name", "operator", "organizations", "owned", "terms"], "{olga}");
    assert_eq!((olga["name"].as_str(), olga["organizations"].as_i64(), olga["operator"].as_bool()), (Some("Olga Other"), Some(1), Some(false)));
    assert_eq!(olga["owned"], json!([{ "id": 2, "name": "Other company", "soleOwner": true }]));

    // Of a member, only what was typed, that the account exists, since when, and in how many it is.
    for (email, organizations) in [("mia@other.example", 1), ("kai@both.example", 2)] {
        let found = s.found(email).await;
        assert_eq!(fields(&found), ["createdAt", "email", "id", "mailStopped", "operator", "organizations", "owned", "terms"], "{found}");
        assert_eq!((found["email"].as_str(), found["createdAt"].as_str()), (Some(email), Some("2026-01-02T10:00:00.000Z")));
        assert_eq!((found["organizations"].as_i64(), found["owned"].clone()), (Some(organizations), json!([])));
    }

    // Not part of an address, nor one that nobody has.
    assert_eq!(s.found("nobody@other.example").await, Value::Null);
    assert_eq!(s.found("lga@other.example").await, Value::Null);
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/accounts/find", Some(json!({ "email": "olga@" }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(s.found("admin@example.com").await["operator"], true);

    // A second owner who can sign in keeps the organization run; one who was switched off is named to
    // nobody, as on the list of organizations.
    exec(&s.app, "UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = (SELECT id FROM user WHERE email = 'mia@other.example')");
    assert_eq!(s.found("olga@other.example").await["owned"][0]["soleOwner"], false);
    s.suspend("olga@other.example").await;
    assert_eq!(s.found("mia@other.example").await["owned"][0]["soleOwner"], true, "Olga cannot sign in");
    exec(&s.app, "UPDATE org_member SET active = 0 WHERE org_id = 2 AND user_id = (SELECT id FROM user WHERE email = 'mia@other.example')");
    assert!(s.found("mia@other.example").await.get("name").is_none());

    // The suspended ones, the last first, on the same terms: an owner by name, a member by the address
    // they were suspended by. Olga's is of an earlier day: two in one test can share a millisecond.
    exec(&s.app, "UPDATE user SET suspended_at = '2026-12-01T10:00:00.000Z' WHERE email = 'olga@other.example'");
    s.suspend("mia@other.example").await;
    let listed = s.admin.get("/api/admin/accounts/suspended").await;
    let emails: Vec<&str> = listed.as_array().unwrap().iter().map(|account| account["email"].as_str().unwrap()).collect();
    assert_eq!(emails, ["mia@other.example", "olga@other.example"], "{listed}");
    assert_eq!((listed[1]["name"].as_str(), listed[1]["suspension"]["reason"].as_str()), (Some("Olga Other"), Some(REASON)));
    assert!(listed[1]["suspension"]["suspendedAt"].is_string(), "{listed}");
    assert!(!listed.to_string().contains("Mia"), "{listed}");
}

#[tokio::test]
async fn an_administrator_whose_session_acts_in_a_suspended_organization_finds_suspends_and_restores() {
    let mut s = scene().await;
    exec(&s.app, "UPDATE user SET role = 'admin' WHERE email = 'kai@both.example'");
    s.admin.post("/api/admin/organizations/2/suspend", json!({ "reason": REASON })).await;

    let found = s.kai.post("/api/admin/accounts/find", json!({ "email": "mia@other.example" })).await;
    s.kai.post("/api/admin/accounts/suspend", json!({ "email": "mia@other.example", "reason": REASON })).await;
    s.kai.post(&format!("/api/admin/accounts/{}/restore", found["id"]), json!({})).await;
}

/// Reads what is left of a live stream: whether the server ended it, and all it said until then.
async fn rest_of(mut body: Body) -> (bool, String) {
    let mut said = String::new();

    loop {
        match tokio::time::timeout(Duration::from_millis(300), body.frame()).await {
            Ok(Some(Ok(frame))) => said.push_str(&frame.data_ref().map(|data| String::from_utf8_lossy(data).into_owned()).unwrap_or_default()),
            Ok(_) => return (true, said),
            Err(_) => return (false, said),
        }
    }
}

async fn stream(client: &Client) -> Body {
    let request = Request::builder().uri("/api/stream").header(header::COOKIE, client.cookie.clone().expect("signed in")).body(Body::empty()).unwrap();
    let response = client.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    response.into_body()
}

#[tokio::test(flavor = "multi_thread")]
async fn suspending_ends_everything_at_once_and_restoring_brings_back_all_but_the_sessions() {
    let mut s = scene().await;
    let mut script = with_token(&mut s.kai).await;
    let beat = json!({ "runnerId": "kai-laptop", "name": "Laptop", "kinds": ["implement"], "version": "0.1.0" });
    script.post("/api/m/agents/runners/heartbeat", beat.clone()).await;
    let mut kai_in_first = signed_in(&s.admin, "kai@both.example").await;
    let (his, olgas) = (stream(&s.kai).await, stream(&s.olga).await);

    s.suspend("kai@both.example").await;

    // His live stream ends by itself, before it tells him anything; the others in it hear of it.
    let (ended, heard) = rest_of(his).await;
    assert!(ended && !heard.contains("event: change"), "{heard}");
    let (ended, heard) = rest_of(olgas).await;
    assert!(!ended && heard.contains("member.suspension"), "{heard}");

    // The browsers are signed out, in both organizations, and he does not sign in: the answer is a
    // wrong password's.
    for client in [&mut s.kai, &mut kai_in_first] {
        assert_eq!(client.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
        assert!(client.get("/api/bootstrap").await["user"].is_null());
    }
    assert_eq!(count(&s.app, "SELECT count(*) FROM session WHERE user_id = (SELECT id FROM user WHERE email = 'kai@both.example')"), 0);
    assert_eq!(login(&s.admin, "kai@both.example").await, Client::new(s.admin.router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": "kai@both.example", "password": "a wrong one" }))).await);
    assert_eq!(login(&s.admin, "kai@both.example").await.0, StatusCode::UNAUTHORIZED);

    // The API token and what uses it: a script, the agents' endpoint, his runner.
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let refused = [
        (Method::GET, "/api/projects", None),
        (Method::POST, "/api/m/agents/mcp", Some(ping.clone())),
        (Method::POST, "/api/m/agents/runners/heartbeat", Some(beat)),
        (Method::POST, "/api/m/agents/runs/claim", Some(json!({ "runnerId": "kai-laptop", "kinds": ["implement"] }))),
        (Method::POST, "/api/m/e2e/jobs/claim", Some(json!({ "runnerId": "kai-laptop" }))),
    ];
    for (method, path, body) in &refused {
        assert_eq!(script.refused(method.clone(), path, body.clone()).await, StatusCode::UNAUTHORIZED, "{path}");
    }

    // Everybody else goes on.
    s.mia.patch("/api/issues/OTH-1", json!({ "summary": "Changed" })).await;

    // A session that was being opened as the suspension came does not come to life with the account.
    exec(
        &s.app,
        "INSERT INTO session (id, user_id, csrf, created_at, expires_at, org_id) SELECT 'late', id, 'x', '2026-01-01', '2999-01-01', 1 FROM user WHERE email = 'kai@both.example'",
    );
    s.restore("kai@both.example").await;
    for client in [&mut s.kai, &mut kai_in_first] {
        assert_eq!(client.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED, "signed out as he was");
    }
    assert_eq!(count(&s.app, "SELECT count(*) FROM session WHERE id = 'late'"), 0);
    assert_eq!(login(&s.admin, "kai@both.example").await.0, StatusCode::OK);
    for (method, path, body) in refused {
        let (status, answer) = script.send(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }

    // Somebody else may hold that token. As the restore dialog says, a password changed in the profile
    // leaves it, and one set through a link ends it.
    let mut kai = signed_in(&s.admin, "kai@both.example").await;
    let person = format!("/api/users/{}", kai.get("/api/bootstrap").await["user"]["id"]);
    kai.patch(&person, json!({ "password": "another one", "currentPassword": "long enough" })).await;
    script.get("/api/projects").await;
    let link = token_of(&invitations::password_link_for_operator(&s.app, "kai@both.example").unwrap());
    assert_eq!(accepted(&s.admin, &link).await.0, StatusCode::OK);
    assert_eq!(script.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
}

async fn offered(like: &Client, token: &str) -> StatusCode {
    Client::new(like.router.clone()).send(Method::POST, "/api/invitations/offer", Some(json!({ "token": token }))).await.0
}

async fn accepted(like: &Client, token: &str) -> (StatusCode, Value) {
    Client::new(like.router.clone()).send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "a new password" }))).await
}

fn token_of(link: &str) -> String {
    link.split('#').nth(1).unwrap_or_else(|| panic!("a link: {link}")).to_string()
}

#[tokio::test]
async fn no_link_lets_a_suspended_person_back_in() {
    let mut s = scene().await;
    let printed = token_of(&invitations::password_link_for_operator(&s.app, "mia@other.example").unwrap());
    exec(
        &s.app,
        "INSERT INTO address_link (user_id, token_hash, email, sent_at, expires_at) SELECT id, 'digest', email, '2026-01-01', '2999-01-01' FROM user WHERE email = 'mia@other.example'",
    );
    // Organization 1 invites her too, by a link whose letter went out.
    s.admin.post("/api/users", json!({ "name": "Mia", "email": "mia@other.example" })).await;
    let invitation = "SELECT count(*) FROM invitation i JOIN user u ON u.id = i.user_id WHERE i.org_id = 1 AND u.email = 'mia@other.example'";
    let digest = hub_app::auth::digest("letter");
    exec(&s.app, &format!("UPDATE invitation SET token_hash = '{digest}', mailed = 1"));
    assert_eq!((offered(&s.admin, &printed).await, offered(&s.admin, "letter").await), (StatusCode::OK, StatusCode::OK));

    s.suspend("mia@other.example").await;

    for token in [printed.as_str(), "letter"] {
        assert_eq!(offered(&s.admin, token).await, StatusCode::NOT_FOUND, "{token}");
        let (status, answer) = accepted(&s.admin, token).await;
        assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("no_invitation")), "{token}: {answer}");
    }
    // The links to her account are gone; the invitation is organization 1's, and stays.
    assert_eq!((count(&s.app, "SELECT count(*) FROM password_link"), count(&s.app, "SELECT count(*) FROM address_link"), count(&s.app, invitation)), (0, 0, 1));
    // Whoever runs the server is told what to do first instead of being given a link that does nothing.
    let refused = invitations::password_link_for_operator(&s.app, "mia@other.example").unwrap_err();
    assert!(refused.message.starts_with("This account is suspended"), "{}", refused.message);
    assert_eq!(count(&s.app, "SELECT count(*) FROM password_link"), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = (SELECT id FROM user WHERE email = 'mia@other.example')"), 0);
    assert_eq!(login(&s.admin, "mia@other.example").await.0, StatusCode::UNAUTHORIZED);

    // Restored, she signs in with the password she had, the links to her account stay gone, and she
    // answers the invitation signed in.
    s.restore("mia@other.example").await;
    assert_eq!(accepted(&s.admin, &printed).await.0, StatusCode::NOT_FOUND);
    let mut mia = signed_in(&s.admin, "mia@other.example").await;
    mia.post("/api/invitations/accept", json!({ "token": "letter" })).await;
    assert_eq!(mia.get("/api/me/orgs").await.as_array().unwrap().len(), 2);
}

/// The account an invitation made for an address gives the address up once the invitation is gone
/// (`users::UNCLAIMED`); a suspended one does not, or the address would come back without its
/// suspension.
#[tokio::test]
async fn a_suspended_address_is_not_registered_again_nor_given_up_with_its_invitation() {
    let directory = std::env::temp_dir().join(format!("team-hub-suspended-address-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let app = App::new(Config { registration: true, ..Config::for_tests(directory) }, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let invite = json!({ "name": "Gus Guest", "email": "gus@corp.dev" });
    let register = |email: &str| json!({ "name": "Gus Again", "email": email, "password": "long enough" });
    let account = "SELECT count(*) FROM user WHERE email = 'gus@corp.dev' AND active = 0 AND suspended_at IS NOT NULL";
    admin.post("/api/users", invite.clone()).await;
    exec(&app, "DELETE FROM org_member WHERE user_id = (SELECT id FROM user WHERE email = 'gus@corp.dev')");

    admin.post("/api/admin/accounts/suspend", json!({ "email": "gus@corp.dev", "reason": REASON })).await;

    let mut guest = Client::new(admin.router.clone());
    assert_eq!(guest.refused(Method::POST, "/api/register", Some(register("gus@corp.dev"))).await, StatusCode::CONFLICT, "as for any address in use");
    assert_eq!(count(&app, account), 1);
    // Invited by an owner, who is answered as for any address: with the link to hand over, since no
    // letter goes out. It lets nobody in and does not say why, and withdrawn it takes nothing along.
    let answer = admin.post("/api/users", invite).await;
    assert_eq!(fields(&answer), ["email", "expiresAt", "link", "name", "orgRole", "projects", "sentAt"], "{answer}");
    let handed = token_of(answer["link"].as_str().unwrap());
    assert_eq!((offered(&admin, &handed).await, accepted(&admin, &handed).await.1["error"]["code"].as_str()), (StatusCode::OK, Some("sign_in_to_accept")));
    admin.delete("/api/invitations/pending/gus@corp.dev").await;
    assert_eq!(count(&app, account), 1);

    // Restored, the blank account gives its address up as before.
    let id = count(&app, "SELECT id FROM user WHERE email = 'gus@corp.dev'");
    admin.post(&format!("/api/admin/accounts/{id}/restore"), json!({})).await;
    guest.post("/api/register", register("gus@corp.dev")).await;
}

#[tokio::test]
async fn the_persons_organizations_are_told_and_not_why_and_a_stranger_learns_nothing() {
    let mut s = scene().await;
    s.suspend("kai@both.example").await;
    let kai_id = s.found("kai@both.example").await["id"].as_i64().unwrap();
    let person = format!("/api/users/{kai_id}");

    // Both organizations' owners see it on their People page, and cannot let him back in.
    for owner in [&mut s.olga, &mut s.admin] {
        let access = owner.get("/api/admin/access").await;
        let suspended: Vec<i64> = access.as_array().unwrap().iter().filter(|one| one["suspended"] == true).map(|one| one["userId"].as_i64().unwrap()).collect();
        assert_eq!(suspended, [kai_id], "{access}");
        assert_eq!(owner.get("/api/users").await.as_array().unwrap().iter().find(|user| user["id"] == kai_id).unwrap()["active"], false);

        for (method, path, body) in [
            (Method::PATCH, person.clone(), json!({ "active": true })),
            (Method::POST, format!("{person}/invitation"), json!({ "email": "kai@both.example" })),
            (Method::POST, format!("{person}/password-link"), json!({})),
        ] {
            let (status, answer) = owner.send(method, &path, Some(body)).await;
            assert_ne!(status, StatusCode::OK, "{path}");
            // An address under `.example` is refused an invitation before that.
            assert!(message(&answer) == SUSPENDED || path.ends_with("/invitation"), "{path}: {answer}");
        }
    }
    let (status, answer) = s.olga.send(Method::POST, &format!("{person}/invitation"), Some(json!({ "email": "kai@both.dev" }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, SUSPENDED));

    // Each organization's log says it, by the administrator where they are one of its people and by the
    // instance elsewhere; why is said nowhere but to the administrators.
    let logged = |log: &Value| -> Vec<(String, Value, Value)> {
        let entries = log["entries"].as_array().unwrap().iter().filter(|entry| entry["kind"].as_str().unwrap().starts_with("member.suspended"));

        entries.map(|entry| (entry["targetLabel"].as_str().unwrap().to_string(), entry["actorName"].clone(), entry["actorLabel"].clone())).collect()
    };
    let (first, second) = (s.admin.get("/api/org/audit").await, s.olga.get("/api/org/audit").await);
    assert_eq!(logged(&first), [("Kai Both".to_string(), json!("Bartek Admin"), Value::Null)], "{first}");
    assert_eq!(logged(&second), [("Kai Both".to_string(), Value::Null, json!("instance"))], "{second}");
    for told in [first, second, s.olga.get("/api/admin/access").await, s.olga.get("/api/bootstrap").await] {
        assert!(!told.to_string().contains(REASON), "{told}");
    }
    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM event WHERE payload LIKE '%{REASON}%'")), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM event WHERE kind = 'member.suspension' AND actor_id IS NULL"), 2, "one for each, naming no account");

    // They still give him a role and take him out, as anybody of theirs.
    s.olga.patch(&person, json!({ "orgRole": "owner" })).await;
    s.olga.delete(&format!("{person}/membership")).await;
    s.restore("kai@both.example").await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_audit WHERE kind = 'member.restored' AND org_id = 1"), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_audit WHERE kind = 'member.restored' AND org_id = 2"), 0, "he is none of its people any more");

    // To an organization she is a stranger to, a suspended address is any address: what an owner who
    // invites it is answered, and what they see until she accepts, has nothing of it.
    let (_, first_id) = s.olga.member("Zoe Stranger", "zoe@other.example").await;
    s.olga.member("Yan Stranger", "yan@other.example").await;
    s.suspend("zoe@other.example").await;
    let mut answers = Vec::new();
    for email in ["zoe@other.example", "yan@other.example"] {
        for path in ["/api/users", "/api/invitations"] {
            let (status, mut answer) = s.admin.send(Method::POST, path, Some(json!({ "name": "Somebody", "email": email }))).await;
            // Nor has the link she is handed, since no letter goes out.
            assert_eq!(offered(&s.admin, &token_of(answer["link"].as_str().unwrap())).await, StatusCode::OK, "{path}: {email}");
            for field in ["sentAt", "expiresAt", "email", "link"] {
                answer.as_object_mut().unwrap().remove(field);
            }
            answers.push((status, answer));
        }
    }
    assert_eq!(answers[..2], answers[2..]);
    let pending = s.admin.get("/api/invitations").await;
    assert_eq!(fields(&pending[0]), fields(&pending[1]), "{pending}");
    assert!(!s.admin.get("/api/admin/access").await.to_string().contains(&format!("\"userId\":{first_id}")));
}

/// Suspending the only owner is what stops somebody who founded an organization to abuse it. Nobody
/// runs it then, which the administrator is told before, and which another owner does not add to.
#[tokio::test]
async fn an_organization_keeps_an_owner_who_can_sign_in_besides_a_suspended_one() {
    let mut s = scene().await;
    let mia_id = s.mia_id;
    s.olga.patch(&format!("/api/users/{mia_id}"), json!({ "orgRole": "owner" })).await;
    s.suspend("olga@other.example").await;

    let (status, answer) = s.mia.send(Method::POST, "/api/org/leave", Some(json!({}))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "This is the last owner of the organization"));

    // Suspended too, they leave the organization to nobody; its data stays, and members work on.
    s.suspend("mia@other.example").await;
    s.kai.patch("/api/issues/OTH-1", json!({ "summary": "Still worked on" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND active = 1"), 3);
}
