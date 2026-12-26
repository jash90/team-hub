//! A session the identity provider of an organization let in (TEAM-220, `AuthUser::confined`): what it
//! does in that organization, and that neither it nor anything made with it reaches further. The
//! tests put the session in the database; how somebody gets one is `sso_sign_in`'s.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use common::identity::let_in;
use common::{act_in, join_org, other_org, Client};
use http_body_util::BodyExt;
use hub_app::services::org_deletion;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);
const REFUSED: &str = "You signed in through your organization, and that lets you into it alone.";

/// Organization 1 with the instance's administrator, organization 2 ("Other company") owned by Olga, and
/// Mia, a member of both with a password. `mia` came in with it and acts in organization 1; `inside`
/// is Mia too, let into organization 2 by its identity provider.
struct Scene {
    app: App,
    router: Router,
    admin: Client,
    olga: Client,
    mia: Client,
    inside: Client,
    mia_id: i64,
}

/// An instance anybody may found an organization on (`TEAM_HUB_REGISTRATION`).
fn founding() -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-sso-sessions-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    App::new(Config { registration: true, sso: true, ..Config::for_tests(directory) }, modules()).unwrap()
}

async fn scene() -> Scene {
    let app = founding();
    let router = build_router(app.clone());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let (mia, mia_id) = admin.member("Mia Member", "mia@one.example").await;
    join_org(&app, 2, mia_id);
    let inside = let_in(&app, &router, 2, mia_id).await;

    Scene { app, router, admin, olga, mia, inside, mia_id }
}

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn exec(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

/// `client` is refused for being let into one organization alone, not for another reason.
async fn confined(client: &mut Client, method: Method, path: &str, body: Value) {
    let (status, answer) = client.send(method.clone(), path, Some(body)).await;
    let message = answer["error"]["message"].as_str().unwrap_or("");

    assert!(status == StatusCode::FORBIDDEN && message.starts_with(REFUSED), "{method} {path}: {status} {answer}");
}

fn bearing(router: &Router, token: &Value) -> Client {
    let mut client = Client::new(router.clone());
    client.bearer = Some(token.as_str().expect("a token").to_string());

    client
}

/// The numbers of the organizations the caller is told they are in.
async fn orgs(client: &mut Client) -> Vec<i64> {
    let boot = client.get("/api/bootstrap").await;
    let listed = client.get("/api/me/orgs").await;
    assert_eq!(boot["orgs"], listed);

    listed.as_array().unwrap().iter().filter_map(|org| org["id"].as_i64()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn it_works_in_its_organization_and_sees_no_other() {
    let mut s = scene().await;
    let issue = s.inside.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Mine to do" })).await;
    assert_eq!((&issue["key"], &issue["reporterId"]), (&json!("OTH-1"), &json!(s.mia_id)), "{issue}");
    assert_eq!(s.inside.refused(Method::GET, "/api/projects/WEB", None).await, StatusCode::NOT_FOUND);

    assert_eq!(orgs(&mut s.inside).await, [2]);
    assert_eq!(orgs(&mut s.mia).await, [2, 1], "with a password she sees both");
    // What a page offers to found an organization with.
    assert!(s.inside.get("/api/bootstrap").await["newOrgQuotaBytes"].is_null());
    assert!(s.mia.get("/api/bootstrap").await["newOrgQuotaBytes"].is_i64());
}

#[tokio::test(flavor = "multi_thread")]
async fn it_moves_nowhere_founds_nothing_and_joins_nothing() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third', 'third', '2026-01-01')", []);

    // An organization she is in, one she is not in, and one there is none of: told alike.
    for org_id in [1, 3, 99] {
        confined(&mut s.inside, Method::POST, "/api/session/org", json!({ "orgId": org_id })).await;
    }
    s.inside.post("/api/session/org", json!({ "orgId": 2 })).await;
    confined(&mut s.inside, Method::POST, "/api/orgs", json!({ "name": "Mine" })).await;
    confined(&mut s.inside, Method::POST, "/api/org/join", json!({ "code": "third" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request", []), 0);

    // Nor does it see or withdraw what she asked with her password.
    exec(
        &s.app,
        "INSERT INTO org_join_request (org_id, user_id, created_at) VALUES (3, ?1, '2026-01-01')",
        [s.mia_id],
    );
    let request = s.mia.get("/api/me/join-requests").await[0]["id"].clone();
    assert!(request.is_i64(), "{request}");
    assert_eq!(s.inside.get("/api/me/join-requests").await, json!([]));
    confined(&mut s.inside, Method::DELETE, &format!("/api/me/join-requests/{request}"), json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request", []), 1);

    // Moved in the database all the same, it is nobody's.
    exec(&s.app, "UPDATE session SET org_id = 1 WHERE sso_org_id = 2", []);
    assert_eq!(s.inside.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    exec(&s.app, "UPDATE session SET org_id = NULL WHERE sso_org_id = 2", []);
    assert!(s.inside.get("/api/bootstrap").await["user"].is_null(), "nor a newcomer's");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_answers_no_invitation_of_another_organization() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third', 'third', '2026-01-01')", []);
    exec(&s.app, "UPDATE user SET email_proven = 1 WHERE id = ?1", [s.mia_id]);
    exec(
        &s.app,
        "INSERT INTO invitation (org_id, user_id, token_hash, email, name, role, sent_at, expires_at, mailed)
         VALUES (3, ?1, ?2, 'mia@one.example', 'Mia', 'owner', '2026-01-01', '2999-01-01', 1)",
        (s.mia_id, hub_app::auth::digest("a link")),
    );

    assert_eq!(s.inside.get("/api/me/invitations").await, json!([]));
    assert_eq!(s.mia.get("/api/me/invitations").await[0]["orgId"], 3);
    confined(&mut s.inside, Method::POST, "/api/me/invitations/3/accept", json!({})).await;
    confined(&mut s.inside, Method::DELETE, "/api/me/invitations/3", json!({})).await;
    confined(&mut s.inside, Method::POST, "/api/invitations/accept", json!({ "token": "a link" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 3", []), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM invitation WHERE org_id = 3", []), 1, "it waits for her password");

    s.mia.post("/api/me/invitations/3/accept", json!({})).await;
    assert_eq!(orgs(&mut s.mia).await, [2, 1, 3]);
    assert_eq!(s.inside.get("/api/bootstrap").await["org"]["id"], 2, "it stays where it was");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_leaves_the_account_as_it_is() {
    let mut s = scene().await;

    confined(&mut s.inside, Method::PATCH, "/api/me", json!({ "email": "taken@over.example", "currentPassword": "long enough" })).await;
    confined(&mut s.inside, Method::PATCH, "/api/me", json!({ "password": "another one", "currentPassword": "long enough" })).await;
    confined(&mut s.inside, Method::PATCH, &format!("/api/users/{}", s.mia_id), json!({ "password": "another one", "currentPassword": "long enough" })).await;
    confined(&mut s.inside, Method::GET, "/api/me/deletion", json!({})).await;
    confined(&mut s.inside, Method::POST, "/api/me/deletion", json!({ "password": "long enough", "organizations": [] })).await;
    s.inside.patch("/api/me", json!({ "name": "Mia Member", "email": "mia@one.example" })).await;
    Client::new(s.router.clone()).post("/api/login", json!({ "email": "mia@one.example", "password": "long enough" })).await;
}

/// Her name and her keys are the same in every organization, so the identity provider of one of them does
/// not let anybody change them for the others; in one organization alone they are hers to change.
#[tokio::test(flavor = "multi_thread")]
async fn it_changes_what_organizations_share_only_of_somebody_in_no_other() {
    let mut s = scene().await;
    let key = json!({ "value": "sk-ant-mia-0001" });

    confined(&mut s.inside, Method::PATCH, "/api/me", json!({ "name": "Somebody Else" })).await;
    confined(&mut s.inside, Method::PUT, "/api/me/keys/anthropic_api_key", key.clone()).await;
    confined(&mut s.inside, Method::DELETE, "/api/me/keys/anthropic_api_key", json!({})).await;
    confined(&mut s.inside, Method::PATCH, "/api/me/mail", json!({ "kinds": { "mention": "off" } })).await;
    confined(&mut s.inside, Method::POST, "/api/m/github/me/link", json!({})).await;
    confined(&mut s.inside, Method::DELETE, "/api/m/github/me/link", json!({})).await;
    s.inside.get("/api/me/keys").await;
    s.inside.patch("/api/me/mail", json!({ "language": "pl" })).await;

    exec(&s.app, "DELETE FROM org_member WHERE org_id = 1 AND user_id = ?1", [s.mia_id]);
    assert_eq!(s.inside.patch("/api/me", json!({ "name": "Mia Married" })).await["name"], "Mia Married");
    s.inside.put("/api/me/keys/anthropic_api_key", key).await;
    s.inside.delete("/api/me/keys/anthropic_api_key").await;
    s.inside.patch("/api/me/mail", json!({ "kinds": { "mention": "off" } })).await;
    s.inside.delete("/api/m/github/me/link").await;
}

/// It lists and revokes the tokens of its organization alone, and one it makes reaches what it does.
#[tokio::test(flavor = "multi_thread")]
async fn its_tokens_are_of_its_organization_and_confined_as_it_is() {
    let mut s = scene().await;
    let first = s.mia.post("/api/me/tokens", json!({ "name": "in one" })).await;
    let mine = s.inside.post("/api/me/tokens", json!({ "name": "in two" })).await;
    let names = |list: Value| list.as_array().unwrap().iter().map(|token| token["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(s.inside.get("/api/me/tokens").await), ["in two"]);
    assert_eq!(names(s.mia.get("/api/me/tokens").await), ["in two", "in one"]);
    let of_first = count(&s.app, "SELECT id FROM api_token WHERE org_id = 1", []);
    let of_second = count(&s.app, "SELECT id FROM api_token WHERE org_id = 2", []);
    assert_eq!(s.inside.refused(Method::DELETE, &format!("/api/me/tokens/{of_first}"), None).await, StatusCode::NOT_FOUND);

    let mut script = bearing(&s.router, &mine["token"]);
    assert_eq!(orgs(&mut script).await, [2]);
    assert_eq!(names(script.get("/api/me/tokens").await), ["in two"]);
    assert_eq!(script.refused(Method::DELETE, &format!("/api/me/tokens/{of_first}"), None).await, StatusCode::NOT_FOUND);
    confined(&mut script, Method::PATCH, "/api/me", json!({ "name": "Somebody Else" })).await;
    script.post("/api/issues", json!({ "projectKey": "OTH", "summary": "By a script" })).await;

    // A token made with the token is no wider, and one made with a password is as it was.
    let again = script.post("/api/me/tokens", json!({ "name": "of the script" })).await;
    assert_eq!(orgs(&mut bearing(&s.router, &again["token"])).await, [2]);
    assert_eq!(orgs(&mut bearing(&s.router, &first["token"])).await, [2, 1]);

    s.inside.delete(&format!("/api/me/tokens/{of_second}")).await;
    assert_eq!(script.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
}

/// A desktop app connected in it holds a token of its organization, confined as it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_app_it_connects_is_confined_too() {
    let mut s = scene().await;
    let mut collected = Vec::new();

    for by_password in [false, true] {
        let asked = Client::new(s.router.clone()).post("/api/desktop/pairings", json!({ "name": "Laptop", "runnerId": "desktop-1" })).await;
        let approve = format!("/api/desktop/pairings/{}/approve", asked["code"].as_str().unwrap());
        s.inside.post(&approve, json!({})).await;

        if by_password {
            // Said again with a password, it is as wide as that session.
            act_in(&s.app, s.mia_id, 1);
            s.mia.post(&approve, json!({})).await;
        }

        let path = format!("/api/desktop/pairings/{}/token", asked["id"].as_str().unwrap());
        collected.push(Client::new(s.router.clone()).post(&path, json!({ "secret": asked["secret"] })).await);
    }

    assert_eq!(orgs(&mut bearing(&s.router, &collected[0]["token"])).await, [2]);
    assert_eq!(orgs(&mut bearing(&s.router, &collected[1]["token"])).await, [2, 1]);

    // An app she said yes to before she was given the instance to run collects nothing.
    let asked = Client::new(s.router.clone()).post("/api/desktop/pairings", json!({ "name": "Laptop", "runnerId": "desktop-1" })).await;
    s.inside.post(&format!("/api/desktop/pairings/{}/approve", asked["code"].as_str().unwrap()), json!({})).await;
    exec(&s.app, "UPDATE user SET role = 'admin' WHERE id = ?1", [s.mia_id]);
    let path = format!("/api/desktop/pairings/{}/token", asked["id"].as_str().unwrap());
    let (status, answer) = Client::new(s.router.clone()).send(Method::POST, &path, Some(json!({ "secret": asked["secret"] }))).await;
    assert!(status.is_client_error() && answer["token"].is_null(), "{status} {answer}");
}

/// Whoever runs the instance is not let in by an organization's identity provider: not with a session,
/// and not with a token, whichever was there before they were given the role.
#[tokio::test(flavor = "multi_thread")]
async fn it_ends_for_somebody_who_is_given_the_instance_to_run() {
    let mut s = scene().await;
    let made = s.inside.post("/api/me/tokens", json!({ "name": "in two" })).await;
    let mut script = bearing(&s.router, &made["token"]);
    script.get("/api/projects").await;
    let mut stream = open_stream(&s.inside).await;
    assert!(!ended(&mut stream).await);

    s.admin.patch(&format!("/api/users/{}", s.mia_id), json!({ "role": "admin" })).await;

    for client in [&mut s.inside, &mut script] {
        assert_eq!(client.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(client.refused(Method::GET, "/api/admin/accounts/suspended", None).await, StatusCode::UNAUTHORIZED);
    }
    assert!(s.inside.get("/api/bootstrap").await["user"].is_null());
    s.olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Not for her stream" })).await;
    assert!(ended(&mut stream).await, "the stream that was open closes");
    assert_eq!(s.mia.get("/api/bootstrap").await["user"]["role"], "admin", "with her password she runs it");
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

/// Once she is no longer active in its organization it ends, where one with a password moves to
/// another of hers; and it is not brought back with her.
#[tokio::test(flavor = "multi_thread")]
async fn it_ends_with_the_membership_and_moves_to_no_other_organization() {
    for leaves in [true, false] {
        let mut s = scene().await;
        let mut second = Client::new(s.router.clone());
        second.post("/api/login", json!({ "email": "mia@one.example", "password": "long enough" })).await;
        act_in(&s.app, s.mia_id, 2);

        if leaves {
            s.inside.post("/api/org/leave", json!({})).await;
        } else {
            s.olga.delete(&format!("/api/users/{}/membership", s.mia_id)).await;
        }

        assert_eq!(count(&s.app, "SELECT count(*) FROM session WHERE sso_org_id IS NOT NULL", []), 0);
        assert!(s.inside.get("/api/bootstrap").await["user"].is_null());
        assert_eq!(second.get("/api/bootstrap").await["org"]["id"], 1, "the one with a password moved");
    }
}

/// It ends with its organization, and so does what the organization knew her by.
#[tokio::test(flavor = "multi_thread")]
async fn it_ends_with_its_organization() {
    let mut s = scene().await;
    common::identity::identify(&s.app, 2, s.mia_id);
    let mut second = Client::new(s.router.clone());
    second.post("/api/login", json!({ "email": "mia@one.example", "password": "long enough" })).await;
    act_in(&s.app, s.mia_id, 2);

    s.olga.post("/api/org/deletion", json!({ "confirm": "Other company" })).await;
    assert_eq!(s.inside.get("/api/bootstrap").await["org"]["id"], 2, "until then she reads it");
    org_deletion::run_due(&s.app, chrono::Utc::now() + chrono::Duration::days(org_deletion::GRACE_DAYS + 1)).unwrap();

    assert_eq!(count(&s.app, "SELECT (SELECT count(*) FROM session WHERE sso_org_id IS NOT NULL) + (SELECT count(*) FROM user_identity)", []), 0);
    assert!(s.inside.get("/api/bootstrap").await["user"].is_null());
    assert_eq!(second.get("/api/bootstrap").await["org"]["id"], 1, "the one with a password moved");
}
