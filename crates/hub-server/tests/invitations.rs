mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::resend::Resend;
use common::Client;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

fn link_token(resend: &Resend) -> String {
    let text = resend.last()["text"].as_str().unwrap().to_string();

    text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string()
}

static NEXT: AtomicU32 = AtomicU32::new(0);

async fn start() -> (App, Client, Arc<Resend>) {
    let (resend, url) = Resend::start();
    let directory = std::env::temp_dir().join(format!("team-hub-invite-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { resend_url: url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(true).await;

    (app, admin, resend)
}

/// The way an import leaves somebody: no password, switched off, an address that cannot exist.
fn imported(app: &App) -> i64 {
    app.db
        .write(|tx| {
            tx.execute_batch(
                "INSERT INTO user (email, name, role, active, color, created_at) VALUES ('jira-1@imported.invalid', 'Zofia <b>Maj</b>', 'member', 1, '#fff', '2026-01-01');
                 INSERT INTO org_member (org_id, user_id, active, created_at) SELECT 1, max(id), 0, '2026-01-01' FROM user;
                 UPDATE issue SET assignee_id = (SELECT max(id) FROM user) WHERE key = 'WEB-10';",
            )?;

            Ok(tx.query_row("SELECT max(id) FROM user", [], |row| row.get(0))?)
        })
        .unwrap()
}

async fn connect(admin: &mut Client) {
    let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!(saved["ready"], true, "{saved}");
    assert!(!saved.to_string().contains("re_secret"), "{saved}");
}

async fn access(admin: &mut Client, id: i64) -> Value {
    admin.get("/api/admin/access").await.as_array().unwrap().iter().find(|one| one["userId"] == id).unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_imported_person_comes_in_through_an_invitation() {
    let (app, mut admin, resend) = start().await;
    let id = imported(&app);
    let invite = format!("/api/users/{id}/invitation");

    assert_eq!(admin.refused(Method::POST, &invite, Some(json!({ "email": "zofia@hub.dev" }))).await, StatusCode::CONFLICT);
    connect(&mut admin).await;

    let sent = admin.post(&invite, json!({ "email": " Zofia@Hub.dev ", "language": "pl" })).await;
    assert_eq!(sent["email"], "zofia@hub.dev", "{sent}");
    assert_eq!(resend.count(), 1);

    let (head, message) = resend.sent.lock().unwrap()[0].clone();
    assert_eq!(head[0], "POST /emails HTTP/1.1");
    assert!(head.iter().any(|line| line.eq_ignore_ascii_case("authorization: Bearer re_secret_1234")), "{head:?}");
    assert!(head.iter().any(|line| line.to_lowercase().starts_with("idempotency-key: ")), "{head:?}");
    assert_eq!(message["from"], "TeamHub <hello@hub.dev>");
    assert_eq!(message["to"], json!(["zofia@hub.dev"]));
    assert!(message["subject"].as_str().unwrap().contains("zaprasza Cię do TeamHub"));
    assert!(message["text"].as_str().unwrap().contains("przeniesione"), "{message}");
    assert!(message["html"].as_str().unwrap().contains("&lt;b&gt;Maj"), "{message}");

    // Nothing but the message has the link.
    let token = link_token(&resend);
    let pending = access(&mut admin, id).await;
    assert_eq!((&pending["hasPassword"], &pending["invitation"]["email"]), (&json!(false), &json!("zofia@hub.dev")));
    assert!(!sent.to_string().contains(&token) && !pending.to_string().contains(&token));
    let stored: i64 = app.read(|c| Ok(c.query_row("SELECT count(*) FROM invitation WHERE token_hash = ?1", [&token], |row| row.get(0))?)).unwrap();
    assert_eq!(stored, 0, "only its digest is kept");

    // Nothing has changed until the link is used.
    let before = admin.get("/api/users").await.as_array().unwrap().iter().find(|user| user["id"] == id).unwrap().clone();
    assert_eq!((&before["active"], &before["email"]), (&json!(false), &json!("jira-1@imported.invalid")));

    let mut guest = Client::new(build_router(app.clone()));
    let offer = guest.post("/api/invitations/offer", json!({ "token": token })).await;
    assert_eq!(
        offer,
        json!({ "kind": "invite", "name": "Zofia <b>Maj</b>", "email": "zofia@hub.dev", "organization": "team-hub", "needsPassword": true, "yours": false, "handedOver": false, "asksTerms": true })
    );
    assert_eq!(
        guest.refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "short" }))).await,
        StatusCode::BAD_REQUEST
    );

    let accepted = guest.post("/api/invitations/accept", json!({ "token": token, "password": "long enough" })).await;
    assert_eq!(
        (&accepted["user"]["id"], &accepted["user"]["email"], &accepted["user"]["active"]),
        (&json!(id), &json!("zofia@hub.dev"), &json!(true))
    );

    // Signed in, with what was hers, and able to work.
    assert_eq!(guest.search_keys("assignee = currentUser()").await, ["WEB-10"]);
    let made = guest.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Mine" })).await;
    assert_eq!(made["reporterId"], id, "{made}");

    // The link works once, and who can sign in is not invited again.
    assert_eq!(
        guest.refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "another one" }))).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(admin.refused(Method::POST, &invite, Some(json!({ "email": "zofia@hub.dev" }))).await, StatusCode::CONFLICT);
    assert_eq!(resend.count(), 1);

    let mut again = Client::new(build_router(app.clone()));
    again.post("/api/login", json!({ "email": "zofia@hub.dev", "password": "long enough" })).await;
    assert_eq!(again.get("/api/bootstrap").await["user"]["id"], id);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_newest_link_works_and_only_while_it_may() {
    let (app, mut admin, resend) = start().await;
    let id = imported(&app);
    let invite = format!("/api/users/{id}/invitation");
    connect(&mut admin).await;
    let mut guest = Client::new(build_router(app.clone()));
    let works = async |guest: &mut Client, token: &str| {
        guest.send(Method::POST, "/api/invitations/offer", Some(json!({ "token": token }))).await.0 == StatusCode::OK
    };

    admin.post(&invite, json!({ "email": "zofia@hub.dev" })).await;
    let first = link_token(&resend);
    assert!(works(&mut guest, &first).await);

    // What Resend did not take leaves the link that went out before.
    resend.answer(403, json!({ "message": "The hub.dev domain is not verified" }));
    let (status, refused) = admin.send(Method::POST, &invite, Some(json!({ "email": "zofia@hub.dev" }))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(refused["error"]["message"], "Resend did not send the message: The hub.dev domain is not verified");
    assert!(!refused.to_string().contains("re_secret"));
    assert!(works(&mut guest, &first).await);

    // A server that is busy is asked once more, for the same message.
    resend.answer(500, json!({}));
    let before = resend.count();
    admin.post(&invite, json!({ "email": "zofia@hub.dev" })).await;
    let key =
        |index: usize| resend.sent.lock().unwrap()[index].0.iter().find(|line| line.to_lowercase().starts_with("idempotency-key")).unwrap().clone();
    assert_eq!(resend.count(), before + 2);
    assert_eq!(key(before), key(before + 1));
    assert_ne!(key(0), key(before));

    let second = link_token(&resend);
    assert!(!works(&mut guest, &first).await);
    assert!(works(&mut guest, &second).await);

    app.db.write(|tx| Ok(tx.execute("UPDATE invitation SET expires_at = '2026-01-01T00:00:00.000Z'", [])?)).unwrap();
    assert!(!works(&mut guest, &second).await);

    // An administrator cannot change the address or the password, so the link stays; switching
    // the account off takes it away.
    admin.post(&invite, json!({ "email": "zofia@hub.dev" })).await;
    for change in [json!({ "email": "other@hub.dev" }), json!({ "password": "long enough" })] {
        assert_eq!(admin.refused(Method::PATCH, &format!("/api/users/{id}"), Some(change.clone())).await, StatusCode::FORBIDDEN, "{change}");
        assert!(works(&mut guest, &link_token(&resend)).await, "{change}");
    }
    admin.patch(&format!("/api/users/{id}"), json!({ "active": false })).await;
    assert!(!works(&mut guest, &link_token(&resend)).await);

    admin.post(&invite, json!({ "email": "zofia@hub.dev" })).await;
    admin.delete(&invite).await;
    assert!(!works(&mut guest, &link_token(&resend)).await);
    assert!(access(&mut admin, id).await["invitation"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn who_may_invite_whom_and_where() {
    let (app, mut admin, resend) = start().await;
    let id = imported(&app);
    let invite = format!("/api/users/{id}/invitation");
    connect(&mut admin).await;
    let (mut member, member_id) = admin.member("Anna Nowak", "anna@hub.dev").await;

    for (method, path, body) in [
        (Method::POST, invite.as_str(), Some(json!({ "email": "zofia@hub.dev" }))),
        (Method::DELETE, invite.as_str(), None),
        (Method::GET, "/api/admin/access", None),
        (Method::GET, "/api/admin/mail", None),
        (Method::PUT, "/api/admin/mail", Some(json!({ "from": "x@hub.dev" }))),
        (Method::PUT, "/api/admin/mail", Some(json!({ "transport": "smtp", "smtp": { "host": "localhost", "port": 25, "security": "none" } }))),
        (Method::POST, "/api/admin/mail/test", Some(json!({}))),
    ] {
        assert_eq!(member.refused(method, path, body).await, StatusCode::FORBIDDEN, "{path}");
    }

    for email in ["jira-1@imported.invalid", "somebody@example.com", "nobody", ""] {
        assert_eq!(admin.refused(Method::POST, &invite, Some(json!({ "email": email }))).await, StatusCode::BAD_REQUEST, "{email}");
    }

    assert_eq!(admin.refused(Method::PATCH, &format!("/api/users/{id}"), Some(json!({ "email": "anna@hub.dev" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(
        admin.refused(Method::POST, &format!("/api/users/{member_id}/invitation"), Some(json!({ "email": "a@hub.dev" }))).await,
        StatusCode::CONFLICT
    );
    assert_eq!(admin.refused(Method::POST, "/api/users/9999/invitation", Some(json!({ "email": "a@hub.dev" }))).await, StatusCode::NOT_FOUND);
    assert_eq!(resend.count(), 0);

    // An address another account has is sent to like any other (TEAM-62): the answer tells the
    // owner nothing about that account. Its reader learns it when they use the link.
    let sent = admin.post(&invite, json!({ "email": "ANNA@hub.dev" })).await;
    assert_eq!((&sent["kind"], &sent["email"]), (&json!("invite"), &json!("anna@hub.dev")));
    let mut guest = Client::new(build_router(app.clone()));
    let body = json!({ "token": link_token(&resend), "password": "long enough" });
    let (status, refused) = guest.send(Method::POST, "/api/invitations/accept", Some(body)).await;
    assert_eq!((status, &refused["error"]["message"]), (StatusCode::CONFLICT, &json!("Somebody already uses that e-mail address")));

    // The address was taken after the message had gone out.
    admin.post(&invite, json!({ "email": "zofia@hub.dev" })).await;
    admin.member("Somebody Else", "zofia@hub.dev").await;
    let body = json!({ "token": link_token(&resend), "password": "long enough" });
    let (status, refused) = guest.send(Method::POST, "/api/invitations/accept", Some(body)).await;
    assert_eq!((status, &refused["error"]["message"]), (StatusCode::CONFLICT, &json!("Somebody already uses that e-mail address")));

    // A test message goes to whoever asks, and nowhere else.
    admin.post("/api/admin/mail/test", json!({ "to": "zofia@hub.dev" })).await;
    let own = admin.get("/api/bootstrap").await["user"]["email"].clone();
    assert_eq!(resend.last()["to"], json!([own]));

    for from in ["TeamHub", "TeamHub <nobody>", "a@hub.dev\r\nBcc: b@hub.dev"] {
        assert_eq!(admin.refused(Method::PUT, "/api/admin/mail", Some(json!({ "from": from }))).await, StatusCode::BAD_REQUEST, "{from}");
    }

    let kept = admin.put("/api/admin/mail", json!({ "from": "other@hub.dev" })).await;
    assert_eq!((&kept["ready"], &kept["from"]), (&json!(true), &json!("other@hub.dev")));
    assert_eq!(admin.put("/api/admin/mail", json!({ "apiKey": "" })).await["ready"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_let_go_comes_back_without_their_old_tokens() {
    let (app, mut admin, resend) = start().await;
    connect(&mut admin).await;
    let (mut member, id) = admin.member("Anna Nowak", "anna@hub.dev").await;
    let token = member.post("/api/me/tokens", json!({ "name": "old" })).await["token"].as_str().unwrap().to_string();
    admin.patch(&format!("/api/users/{id}"), json!({ "active": false })).await;
    admin.post(&format!("/api/users/{id}/invitation"), json!({ "email": "anna@hub.dev" })).await;

    let mut guest = Client::new(build_router(app.clone()));
    guest.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "a new password" })).await;

    let mut old = Client { bearer: Some(token), ..Client::new(build_router(app.clone())) };
    assert_eq!(old.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_who_signed_in_before_is_invited_back_only_at_their_own_address() {
    let (app, mut admin, resend) = start().await;
    connect(&mut admin).await;
    let (_, id) = admin.member("Anna Nowak", "anna@hub.dev").await;
    let invite = format!("/api/users/{id}/invitation");
    admin.patch(&format!("/api/users/{id}"), json!({ "active": false })).await;

    // Otherwise whoever reads the other mailbox would take the account over.
    let (status, refused) = admin.send(Method::POST, &invite, Some(json!({ "email": "somebody@hub.dev" }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"]["message"], "This person has signed in before, so the invitation can only go to the address of their account");
    assert_eq!(resend.count(), 0);

    admin.post(&invite, json!({ "email": "Anna@hub.dev" })).await;
    let mut guest = Client::new(build_router(app.clone()));
    guest.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "a new password" })).await;
    assert_eq!(guest.get("/api/bootstrap").await["user"]["id"], id);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_password_is_set_through_a_link_in_the_persons_own_mailbox() {
    let (app, mut admin, resend) = start().await;
    let (mut anna, id) = admin.member("Anna Nowak", "anna@hub.dev").await;
    let link = format!("/api/users/{id}/password-link");
    let token = anna.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();

    // Without mail there is no way to send it, and the link is never shown instead.
    assert_eq!(admin.refused(Method::POST, &link, Some(json!({ "language": "pl" }))).await, StatusCode::CONFLICT);
    connect(&mut admin).await;
    assert_eq!(anna.refused(Method::POST, &link, Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(admin.refused(Method::POST, &format!("/api/users/{}/password-link", imported(&app)), Some(json!({}))).await, StatusCode::CONFLICT);

    let sent = admin.post(&link, json!({ "language": "pl" })).await;
    assert_eq!((&sent["kind"], &sent["email"]), (&json!("password"), &json!("anna@hub.dev")));
    assert!(!sent.to_string().contains("invite#"), "the administrator does not get the link: {sent}");
    assert_eq!(resend.last()["to"], json!(["anna@hub.dev"]));
    assert_eq!(resend.last()["subject"], "Ustaw nowe hasło do TeamHub");
    assert_eq!(access(&mut admin, id).await["invitation"]["kind"], "password");

    let mut guest = Client::new(build_router(app.clone()));
    let offer = guest.post("/api/invitations/offer", json!({ "token": link_token(&resend) })).await;
    assert_eq!((&offer["kind"], &offer["email"]), (&json!("password"), &json!("anna@hub.dev")));
    guest.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "a new password" })).await;

    let mut old = Client { bearer: Some(token), ..Client::new(build_router(app.clone())) };
    assert_eq!(old.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(anna.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    let mut again = Client::new(build_router(app.clone()));
    assert_eq!(
        again.refused(Method::POST, "/api/login", Some(json!({ "email": "anna@hub.dev", "password": "long enough" }))).await,
        StatusCode::UNAUTHORIZED
    );
    again.post("/api/login", json!({ "email": "anna@hub.dev", "password": "a new password" })).await;

    // Somebody switched off gets no link; the switch takes away one sent before.
    admin.post(&link, json!({})).await;
    admin.patch(&format!("/api/users/{id}"), json!({ "active": false })).await;
    assert_eq!(guest.refused(Method::POST, "/api/invitations/offer", Some(json!({ "token": link_token(&resend) }))).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::POST, &link, Some(json!({}))).await, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_runs_the_server_can_make_a_link_without_mail() {
    let (app, mut admin, resend) = start().await;
    admin.member("Anna Nowak", "anna@hub.dev").await;

    let link = hub_app::services::invitations::password_link_for_operator(&app, " ANNA@hub.dev ").unwrap();
    let token = link.strip_prefix("https://hub.example/invite#").expect("a link to this instance").to_string();
    assert_eq!(resend.count(), 0);

    let mut guest = Client::new(build_router(app.clone()));
    guest.post("/api/invitations/accept", json!({ "token": token, "password": "a new password" })).await;
    assert_eq!(guest.get("/api/bootstrap").await["user"]["email"], "anna@hub.dev", "the address stays as it was written");

    assert_eq!(hub_app::services::invitations::password_link_for_operator(&app, "nobody@hub.dev").unwrap_err().status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_password_ends_what_an_old_session_left_behind_and_a_link_to_an_old_address_dies() {
    let (app, mut admin, _resend) = start().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@hub.dev").await;
    let router = build_router(app.clone());

    // A session somebody else held said yes to an app that has not collected its token yet.
    let pairing = Client::new(router.clone()).post("/api/desktop/pairings", json!({ "name": "Not Anna's" })).await;
    anna.post(&format!("/api/desktop/pairings/{}/approve", pairing["code"].as_str().unwrap()), json!({})).await;

    let link = hub_app::services::invitations::password_link_for_operator(&app, "anna@hub.dev").unwrap();
    let token = link.rsplit('#').next().unwrap().to_string();
    let mut guest = Client::new(router.clone());
    guest.post("/api/invitations/accept", json!({ "token": token, "password": "a new password" })).await;

    let collect = format!("/api/desktop/pairings/{}/token", pairing["id"].as_str().unwrap());
    let (status, _) = Client::new(router.clone()).send(Method::POST, &collect, Some(json!({ "secret": pairing["secret"] }))).await;
    assert_eq!(status, StatusCode::GONE, "the app it said yes to gets no token");

    // A link to the address the account had, kept after the address changed: one that was on
    // its way to the old mailbox while its owner moved, or one made before the rule existed.
    guest.patch(&format!("/api/users/{anna_id}"), json!({ "email": "anna@new.dev", "currentPassword": "a new password" })).await;
    let stale = hub_app::services::invitations::password_link_for_operator(&app, "anna@new.dev").unwrap();
    let stale = stale.rsplit('#').next().unwrap().to_string();
    app.db.write(|tx| Ok(tx.execute("UPDATE password_link SET email = 'anna@hub.dev' WHERE user_id = ?1", [anna_id])?)).unwrap();
    let refused =
        Client::new(router).refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": stale, "password": "taken over" }))).await;
    assert_eq!(refused, StatusCode::NOT_FOUND);
}

/// Whoever reads the mailbox an invitation goes to signs in as its account: an owner who does not
/// administer the instance hands out no account that does (TEAM-62).
#[tokio::test(flavor = "multi_thread")]
async fn only_the_instances_administrator_invites_into_an_administrators_account() {
    let (app, mut admin, resend) = start().await;
    connect(&mut admin).await;
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@hub.dev").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let igor = admin.post("/api/users", json!({ "name": "Igor Operator", "email": "igor@hub.dev", "role": "admin" })).await;
    let invite = format!("/api/users/{}/invitation", igor["id"]);

    assert_eq!(anna.refused(Method::POST, &invite, Some(json!({ "email": "anna-alt@hub.dev" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(resend.count(), 0);
    admin.post(&invite, json!({ "email": "igor@hub.dev" })).await;
    assert_eq!(resend.last()["to"], json!(["igor@hub.dev"]));

    // Nor does a link an owner sent before the person was made an administrator still work.
    let (_, piotr_id) = admin.member("Piotr Nowak", "piotr@hub.dev").await;
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET password_hash = NULL WHERE id = ?1", [piotr_id])?)).unwrap();
    anna.post(&format!("/api/users/{piotr_id}/invitation"), json!({ "email": "anna-alt@hub.dev" })).await;
    let token = link_token(&resend);
    admin.patch(&format!("/api/users/{piotr_id}"), json!({ "role": "admin" })).await;
    let mut guest = Client::new(build_router(app.clone()));
    let (status, _) = guest.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "a new password" }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// An owner who does not administer the instance sends their people links and withdraws them;
/// setting up mail stays with the instance's administrator (TEAM-62).
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_who_does_not_run_the_instance_sends_links_but_does_not_set_up_mail() {
    let (_, mut admin, resend) = start().await;
    connect(&mut admin).await;
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@hub.dev").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let (_, piotr_id) = admin.member("Piotr Nowak", "piotr@hub.dev").await;

    let sent = anna.post(&format!("/api/users/{piotr_id}/password-link"), json!({ "language": "en" })).await;
    assert_eq!((&sent["kind"], &resend.last()["to"]), (&json!("password"), &json!(["piotr@hub.dev"])));
    anna.delete(&format!("/api/users/{piotr_id}/invitation")).await;
    assert_eq!(access(&mut anna, piotr_id).await["invitation"], Value::Null);

    assert_eq!(anna.refused(Method::POST, "/api/admin/mail/test", Some(json!({ "to": "anna@hub.dev" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(anna.refused(Method::DELETE, "/api/admin/mail/suppressed/piotr@hub.dev", None).await, StatusCode::FORBIDDEN);
}
