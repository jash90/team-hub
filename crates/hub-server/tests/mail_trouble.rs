//! Why mail stands still (TEAM-179): what Settings → E-mail tells the instance's administrator once
//! a mail was refused, whether the queue sent it or a request did, and when it stops telling it.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::resend::Resend;
use common::Client;
use hub_app::services::outbox::Postman;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An instance that sends mail through `resend_url`, and its administrator.
async fn start(resend_url: String) -> (App, Client) {
    let directory = std::env::temp_dir().join(format!("team-hub-trouble-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { resend_url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(true).await;
    let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!((&saved["ready"], &saved["trouble"]), (&json!(true), &Value::Null), "{saved}");

    (app, admin)
}

async fn start_with_resend() -> (App, Client, Arc<Resend>) {
    let (resend, url) = Resend::start();
    let (app, admin) = start(url).await;

    (app, admin, resend)
}

async fn trouble(admin: &mut Client) -> Value {
    admin.get("/api/admin/mail").await["trouble"].clone()
}

async fn assign(admin: &mut Client, key: &str, user_id: i64) {
    let (status, body) = admin.send(Method::PATCH, &format!("/api/issues/{key}"), Some(json!({ "assigneeId": user_id }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn refused_key() -> Value {
    json!({ "statusCode": 401, "name": "validation_error", "message": "API key is invalid" })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_says_why_it_stands_still_until_a_mail_gets_through() {
    let (app, mut admin, resend) = start_with_resend().await;
    let (_, ola_id) = admin.member("Ola Nowak", "ola@example.com").await;
    let postman = Postman::new(&app, Utc::now);

    // Resend sets the pace: a second's wait is no trouble.
    assign(&mut admin, "WEB-1", ola_id).await;
    resend.answer(429, json!({ "name": "rate_limit_exceeded", "message": "Too many requests" }));
    assert_eq!(postman.round().unwrap(), Duration::from_secs(1));
    assert_eq!(trouble(&mut admin).await, Value::Null);

    resend.answer(403, json!({ "name": "validation_error", "message": "The hub.dev domain is not verified" }));
    assert_eq!(postman.round().unwrap(), Duration::from_secs(300));
    let first = trouble(&mut admin).await;
    assert_eq!((&first["cause"], &first["said"]), (&json!("sender"), &json!("Resend did not send the message: The hub.dev domain is not verified")));

    // Another reason later: since when is still the first refusal.
    resend.answer(401, refused_key());
    postman.round().unwrap();
    let second = trouble(&mut admin).await;
    assert_eq!((&second["cause"], &second["said"]), (&json!("key"), &json!("Resend did not send the message: API key is invalid")));
    assert_eq!(second["since"], first["since"]);

    // One mail refused for its own address neither ends the trouble nor makes one.
    resend.answer(422, json!({ "name": "validation_error", "message": "Invalid `to` field" }));
    postman.round().unwrap();
    assert_eq!(trouble(&mut admin).await, second);
    assign(&mut admin, "WEB-2", ola_id).await;
    postman.round().unwrap();
    assert_eq!(trouble(&mut admin).await, Value::Null, "a mail got through");
    assign(&mut admin, "WEB-3", ola_id).await;
    resend.answer(422, json!({ "name": "validation_error", "message": "Invalid `to` field" }));
    postman.round().unwrap();
    assert_eq!(trouble(&mut admin).await, Value::Null);

    // The day's quota stops the mail for an hour at a time.
    assign(&mut admin, "WEB-4", ola_id).await;
    resend.answer(429, json!({ "name": "daily_quota_exceeded", "message": "You have exceeded your daily email sending quota." }));
    postman.round().unwrap();
    let quota = trouble(&mut admin).await;
    assert_eq!(quota["cause"], "other");
    assert!(quota["said"].as_str().unwrap().ends_with("daily email sending quota."), "{quota}");
    postman.round().unwrap();
    assert_eq!(trouble(&mut admin).await, Value::Null);

    // The sender is the same in every mail, so a refusal of it is trouble, unlike one of the
    // recipient: the queue waits, and the mail goes once the sender is taken.
    assign(&mut admin, "WEB-7", ola_id).await;

    for status in [400, 422] {
        resend.answer(status, json!({ "name": "validation_error", "message": "Invalid `from` field" }));
        assert_eq!(postman.round().unwrap(), Duration::from_secs(300));
        assert_eq!(trouble(&mut admin).await["cause"], "sender");
    }

    let asked = resend.count();
    postman.round().unwrap();
    assert!(resend.count() == asked + 1 && resend.last()["subject"].as_str().unwrap().contains("WEB-7"), "{}", resend.last());
    assert_eq!(trouble(&mut admin).await, Value::Null);

    // So is a server that fails, or an address where something else answers.
    for (status, key) in [(500, "WEB-5"), (404, "WEB-6")] {
        assign(&mut admin, key, ola_id).await;
        resend.answer(status, json!({}));
        postman.round().unwrap();
        let failed = trouble(&mut admin).await;
        assert_eq!((&failed["cause"], &failed["said"]), (&json!("other"), &json!(format!("Resend did not send the message: HTTP {status}"))));
    }
}

/// On a new instance the queue has nothing to send, so a wrong key shows in mail that a request
/// sends: here an invitation.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_that_did_not_go_out_tells_the_administrator_alone() {
    let (_, mut admin, resend) = start_with_resend().await;
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@hub.dev").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let zofia = json!({ "name": "Zofia Maj", "email": "zofia@hub.dev" });

    resend.answer(401, refused_key());
    assert_eq!(anna.refused(Method::POST, "/api/invitations", Some(zofia.clone())).await, StatusCode::BAD_GATEWAY);
    assert_eq!(trouble(&mut admin).await["cause"], "key");

    // Owners and members learn from their own screens only whether mail is set up.
    assert_eq!(anna.refused(Method::GET, "/api/admin/mail", None).await, StatusCode::FORBIDDEN);
    assert_eq!(anna.get("/api/invitations/ready").await, json!({ "ready": true, "invitesOnly": false }));
    assert!(!anna.get("/api/me/mail").await.to_string().contains("API key"));

    anna.post("/api/invitations", zofia).await;
    assert_eq!(trouble(&mut admin).await, Value::Null, "the invitation got through");

    // Tried twice, and taken the second time: nothing stands still.
    resend.answer(500, json!({ "name": "application_error", "message": "An unexpected error occurred." }));
    admin.post("/api/admin/mail/test", json!({})).await;
    assert_eq!(trouble(&mut admin).await, Value::Null);
}

/// A key that is not even written as one, such as one pasted with its quotes, Resend refuses with
/// 400, as it does a mail with a wrong field. The queue gives up such a mail, but not for the key.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_is_not_written_as_one_is_a_refused_key_too() {
    let (app, mut admin, resend) = start_with_resend().await;
    let (_, ola_id) = admin.member("Ola Nowak", "ola@example.com").await;
    let postman = Postman::new(&app, Utc::now);
    let refused = json!({ "statusCode": 400, "name": "validation_error", "message": "API key is invalid" });

    resend.answer(400, refused.clone());
    assert_eq!(admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    let told = trouble(&mut admin).await;
    assert_eq!((&told["cause"], &told["said"]), (&json!("key"), &json!("Resend did not send the message: API key is invalid")));
    admin.put("/api/admin/mail", json!({ "apiKey": "\"re_another_5678\"" })).await;

    // The queue waits and loses nothing.
    assign(&mut admin, "WEB-1", ola_id).await;
    resend.answer(400, refused);
    assert_eq!(postman.round().unwrap(), Duration::from_secs(300));
    assert_eq!(trouble(&mut admin).await["cause"], "key");
    let asked = resend.count();
    postman.round().unwrap();
    assert_eq!((resend.count(), &resend.last()["to"]), (asked + 1, &json!(["ola@example.com"])), "the same mail goes once the key is taken");
    assert_eq!(trouble(&mut admin).await, Value::Null);

    // Another 400 is about the one mail.
    assign(&mut admin, "WEB-2", ola_id).await;
    resend.answer(400, json!({ "statusCode": 400, "name": "validation_error", "message": "Invalid `to` field" }));
    assert_eq!(postman.round().unwrap(), Duration::from_secs(1));
    assert_eq!(trouble(&mut admin).await, Value::Null);
}

/// The link for a forgotten password is mailed after the answer, so nobody who asks hears that it
/// did not go.
#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_passwords_link_that_did_not_go_out_tells_the_administrator() {
    let (_, mut admin, resend) = start_with_resend().await;
    let (mut anna, _) = admin.member("Anna Nowak", "anna@hub.dev").await;
    resend.answer(401, refused_key());
    anna.post("/api/password-reset", json!({ "email": "anna@hub.dev" })).await;

    for _ in 0..600 {
        if trouble(&mut admin).await["cause"] == "key" {
            return;
        }

        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    panic!("the refused key did not show within 15 seconds");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_connection_and_a_key_that_cannot_be_read_are_told_apart() {
    // Nothing listens there.
    let (app, mut admin) = start("http://127.0.0.1:9".to_string()).await;
    assert_eq!(admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    let unreachable = trouble(&mut admin).await;
    assert_eq!(unreachable["cause"], "connection");
    assert!(unreachable["said"].as_str().unwrap().starts_with("Could not reach Resend: "), "{unreachable}");

    // As after a start with another TEAM_HUB_SECRET_KEY.
    app.db.write(|tx| Ok(tx.execute("UPDATE secret SET sealed = x'00' WHERE name = 'mail:resend'", [])?)).unwrap();
    assert_eq!(admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({}))).await, StatusCode::INTERNAL_SERVER_ERROR);
    let unread = trouble(&mut admin).await;
    assert_eq!((&unread["cause"], &unread["said"]), (&json!("key"), &json!("the stored secret \"mail:resend\" cannot be read with this instance key")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_key_or_sender_starts_afresh_and_nothing_else_does() {
    use base64::Engine;

    let (_, mut admin, resend) = start_with_resend().await;
    let webhook = format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(b"a webhook key of some length"));

    for renewed in [json!({ "apiKey": "re_another_5678" }), json!({ "from": "TeamHub <hello@other.dev>" }), json!({ "apiKey": "" })] {
        resend.answer(401, refused_key());
        admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({}))).await;
        // The form sends the sender whatever was changed in it.
        let from = admin.get("/api/admin/mail").await["from"].clone();
        let kept = admin.put("/api/admin/mail", json!({ "from": from, "webhookSecret": webhook })).await;
        assert_eq!(kept["trouble"]["cause"], "key", "{kept}");
        let saved = admin.put("/api/admin/mail", renewed.clone()).await;
        assert_eq!(saved["trouble"], Value::Null, "{renewed}");
    }
}

/// The administrator sees nothing of what organizations write and to whom, however the answer
/// repeats it.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_said_names_no_recipient_quotes_no_mail_and_is_cut() {
    let (_, mut admin, resend) = start_with_resend().await;
    let to = admin.get("/api/bootstrap").await["user"]["email"].as_str().unwrap().to_string();
    let (name, domain) = to.split_once('@').unwrap();

    for written in [
        to.clone(),
        to.to_uppercase(),
        format!("<{to}>,"),
        format!("https://resend.com/emails?to={name}%40{domain}"),
        format!("{name}%2540{domain}"),
        format!("&lt;{name}&#64;{domain}&gt;"),
        format!("{name}&#X40;{domain}"),
        format!("{name}\\u0040{domain}"),
        format!("\"{name}\"@{domain}"),
        // As mail servers write addresses, with what their directory knows of the person.
        format!("<{to}>:"),
        format!("\"{name} of the \\\"house\\\"\"@{domain}"),
        format!("\"Bartek Admin\" <{to}>"),
        format!("\"Bartek Admin\"<{name}%40{domain}>"),
    ] {
        resend.answer(401, json!({ "message": format!("No mail to {written} with this key") }));
        admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({}))).await;
        assert_eq!(trouble(&mut admin).await["said"], "Resend did not send the message: No mail to [address] with this key", "{written}");
    }

    resend.answer(401, json!({ "message": "“A test message from TeamHub” was not sent" }));
    admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({ "language": "en" }))).await;
    assert_eq!(trouble(&mut admin).await["said"], "Resend did not send the message: “[subject]” was not sent");

    // The cut would fall inside the address.
    let start = "Resend did not send the message: ".len();
    resend.answer(401, json!({ "message": format!("{} {to} {}", "x".repeat(300 - start - 4), "y".repeat(5000)) }));
    admin.refused(Method::POST, "/api/admin/mail/test", Some(json!({}))).await;
    let said = trouble(&mut admin).await["said"].as_str().unwrap().to_string();
    assert!(said.chars().count() == 300 && said.ends_with(" [a…") , "{said}");
}
