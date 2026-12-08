//! Mail about issues (TEAM-69): queued with the change, written and checked when it goes out.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::resend::Resend;
use common::{act_in, join_org, other_org, Client};
use hub_app::app::{set_org_setting, Actor};
use hub_app::services::outbox::{self, News, Postman};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct World {
    app: App,
    admin: Client,
    resend: Arc<Resend>,
    postman: Postman,
    /// How far the postman's clock is ahead of the real one.
    later: Arc<Mutex<chrono::Duration>>,
}

impl World {
    async fn start() -> Self {
        let (resend, url) = Resend::start();
        let directory = std::env::temp_dir().join(format!("team-hub-mail-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&directory);
        let config = Config { resend_url: url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) };
        let app = App::new(config, modules()).unwrap();
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(true).await;
        let later = Arc::new(Mutex::new(chrono::Duration::zero()));
        let clock = later.clone();
        let postman = Postman::new(&app, move || Utc::now() + *clock.lock().unwrap());

        Self { app, admin, resend, postman, later }
    }

    async fn connect(&mut self) {
        let saved = self.admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "Acme Works <hello@hub.dev>" })).await;
        assert_eq!(saved["ready"], true, "{saved}");
    }

    async fn assign(&mut self, key: &str, user_id: i64) {
        let (status, body) = self.admin.send(Method::PATCH, &format!("/api/issues/{key}"), Some(json!({ "assigneeId": user_id }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    fn round(&self) -> Duration {
        self.postman.round().unwrap()
    }

    fn sent(&self) -> Vec<Value> {
        self.resend.sent.lock().unwrap().iter().map(|(_, body)| body.clone()).collect()
    }

    fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
    }

    fn pass(&self, minutes: i64) {
        *self.later.lock().unwrap() += chrono::Duration::minutes(minutes);
    }
}

fn header<'a>(mail: &'a Value, name: &str) -> &'a str {
    mail["headers"][name].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assignment_is_mailed_once_in_the_persons_language_with_a_way_out() {
    let mut world = World::start().await;
    world.connect().await;
    let (mut ola, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    let saved = ola.patch("/api/me/mail", json!({ "language": "pl" })).await;
    assert_eq!(
        saved,
        json!({ "language": "pl", "ready": true, "kinds": { "agent": "now", "assigned": "now", "mention": "now", "watching": "now" } })
    );

    world.assign("WEB-1", ola_id).await;
    assert!(world.sent().is_empty(), "nothing goes out while the change is saved");

    world.round();
    world.round();

    let sent = world.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let mail = &sent[0];
    let summary = world.admin.get("/api/issues/WEB-1").await["summary"].as_str().unwrap().to_string();
    let text = mail["text"].as_str().unwrap();
    assert_eq!(mail["to"], json!(["ola@example.com"]));
    assert_eq!(mail["subject"], format!("[Acme Works] WEB-1: {summary}"));
    assert!(text.starts_with("Przypisano Ci zadanie WEB-1."), "{text}");
    assert!(text.contains("Od: Bartek Admin") && text.contains("https://hub.example/issue/WEB-1?org=1\n"), "the link names the organization: {text}");
    assert!(header(mail, "List-Unsubscribe").starts_with(&format!("<https://hub.example/api/mail/unsubscribe?user={ola_id}&kind=assigned&sig=")));
    assert_eq!(header(mail, "List-Unsubscribe-Post"), "List-Unsubscribe=One-Click");
    let head = world.resend.sent.lock().unwrap()[0].0.clone();
    assert!(head.iter().any(|line| line.to_lowercase().starts_with("idempotency-key: team-hub-mail-")), "{head:?}");

    // A mention in a comment, in English for somebody whose browser said so, quoting the comment.
    let (mut jan, _) = world.admin.member("Jan Kowal", "jan@example.com").await;
    jan.patch("/api/me/mail", json!({ "language": "en" })).await;
    world.admin.post("/api/issues/WEB-2/comments", json!({ "body": "Could @jan.kowal look at the totals?" })).await;
    world.round();

    let mention = world.sent().pop().unwrap();
    let text = mention["text"].as_str().unwrap();
    assert_eq!(mention["to"], json!(["jan@example.com"]));
    assert!(text.starts_with("You were mentioned in a comment on WEB-2."), "{text}");
    assert!(text.contains("“Could @jan.kowal look at the totals?”") && text.contains("From: Bartek Admin"), "{text}");

    // Editing a description tells only whoever the edit newly mentions.
    world.admin.patch("/api/issues/WEB-3", json!({ "description": "Totals for @jan.kowal" })).await;
    world.admin.patch("/api/issues/WEB-3", json!({ "description": "Totals for @jan.kowal, checked." })).await;
    world.admin.patch("/api/issues/WEB-3", json!({ "description": "Totals for @jan.kowal and @ola.nowak" })).await;
    world.round();

    let told: Vec<(Value, String)> =
        world.sent()[2..].iter().map(|mail| (mail["to"].clone(), mail["subject"].as_str().unwrap().to_string())).collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!((&told[0].0, &told[1].0), (&json!(["jan@example.com"]), &json!(["ola@example.com"])));
    assert_eq!(world.count("SELECT count(*) FROM notification WHERE kind = 'mention' AND text LIKE 'You were mentioned in WEB-3%'"), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_queued_for_ones_own_change_unwanted_news_or_without_a_sender() {
    let mut world = World::start().await;
    let (mut ola, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;

    world.assign("WEB-1", ola_id).await;
    world.connect().await;
    // Ola takes an issue herself.
    ola.patch("/api/issues/WEB-2", json!({ "assigneeId": ola_id })).await;
    // She wants no mail about assignments.
    let saved = ola.patch("/api/me/mail", json!({ "kinds": { "assigned": "off" } })).await;
    assert_eq!(saved["kinds"]["assigned"], "off");
    world.assign("WEB-3", ola_id).await;
    // Somebody imported who never signed in.
    let imported: i64 = world
        .app
        .db
        .write(|tx| {
            tx.execute("INSERT INTO user (email, name, role, active, color, created_at) VALUES ('zofia@example.com', 'Zofia', 'member', 1, '#fff', '2026-01-01')", [])?;
            let id = tx.last_insert_rowid();
            tx.execute("INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (1, ?1, 'member', 1, '2026-01-01')", [id])?;
            Ok(id)
        })
        .unwrap();
    world.assign("WEB-4", imported).await;
    world.round();

    assert_eq!(world.count("SELECT count(*) FROM mail_outbox"), 0);
    assert!(world.sent().is_empty());
    assert_eq!(
        world.count(&format!("SELECT count(*) FROM notification WHERE user_id = {ola_id} AND kind = 'assigned'")),
        2,
        "the app still tells her"
    );
    assert_eq!(ola.refused(Method::PATCH, "/api/me/mail", Some(json!({ "kinds": { "comment": "now" } }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(ola.refused(Method::PATCH, "/api/me/mail", Some(json!({ "language": "de" }))).await, StatusCode::BAD_REQUEST);

    // The agent reports with the requester's own token, from their runner: that is still news.
    world
        .app
        .write(Actor::user(ola_id), |tx| {
            let issue: i64 = tx.query_row("SELECT id FROM issue WHERE key = 'WEB-2'", [], |row| row.get(0))?;
            outbox::queue(tx, ola_id, "agent", issue, News { topic: "finished", excerpt: "Opened a pull request." })
        })
        .unwrap();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE kind = 'agent'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_mail_is_checked_again_when_it_goes_out() {
    let mut world = World::start().await;
    world.connect().await;
    let (_, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    let (_, jan_id) = world.admin.member("Jan Kowal", "jan@example.com").await;
    let (_, ewa_id) = world.admin.member("Ewa Lis", "ewa@example.com").await;

    world.assign("WEB-1", ola_id).await;
    world.assign("WEB-2", jan_id).await;
    world.admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret" })).await;
    world.admin.post("/api/issues", json!({ "projectKey": "SEC", "summary": "Payroll export", "assigneeId": ewa_id })).await;

    // Ola leaves assignment mail from the link in a mail; Jan's account is switched off.
    let link = {
        let mut client = Client::new(build_router(world.app.clone()));
        let url = outbox::unsubscribe_url(&world.app, ola_id, "assigned");
        let path = url.trim_start_matches("https://hub.example").to_string();
        let (status, _) = client.visit(&path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(world.count(&format!("SELECT count(*) FROM mail_preference WHERE user_id = {ola_id}")), 0, "opening the link changes nothing");
        let (status, _) = client
            .send_raw(&path, &[("content-type", "application/x-www-form-urlencoded".to_string())], b"List-Unsubscribe=One-Click".to_vec())
            .await;
        assert_eq!(status, StatusCode::OK);
        path
    };
    world.admin.patch(&format!("/api/users/{jan_id}"), json!({ "active": false })).await;
    // The project Ewa's issue is in becomes private, and she is not in it.
    world.admin.patch("/api/projects/SEC", json!({ "isPrivate": true })).await;
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox"), 3);
    world.round();

    assert!(world.sent().is_empty(), "{:?}", world.sent());
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE given_up_at IS NOT NULL AND sent_at IS NULL"), 3);
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE error = 'The person may no longer read the issue'"), 1);
    assert_eq!(world.count(&format!("SELECT count(*) FROM mail_preference WHERE user_id = {ola_id} AND kind = 'assigned' AND delivery = 'off'")), 1);

    // A link changed by hand, or made for another kind, does nothing.
    let mut client = Client::new(build_router(world.app.clone()));
    for broken in
        [link.replace("kind=assigned", "kind=mention"), link.replace(&format!("user={ola_id}"), &format!("user={jan_id}")), format!("{link}00")]
    {
        let (status, _) = client.send_raw(&broken, &[], Vec::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{broken}");
    }
    assert_eq!(world.count("SELECT count(*) FROM mail_preference"), 1);
}

/// Who hears about a private project goes by the role in its organization (TEAM-62): its owner
/// does, though she is not in the project, and the instance's administrator, who is only a member
/// there, does not.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_hears_about_a_private_project_and_the_instances_administrator_who_is_only_a_member_does_not() {
    let mut world = World::start().await;
    world.connect().await;
    let (mut olga, olga_id) = other_org(&world.app, &mut world.admin, "Olga Other", "olga@other.example").await;
    let mut people = Vec::new();

    for (name, email) in [("Piotr Other", "piotr@other.example"), ("Igor Operator", "igor@example.com")] {
        let id = olga.post("/api/users", json!({ "name": name, "email": email, "password": "long enough" })).await["id"].as_i64().unwrap();
        let mut client = Client::new(build_router(world.app.clone()));
        client.post("/api/login", json!({ "email": email, "password": "long enough" })).await;
        people.push((client, id));
    }

    let (mut igor, igor_id) = people.pop().unwrap();
    let (mut piotr, _) = people.pop().unwrap();
    world.app.db.write(|tx| Ok(tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [igor_id])?)).unwrap();
    assert_eq!(igor.get("/api/bootstrap").await["user"]["role"], "admin");

    piotr.post("/api/projects", json!({ "key": "OTH", "name": "Other things", "isPrivate": true })).await;
    piotr.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Buy the competitor" })).await;
    piotr.patch("/api/issues/OTH-1", json!({ "assigneeId": igor_id })).await;
    piotr.post("/api/issues/OTH-1/comments", json!({ "body": "@igor.operator would know the price" })).await;
    piotr.patch("/api/issues/OTH-1", json!({ "assigneeId": olga_id })).await;

    assert_eq!(igor.get("/api/notifications").await, json!([]));
    assert_eq!(world.count(&format!("SELECT count(*) FROM notification WHERE user_id = {igor_id}")), 0, "nothing is written for him either");
    let told = olga.get("/api/notifications").await;
    assert_eq!(told.as_array().map(Vec::len), Some(1), "{told}");

    world.round();
    world.round();
    let sent: Vec<Value> = world.sent().iter().map(|mail| mail["to"].clone()).collect();
    assert_eq!(sent, [json!(["olga@other.example"])]);
    let given_up = world.count(&format!(
        "SELECT count(*) FROM mail_outbox WHERE user_id = {igor_id} AND sent_at IS NULL AND error = 'The person may no longer read the issue'"
    ));
    assert!(given_up > 0 && given_up == world.count(&format!("SELECT count(*) FROM mail_outbox WHERE user_id = {igor_id}")), "{given_up}");
}

/// Somebody taken out of an organization is mailed nothing more about its issues (TEAM-62), though
/// they reported one and can still sign in to another organization: what is queued for them is
/// given up when it goes out, since they may no longer read the issue.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_member_is_mailed_nothing_more_about_the_organizations_issues() {
    let mut world = World::start().await;
    world.connect().await;
    let (mut olga, _) = other_org(&world.app, &mut world.admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let (_, bart_id) = world.admin.member("Bart Both", "bart@example.com").await;
    join_org(&world.app, 2, bart_id);
    let mut bart = Client::new(build_router(world.app.clone()));
    bart.post("/api/login", json!({ "email": "bart@example.com", "password": "long enough" })).await;
    act_in(&world.app, bart_id, 2);

    // While he is one of its people, he hears of his issue.
    bart.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Reported by Bart" })).await;
    olga.patch("/api/issues/OTH-1", json!({ "assigneeId": bart_id })).await;
    world.round();
    let to_bart = |world: &World| world.sent().iter().filter(|mail| mail["to"] == json!(["bart@example.com"])).count();
    assert_eq!(to_bart(&world), 1);
    let letter = world.sent().into_iter().find(|mail| mail["to"] == json!(["bart@example.com"])).unwrap();
    assert!(letter["text"].as_str().unwrap().contains("https://hub.example/issue/OTH-1?org=2\n"), "the link names the issue's organization: {letter}");

    olga.delete(&format!("/api/users/{bart_id}/membership")).await;
    let done = olga.get("/api/projects/OTH").await["statuses"].as_array().unwrap().iter().find(|status| status["category"] == "done").unwrap()["id"].clone();
    olga.patch("/api/issues/OTH-1", json!({ "statusId": done })).await;
    olga.post("/api/issues/OTH-1/comments", json!({ "body": "Done, @bart.both" })).await;
    world.pass(60);
    world.round();
    world.round();

    assert_eq!(to_bart(&world), 1, "nothing more went to him");
    assert_eq!(world.count(&format!("SELECT count(*) FROM mail_outbox WHERE user_id = {bart_id} AND sent_at IS NULL AND given_up_at IS NULL")), 0, "nothing waits for him either");
}

#[tokio::test(flavor = "multi_thread")]
async fn resend_trouble_is_tried_again_later_and_a_request_to_slow_down_pauses_the_queue() {
    let mut world = World::start().await;
    world.connect().await;
    let (_, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;

    // Resend fails: the try counts, and the mail waits a minute.
    world.assign("WEB-1", ola_id).await;
    world.resend.answer(500, json!({ "message": "Internal error" }));
    world.round();
    world.round();
    assert_eq!(world.resend.count(), 1, "not asked again before its time");
    assert_eq!(world.count("SELECT attempts FROM mail_outbox"), 1);
    world.pass(2);
    world.round();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE sent_at IS NOT NULL"), 1);

    // Too many requests: the whole queue waits as long as Resend says, and no try is counted.
    world.assign("WEB-2", ola_id).await;
    world.resend.answer(429, json!({ "name": "rate_limit_exceeded", "message": "Too many requests" }));
    assert_eq!(world.round(), Duration::from_secs(1));
    assert_eq!(world.count("SELECT attempts FROM mail_outbox WHERE sent_at IS NULL"), 0);
    world.resend.answer(429, json!({ "name": "daily_quota_exceeded", "message": "You have reached your daily email sending quota" }));
    assert_eq!(world.round(), Duration::from_secs(3600));
    world.round();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE sent_at IS NOT NULL"), 2);

    // A revoked key or an unverified domain pauses the queue and loses nothing.
    world.resend.answer(403, json!({ "name": "validation_error", "message": "The hub.dev domain is not verified" }));
    world.assign("WEB-5", ola_id).await;
    assert_eq!(world.round(), Duration::from_secs(300));
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE sent_at IS NULL AND given_up_at IS NULL AND attempts = 0"), 1);
    world.round();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE sent_at IS NULL"), 0);

    // A mail Resend refuses for good is given up at once.
    world.assign("WEB-3", ola_id).await;
    world.resend.answer(422, json!({ "message": "Invalid `to` field" }));
    world.round();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE given_up_at IS NOT NULL AND error LIKE '%Invalid%'"), 1);

    // A month on, the table forgets them; nothing waiting is lost.
    world.assign("WEB-4", ola_id).await;
    world
        .app
        .db
        .write(|connection| {
            Ok(connection
                .execute("UPDATE mail_outbox SET next_attempt_at = '2999-01-01T00:00:00.000Z' WHERE sent_at IS NULL AND given_up_at IS NULL", [])?)
        })
        .unwrap();
    world.pass(31 * 24 * 60);
    world.round();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox"), 1);
}

/// Signs an event the way Resend does (Standard Webhooks): HMAC-SHA256 of `id.timestamp.body`.
fn signed_event(key: &[u8], id: &str, timestamp: i64, body: &Value) -> (Vec<(&'static str, String)>, Vec<u8>) {
    use base64::Engine;
    use hmac::{Hmac, Mac};

    let body = body.to_string().into_bytes();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key).unwrap();
    mac.update(format!("{id}.{timestamp}.").as_bytes());
    mac.update(&body);
    let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    let headers = vec![
        ("svix-id", id.to_string()),
        ("svix-timestamp", timestamp.to_string()),
        ("svix-signature", format!("v1,bm90IHRoaXMgb25l v1,{signature}")),
    ];

    (headers, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bounce_or_a_spam_report_from_resend_stops_mail_to_the_address() {
    use base64::Engine;

    let mut world = World::start().await;
    world.connect().await;
    let (_, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    let key = b"a webhook key of some length";
    let secret = format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(key));

    assert_eq!(
        world.admin.refused(Method::PUT, "/api/admin/mail", Some(json!({ "webhookSecret": "re_not_a_webhook_secret" }))).await,
        StatusCode::BAD_REQUEST
    );
    let saved = world.admin.put("/api/admin/mail", json!({ "webhookSecret": secret })).await;
    assert_eq!(saved["webhookUrl"], "https://hub.example/api/mail/resend");
    assert!(saved["webhookHint"].is_string() && !saved.to_string().contains(&secret), "{saved}");

    let now = Utc::now().timestamp();
    let bounced = |to: &str, kind: &str| json!({ "type": "email.bounced", "data": { "to": [to], "bounce": { "type": kind, "message": "Mailbox does not exist" } } });
    let post = |(headers, body): (Vec<(&'static str, String)>, Vec<u8>)| {
        let mut resend = Client::new(build_router(world.app.clone()));
        async move { resend.send_raw("/api/mail/resend", &headers, body).await.0 }
    };

    // Not signed with the secret, signed long ago, or signed for another body: refused.
    assert_eq!(post(signed_event(b"another key", "msg_1", now, &bounced("ola@example.com", "Permanent"))).await, StatusCode::UNAUTHORIZED);
    assert_eq!(post(signed_event(key, "msg_2", now - 3600, &bounced("ola@example.com", "Permanent"))).await, StatusCode::UNAUTHORIZED);
    let (headers, _) = signed_event(key, "msg_3", now, &bounced("ola@example.com", "Permanent"));
    assert_eq!(post((headers, bounced("jan@example.com", "Permanent").to_string().into_bytes())).await, StatusCode::UNAUTHORIZED);
    assert_eq!(world.count("SELECT count(*) FROM mail_suppression"), 0);

    // A full mailbox is no reason; a mailbox that does not exist and a spam report are.
    assert_eq!(post(signed_event(key, "msg_4", now, &bounced("ola@example.com", "Temporary"))).await, StatusCode::OK);
    assert_eq!(world.count("SELECT count(*) FROM mail_suppression"), 0);
    assert_eq!(post(signed_event(key, "msg_5", now, &bounced("Ola Nowak <OLA@example.com>", "Permanent"))).await, StatusCode::OK);
    assert_eq!(
        post(signed_event(key, "msg_6", now, &json!({ "type": "email.complained", "data": { "to": ["jan@example.com"] } }))).await,
        StatusCode::OK
    );
    assert_eq!(
        post(signed_event(key, "msg_7", now, &json!({ "type": "email.delivered", "data": { "to": ["ewa@example.com"] } }))).await,
        StatusCode::OK
    );

    let settings = world.admin.get("/api/admin/mail").await;
    let suppressed: Vec<(&str, &str)> =
        settings["suppressed"].as_array().unwrap().iter().map(|one| (one["email"].as_str().unwrap(), one["reason"].as_str().unwrap())).collect();
    assert_eq!(suppressed.len(), 2, "{settings}");
    assert!(suppressed.contains(&("OLA@example.com", "bounced")) && suppressed.contains(&("jan@example.com", "complained")), "{suppressed:?}");

    // Mail to Ola is held back, and goes again once an administrator lifts the stop.
    world.assign("WEB-1", ola_id).await;
    world.round();
    assert!(world.sent().is_empty());
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE error = 'Mail to this address bounced or was reported as spam'"), 1);

    let lifted = world.admin.delete("/api/admin/mail/suppressed/ola@example.com").await;
    assert_eq!(lifted["suppressed"].as_array().unwrap().len(), 1, "{lifted}");
    world.assign("WEB-2", ola_id).await;
    world.round();
    assert_eq!(world.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_few_minutes_of_changes_in_a_watched_issue_come_in_one_mail() {
    let mut world = World::start().await;
    world.connect().await;
    let (_, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    let (mut jan, jan_id) = world.admin.member("Jan Kowal", "jan@example.com").await;
    let done: (i64, String) = world
        .app
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT s.id, s.name FROM status s JOIN project p ON p.id = s.project_id WHERE p.key = 'WEB' AND s.category = 'done' ORDER BY s.position LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap();

    // Ola watches WEB-1 from the moment it is assigned to her.
    world.assign("WEB-1", ola_id).await;
    world.round();
    assert_eq!(world.sent().len(), 1, "the assignment itself goes at once");

    world.admin.post("/api/issues/WEB-1/comments", json!({ "body": "Totals look off." })).await;
    world.admin.post("/api/issues/WEB-1/comments", json!({ "body": "Fixed the rounding." })).await;
    world.admin.patch("/api/issues/WEB-1", json!({ "statusId": done.0 })).await;
    world.round();
    assert_eq!(world.sent().len(), 1, "the changes wait a few minutes for one another");

    world.pass(6);
    world.round();
    let sent = world.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    let text = sent[1]["text"].as_str().unwrap();
    assert_eq!(sent[1]["to"], json!(["ola@example.com"]));
    assert!(text.starts_with("Changes in WEB-1 (3)."), "{text}");
    assert!(text.contains("Comment: “Totals look off.”") && text.contains("Comment: “Fixed the rounding.”"), "{text}");
    assert!(text.contains(&format!("Status: {}", done.1)) && text.contains("From: Bartek Admin"), "{text}");
    assert!(sent[1]["headers"]["List-Unsubscribe"].as_str().unwrap().contains("kind=watching"));

    // What comes after the mail is tried waits for a mail of its own.
    world.admin.post("/api/issues/WEB-1/comments", json!({ "body": "One more thing." })).await;
    world.pass(6);
    world.round();
    let last = world.sent().pop().unwrap();
    assert!(last["text"].as_str().unwrap().starts_with("A change in WEB-1."), "{last}");

    // Jan reported WEB-3 and stopped watching it: he still hears where it went.
    world
        .app
        .db
        .write(|tx| {
            tx.execute("UPDATE issue SET reporter_id = ?1 WHERE key = 'WEB-3'", [jan_id])?;
            tx.execute("DELETE FROM watcher WHERE user_id = ?1", [jan_id])?;
            Ok(())
        })
        .unwrap();
    world.admin.patch("/api/issues/WEB-3", json!({ "statusId": done.0 })).await;
    world.pass(6);
    world.round();
    let reported = world.sent().pop().unwrap();
    assert_eq!(reported["to"], json!(["jan@example.com"]));
    assert!(reported["text"].as_str().unwrap().contains(&format!("Status: {}", done.1)), "{reported}");

    // Somebody who wants no such mail gets none, and a change one makes oneself is no news.
    jan.patch("/api/me/mail", json!({ "kinds": { "watching": "off" } })).await;
    let count = world.sent().len();
    world.admin.post("/api/issues/WEB-3/comments", json!({ "body": "Reopening soon." })).await;
    jan.post("/api/issues/WEB-1/comments", json!({ "body": "Seen." })).await;
    world.pass(6);
    world.round();
    let after: Vec<Value> = world.sent()[count..].to_vec();
    assert!(after.iter().all(|mail| mail["to"] != json!(["jan@example.com"])), "{after:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_of_another_organization_gets_a_daily_summary_by_its_schedule_too() {
    let mut world = World::start().await;
    world.connect().await;
    let (mut ola, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    ola.patch("/api/me/mail", json!({ "kinds": { "assigned": "digest" } })).await;
    world.assign("WEB-1", ola_id).await;
    // Ola and her project go over to the other organization: one sees only what is in one's own.
    world
        .app
        .db
        .write(|tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Tokyo', 'tokyo', '2026-01-01')", [])?;
            tx.execute("UPDATE org_member SET org_id = 2 WHERE user_id = ?1", [ola_id])?;
            tx.execute("UPDATE project SET org_id = 2 WHERE key = 'WEB'", [])?;
            set_org_setting(tx, 2, "schedule", &json!({ "morning": "07:30", "afternoon": "16:00", "timezone": "Asia/Tokyo", "weekdaysOnly": false }))
        })
        .unwrap();

    world.round();
    world.round();

    let sent = world.sent();
    assert_eq!(sent.len(), 1, "a person whose only organization is not the first still gets a summary");
    let text = sent[0]["text"].as_str().unwrap();
    assert!(text.contains("https://hub.example/issue/WEB-1?org=2\n"), "the link names the issue's organization: {text}");
    assert!(sent[0]["html"].as_str().unwrap().contains("href=\"https://hub.example/issue/WEB-1?org=2\""), "{}", sent[0]["html"]);
}

/// A member of two organizations gets one summary of both: the same key in each is another issue,
/// and each link names the organization of its own, not the person's first one.
#[tokio::test(flavor = "multi_thread")]
async fn one_summary_of_two_organizations_names_each_issues_own() {
    let mut world = World::start().await;
    world.connect().await;
    let (mut olga, _) = other_org(&world.app, &mut world.admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "WEB", "name": "Their web" })).await;
    olga.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Their first" })).await;
    let (mut bart, bart_id) = world.admin.member("Bart Both", "bart@example.com").await;
    join_org(&world.app, 2, bart_id);
    bart.patch("/api/me/mail", json!({ "kinds": { "assigned": "digest" } })).await;

    world.assign("WEB-1", bart_id).await;
    olga.patch("/api/issues/WEB-1", json!({ "assigneeId": bart_id })).await;
    world.round();
    world.round();

    let sent = world.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (text, html) = (sent[0]["text"].as_str().unwrap(), sent[0]["html"].as_str().unwrap());
    assert_eq!(sent[0]["subject"], "[Acme Works] Daily summary: 2 issues");
    for org in [1, 2] {
        assert!(text.contains(&format!("https://hub.example/issue/WEB-1?org={org}\n")), "{text}");
        assert!(html.contains(&format!("href=\"https://hub.example/issue/WEB-1?org={org}\"")), "{html}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daily_summary_counts_the_days_unread_news_of_the_kinds_chosen_for_it() {
    let mut world = World::start().await;
    world.connect().await;
    let (mut ola, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    let saved = ola.patch("/api/me/mail", json!({ "kinds": { "assigned": "digest", "watching": "digest" } })).await;
    assert_eq!((&saved["kinds"]["assigned"], &saved["kinds"]["mention"]), (&json!("digest"), &json!("now")));
    let done: String = world
        .app
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT s.name FROM status s JOIN project p ON p.id = s.project_id WHERE p.key = 'WEB' AND s.category = 'done' ORDER BY s.position LIMIT 1",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    let done_id: i64 =
        world.app.read(|connection| Ok(connection.query_row("SELECT id FROM status WHERE name = ?1 LIMIT 1", [&done], |row| row.get(0))?)).unwrap();

    world.assign("WEB-1", ola_id).await;
    world.admin.post("/api/issues/WEB-1/comments", json!({ "body": "Totals look off." })).await;
    world.admin.post("/api/issues/WEB-1/comments", json!({ "body": "Fixed." })).await;
    world.admin.patch("/api/issues/WEB-1", json!({ "statusId": done_id })).await;
    // What she has read in the app already is no news.
    world.assign("WEB-2", ola_id).await;
    world.app.db.write(|tx| Ok(tx.execute("UPDATE notification SET read_at = created_at WHERE text LIKE 'WEB-2%'", [])?)).unwrap();
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox"), 0, "nothing of it goes at once");

    world.round();
    world.round();
    let sent = world.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let text = sent[0]["text"].as_str().unwrap();
    assert_eq!(sent[0]["subject"], "[Acme Works] Daily summary: 1 issue");
    assert!(text.contains(&format!("WEB-1 ")) && text.contains(&format!("assigned to you · comments: 2 · status now: {done}")), "{text}");
    assert!(!text.contains("WEB-2"), "{text}");
    assert!(text.contains("https://hub.example/issue/WEB-1?org=1\n"), "each link names the issue's organization: {text}");
    assert!(sent[0]["html"].as_str().unwrap().contains("href=\"https://hub.example/issue/WEB-1?org=1\""), "{}", sent[0]["html"]);
    assert!(sent[0]["headers"]["List-Unsubscribe"].as_str().unwrap().contains("kind=digest"));

    // The next day's summary tells only what came since; a day with nothing sends nothing.
    world.admin.post("/api/issues/WEB-1/comments", json!({ "body": "One more." })).await;
    world.pass(24 * 60);
    world.round();
    let next = world.sent().pop().unwrap();
    assert!(next["text"].as_str().unwrap().contains("comments: 1") && world.sent().len() == 2, "{next}");
    world.pass(24 * 60);
    world.round();
    assert_eq!(world.sent().len(), 2);

    // The summary's own link stops every kind that comes in it, and nothing else.
    let url = outbox::unsubscribe_url(&world.app, ola_id, "digest");
    let mut client = Client::new(build_router(world.app.clone()));
    let (status, _) = client.send_raw(url.trim_start_matches("https://hub.example"), &[], Vec::new()).await;
    assert_eq!(status, StatusCode::OK);
    let kinds = ola.get("/api/me/mail").await["kinds"].clone();
    assert_eq!(kinds, json!({ "agent": "now", "assigned": "off", "mention": "now", "watching": "off" }));
}
