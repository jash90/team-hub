//! An account with an identity at an organization's identity provider and no password belongs to
//! somebody (TEAM-220, `membership::CLAIMED`): no invitation and no reset hands it to anybody else, and
//! it counts wherever people who sign in are counted. What needs a password still asks for one. The
//! tests put the identities in the database; how somebody gets one is `sso_sign_in`'s.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::identity::{identify, let_in, only_identified};
use common::resend::Resend;
use common::{join_org, other_org, Client};
use hub_app::services::org_deletion;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Organization 1 of the instance's administrator, organization 2 owned by Olga, and Ida, a member of
/// organization 2 who has an identity there and no password. Mail goes out when there is a `resend`.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    olga_id: i64,
    ida_id: i64,
}

async fn scene_in(resend_url: String) -> Scene {
    let directory = std::env::temp_dir().join(format!("team-hub-claimed-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { resend_url, base_url: "https://hub.example/".to_string(), sso: true, ..Config::for_tests(directory) };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.dev").await;
    let (_, ida_id) = olga.member("Ida Identity", "ida@other.dev").await;
    only_identified(&app, 2, ida_id);
    exec(&app, "DELETE FROM session WHERE user_id = ?1", [ida_id]);

    Scene { app, admin, olga, olga_id, ida_id }
}

async fn scene() -> (Scene, Arc<Resend>) {
    let (resend, url) = Resend::start();
    let mut scene = scene_in(url).await;
    let saved = scene.admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!(saved["ready"], true, "{saved}");

    (scene, resend)
}

async fn scene_without_mail() -> Scene {
    scene_in("http://127.0.0.1:9".to_string()).await
}

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn exec(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

/// Whether the account is as Ida left it: her address, no password, her identity.
fn untouched(app: &App, ida_id: i64) -> bool {
    let sql = "SELECT count(*) FROM user u JOIN user_identity i ON i.user_id = u.id WHERE u.id = ?1 AND u.email = 'ida@other.dev' AND u.password_hash IS NULL";

    count(app, sql, [ida_id]) == 1
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

fn token_in(link: &str) -> String {
    link.split("https://hub.example/invite#").nth(1).unwrap_or_else(|| panic!("a link in {link}")).lines().next().unwrap().to_string()
}

async fn accept(like: &Client, token: &str, password: &str) -> (StatusCode, Value) {
    Client::new(like.router.clone()).send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": password }))).await
}

async fn login(like: &Client, email: &str, password: &str) -> StatusCode {
    Client::new(like.router.clone()).refused(Method::POST, "/api/login", Some(json!({ "email": email, "password": password }))).await
}

/// `keeps_address`: an owner does not send the way into the account to a mailbox of their choice, and
/// an invitation that was on its way there before the person claimed it does not move the address.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_to_another_address_does_not_take_the_account() {
    let (mut s, resend) = scene().await;
    s.olga.patch(&format!("/api/users/{}", s.ida_id), json!({ "active": false })).await;
    let invite = format!("/api/users/{}/invitation", s.ida_id);

    let (status, answer) = s.olga.send(Method::POST, &invite, Some(json!({ "email": "olga+ida@other.dev" }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(message(&answer), "This person has signed in before, so the invitation can only go to the address of their account");
    assert_eq!(resend.count(), 0);

    exec(
        &s.app,
        "INSERT INTO invitation (org_id, user_id, token_hash, email, name, role, sent_at, expires_at, mailed)
         VALUES (2, ?1, ?2, 'olga+ida@other.dev', 'Ida', 'member', '2026-01-01', '2999-01-01', 1)",
        (s.ida_id, hub_app::auth::digest("on its way")),
    );
    assert!(accept(&s.olga, "on its way", "the owner's choice").await.0.is_client_error());
    assert!(untouched(&s.app, s.ida_id));

    // Her own mailbox is what the account is recovered through, as with a password.
    s.olga.post(&invite, json!({ "email": "ida@other.dev" })).await;
    let (status, answer) = accept(&s.olga, &token_in(resend.last()["text"].as_str().unwrap()), "ida's own one").await;
    assert_eq!((status, &answer["user"]["id"]), (StatusCode::OK, &json!(s.ida_id)), "{answer}");
}

/// `is_blank`: the link an owner is handed when no letter goes out sets no password of hers, while
/// she signs in and once she is in no organization, neither to the owner who had her nor to another.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_handed_to_an_owner_does_not_take_the_account() {
    let mut s = scene_without_mail().await;
    let invitation = json!({ "name": "Ida", "email": "ida@other.dev", "orgRole": "owner" });
    let first = token_in(s.admin.post("/api/invitations", invitation.clone()).await["link"].as_str().unwrap());
    assert_eq!(accept(&s.admin, &first, "the owner's choice").await.0, StatusCode::UNAUTHORIZED);

    s.olga.delete(&format!("/api/users/{}/membership", s.ida_id)).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM user_identity WHERE user_id = ?1", [s.ida_id]), 1, "she is still known by it");
    assert_eq!(accept(&s.admin, &first, "the owner's choice").await.0, StatusCode::UNAUTHORIZED);
    let second = token_in(s.olga.post("/api/invitations", invitation.clone()).await["link"].as_str().unwrap());
    assert_eq!(accept(&s.olga, &second, "the owner's choice").await.0, StatusCode::UNAUTHORIZED);

    // Nor when adding her with a typed password, which makes an account of an address nobody has.
    let added = s.admin.post("/api/users", json!({ "name": "Ida", "email": "ida@other.dev", "password": "typed by the owner" })).await;
    assert!(added["link"].is_string(), "an invitation, not an account: {added}");
    assert_eq!(login(&s.admin, "ida@other.dev", "typed by the owner").await, StatusCode::UNAUTHORIZED);
    assert!(untouched(&s.app, s.ida_id));
}

/// `UNCLAIMED`: the account is not dropped as one nobody came for, whose address then anybody has.
#[tokio::test(flavor = "multi_thread")]
async fn the_account_is_not_dropped_with_the_last_invitation() {
    let mut s = scene_without_mail().await;
    // In no organization and never one's: only her identity says that she is somebody.
    exec(&s.app, "DELETE FROM org_member WHERE user_id = ?1", [s.ida_id]);
    s.admin.post("/api/invitations", json!({ "name": "Ida", "email": "ida@other.dev" })).await;
    s.admin.delete("/api/invitations/pending/ida@other.dev").await;
    assert!(untouched(&s.app, s.ida_id));

    exec(&s.app, "DELETE FROM user_identity WHERE user_id = ?1", [s.ida_id]);
    s.admin.post("/api/invitations", json!({ "name": "Ida", "email": "ida@other.dev" })).await;
    s.admin.delete("/api/invitations/pending/ida@other.dev").await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE id = ?1", [s.ida_id]), 0, "without it nobody has claimed it");
}

/// `can_sign_in` and `may_reset`: she sets a password through a link to her own address, asked for by
/// herself or sent by her owner, who sees that she signs in and is not to be invited.
#[tokio::test(flavor = "multi_thread")]
async fn she_sets_a_password_through_her_own_mailbox_alone() {
    let (mut s, resend) = scene().await;
    let access = s.olga.get("/api/admin/access").await;
    let hers = access.as_array().unwrap().iter().find(|one| one["userId"] == s.ida_id).unwrap();
    assert_eq!(hers["hasPassword"], true, "{hers}");
    let (status, answer) = s.olga.send(Method::POST, &format!("/api/users/{}/invitation", s.ida_id), Some(json!({ "email": "ida@other.dev" }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "This person can sign in already"));

    let sent = s.olga.post(&format!("/api/users/{}/password-link", s.ida_id), json!({})).await;
    assert!(!sent.to_string().contains("invite#"), "the owner does not get the link: {sent}");
    assert_eq!(resend.last()["to"], json!(["ida@other.dev"]));

    let before = resend.count();
    Client::new(s.admin.router.clone()).post("/api/password-reset", json!({ "email": "ida@other.dev", "language": "en" })).await;
    for _ in 0..600 {
        if resend.count() > before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(resend.last()["to"], json!(["ida@other.dev"]));
    let mut inside = let_in(&s.app, &s.admin.router, 2, s.ida_id).await;
    let (status, answer) = accept(&s.admin, &token_in(resend.last()["text"].as_str().unwrap()), "ida's own one").await;
    assert_eq!((status, &answer["user"]["id"]), (StatusCode::OK, &json!(s.ida_id)), "{answer}");
    assert!(inside.get("/api/bootstrap").await["user"].is_null(), "a new password ends every session");
    assert_eq!(login(&s.admin, "ida@other.dev", "ida's own one").await, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM user_identity WHERE user_id = ?1", [s.ida_id]), 1, "and she keeps her identity");
}

/// `login` and `change_own` ask for a password: none fits an account that has none, and a session,
/// even one that is not confined, does not set the first one or move the address.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_password_nobody_signs_in_with_one_or_changes_it_from_a_session() {
    let s = scene_without_mail().await;
    for guess in ["long enough", "!", ""] {
        assert_eq!(login(&s.admin, "ida@other.dev", guess).await, StatusCode::UNAUTHORIZED, "{guess:?}");
    }

    let mut open = let_in(&s.app, &s.admin.router, 2, s.ida_id).await;
    exec(&s.app, "UPDATE session SET sso_org_id = NULL WHERE user_id = ?1", [s.ida_id]);
    for change in [json!({ "password": "somebody's choice" }), json!({ "email": "somebody@else.dev" })] {
        for current in [Value::Null, json!(""), json!("long enough")] {
            let mut change = change.clone();
            change["currentPassword"] = current;
            let (status, answer) = open.send(Method::PATCH, "/api/me", Some(change.clone())).await;
            assert_eq!((status, message(&answer)), (StatusCode::FORBIDDEN, "The current password is not right"), "{change}");
        }
    }
    // `delete_own` too.
    let body = json!({ "password": "long enough", "organizations": [] });
    assert_eq!(open.refused(Method::POST, "/api/me/deletion", Some(body)).await, StatusCode::FORBIDDEN);
    assert!(untouched(&s.app, s.ida_id));
}

/// `other_owners` and the plan of a deleted account count her: an owner who signs in through the
/// organization keeps it, and a member who does is not left in one that is deleted with an account.
#[tokio::test(flavor = "multi_thread")]
async fn she_counts_among_the_owners_and_the_people_of_an_organization() {
    let mut s = scene_without_mail().await;
    let plan = s.olga.get("/api/me/deletion").await;
    assert_eq!(plan["organizations"][0]["outcome"], "refused", "Ida would lose it: {plan}");
    assert!(plan["organizations"][0]["reason"].as_str().unwrap().starts_with("Other people are in this organization"), "{plan}");
    assert_eq!(s.olga.refused(Method::POST, "/api/org/leave", Some(json!({}))).await, StatusCode::CONFLICT);

    s.olga.patch(&format!("/api/users/{}", s.ida_id), json!({ "orgRole": "owner" })).await;
    assert_eq!(s.olga.get("/api/me/deletion").await["organizations"][0]["outcome"], "leaves");
    s.olga.post("/api/org/leave", json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1", [s.olga_id]), 0);
}

/// `can_sign_in` of the operator's deletion: only she deletes an account she signs in to.
#[tokio::test(flavor = "multi_thread")]
async fn the_operator_does_not_delete_her_account() {
    let mut s = scene_without_mail().await;
    let (status, answer) = s.admin.send(Method::POST, "/api/admin/accounts/delete", Some(json!({ "email": "ida@other.dev", "organizations": [] }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "This person can sign in: only they delete their account"));
    assert!(untouched(&s.app, s.ida_id));

    // Once she is nobody's, they do, and her identity goes with the account.
    s.olga.delete(&format!("/api/users/{}/membership", s.ida_id)).await;
    s.admin.post("/api/admin/accounts/delete", json!({ "email": "ida@other.dev", "organizations": [] })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM user_identity", []), 0);
}

/// `OPERATES`: running the instance takes a password, so she is not the administrator who remains.
#[tokio::test(flavor = "multi_thread")]
async fn she_is_not_the_administrator_an_instance_is_left_with() {
    let mut s = scene_without_mail().await;
    join_org(&s.app, 1, s.ida_id);
    exec(&s.app, "UPDATE user SET role = 'admin' WHERE id = ?1", [s.ida_id]);
    exec(&s.app, "UPDATE org_member SET role = 'owner' WHERE org_id = 1 AND user_id = ?1", [s.ida_id]);
    let me = s.admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();

    assert_eq!(s.admin.get("/api/me/deletion").await["lastOperator"], true);
    assert_eq!(s.admin.refused(Method::PATCH, &format!("/api/users/{me}"), Some(json!({ "role": "member" }))).await, StatusCode::CONFLICT);
    assert_eq!(s.admin.refused(Method::POST, "/api/org/leave", Some(json!({}))).await, StatusCode::CONFLICT);

    exec(&s.app, "UPDATE user SET password_hash = 'x' WHERE id = ?1", [s.ida_id]);
    assert_eq!(s.admin.get("/api/me/deletion").await["lastOperator"], false);
}

/// `recipients`: a message of the instance's administrator reaches her.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_every_account_reaches_her() {
    let (mut s, _resend) = scene().await;
    let message = json!({ "key": "k", "audience": "accounts", "subjectPl": "A", "bodyPl": "b", "subjectEn": "A", "bodyEn": "b" });
    let reached = s.admin.post("/api/admin/messages/preview", message.clone()).await["recipients"].as_i64().unwrap();
    exec(&s.app, "DELETE FROM user_identity", []);

    assert_eq!(s.admin.post("/api/admin/messages/preview", message).await["recipients"], reached - 1, "an account nobody claimed gets none");
}

/// Her identity goes with the organization, and the account stays hers: the links of other owners set
/// no password of it, and one to her own address does.
#[tokio::test(flavor = "multi_thread")]
async fn the_account_outlives_the_organization_that_let_her_in() {
    let (mut s, resend) = scene().await;
    let (_, both_id) = s.olga.member("Bea Both", "bea@other.dev").await;
    only_identified(&s.app, 2, both_id);
    identify(&s.app, 1, both_id);
    s.olga.post("/api/org/deletion", json!({ "confirm": "Other company" })).await;
    org_deletion::run_due(&s.app, chrono::Utc::now() + chrono::Duration::days(org_deletion::GRACE_DAYS + 1)).unwrap();
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2", []), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM user_identity WHERE user_id = ?1", [s.ida_id]), 0);
    let still = "SELECT count(*) FROM user_identity i JOIN user u ON u.id = i.user_id WHERE i.org_id = 1 AND u.id = ?1 AND u.password_hash IS NULL";
    assert_eq!(count(&s.app, still, [both_id]), 1, "whoever is known in another organization as well stays claimed by that");

    // Refused for good: a busy server would be asked once more.
    resend.answer(403, json!({ "message": "The hub.dev domain is not verified" }));
    let added = s.admin.post("/api/users", json!({ "name": "Ida", "email": "ida@other.dev", "password": "typed by the owner" })).await;
    let handed = token_in(added["link"].as_str().expect("a link to hand over"));
    assert_eq!(accept(&s.admin, &handed, "the owner's choice").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&s.admin, "ida@other.dev", "typed by the owner").await, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&s.admin, "ida@other.dev", "!").await, StatusCode::UNAUTHORIZED);

    let link = hub_app::services::invitations::password_link_for_operator(&s.app, "ida@other.dev").unwrap();
    let (status, answer) = accept(&s.admin, &token_in(&link), "ida's own one").await;
    assert_eq!((status, &answer["user"]["id"]), (StatusCode::OK, &json!(s.ida_id)), "{answer}");
}
