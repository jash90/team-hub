//! A message of the instance's administrator to every account or to owners (TEAM-200): who gets it, that
//! it goes once and goes on after a restart, and the record of whom it reached.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use base64::Engine;
use chrono::Utc;
use common::resend::Resend;
use common::{join_org, other_org, Client};
use hub_app::services::org_deletion;
use hub_app::services::outbox::Postman;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);
const WEBHOOK_KEY: &[u8] = b"a webhook key of some length";

struct World {
    config: Config,
    app: App,
    admin: Client,
    resend: Arc<Resend>,
    postman: Postman,
    /// How far the postman's clock is ahead of the real one.
    later: Arc<Mutex<chrono::Duration>>,
}

fn postman(app: &App, later: &Arc<Mutex<chrono::Duration>>) -> Postman {
    let clock = later.clone();

    Postman::new(app, move || Utc::now() + *clock.lock().unwrap())
}

fn message(key: &str, audience: &str) -> Value {
    json!({
        "key": key,
        "audience": audience,
        "subjectPl": "Nowy regulamin",
        "bodyPl": "od 1 lutego obowiązuje nowy regulamin.",
        "subjectEn": "New terms",
        "bodyEn": "new terms apply from 1 February.",
    })
}

impl World {
    /// An instance that sends mail, whose administrator has an address no mail can reach.
    async fn start() -> Self {
        let (resend, url) = Resend::start();
        let directory = std::env::temp_dir().join(format!("team-hub-messages-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&directory);
        let config = Config { resend_url: url, base_url: "https://hub.example/".to_string(), contact: Some("kontakt@hub.dev".to_string()), ..Config::for_tests(directory) };
        let app = App::new(config.clone(), modules()).unwrap();
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(true).await;
        let secret = format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(WEBHOOK_KEY));
        let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "Acme Works <hello@hub.dev>", "webhookSecret": secret })).await;
        assert_eq!(saved["ready"], true, "{saved}");
        let later = Arc::new(Mutex::new(chrono::Duration::zero()));
        let postman = postman(&app, &later);

        Self { config, app, admin, resend, postman, later }
    }

    /// The server started again on the same data.
    fn restart(&mut self) {
        self.app = App::new(self.config.clone(), modules()).unwrap();
        self.admin.router = build_router(self.app.clone());
        self.postman = postman(&self.app, &self.later);
    }

    fn exec(&self, sql: &str) {
        self.app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
    }

    fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
    }

    fn pass(&self, minutes: i64) {
        *self.later.lock().unwrap() += chrono::Duration::minutes(minutes);
    }

    fn rounds(&self, times: usize) {
        for _ in 0..times {
            self.postman.round().unwrap();
        }
    }

    /// Whom Resend was handed mail for, in the order it went.
    fn told(&self) -> Vec<String> {
        self.resend.sent.lock().unwrap().iter().map(|(_, body)| body["to"][0].as_str().unwrap().to_string()).collect()
    }

    async fn send(&mut self, message: Value) -> Value {
        self.admin.post("/api/admin/messages", message).await
    }

    /// The status and the reason the server refuses `message` with, and that nothing came of it.
    async fn refused(&mut self, path: &str, message: Value) -> (StatusCode, String) {
        let before = self.count("SELECT count(*) FROM instance_message");
        let (status, answer) = self.admin.send(Method::POST, path, Some(message)).await;
        assert_eq!(self.count("SELECT count(*) FROM instance_message"), before, "{answer}");

        (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
    }

    async fn listed(&mut self) -> Vec<Value> {
        self.admin.get("/api/admin/messages").await.as_array().unwrap().clone()
    }

    /// The mail that a condition on `mail_outbox` finds, as the record has it: where it went, whether it was
    /// sent, whether it came back, and why it was given up.
    fn record(&self, condition: &str) -> Vec<(String, bool, bool, Option<String>)> {
        let sql = format!("SELECT address, sent_at IS NOT NULL, bounced_at IS NOT NULL, error FROM mail_outbox WHERE message_id IS NOT NULL AND {condition} ORDER BY id");

        self.app
            .read(|connection| {
                let mut found = connection.prepare(&sql)?;
                let rows = found.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;

                Ok(rows.collect::<Result<_, _>>()?)
            })
            .unwrap()
    }

    /// Resend tells, signed as it signs, that `kind` happened to `mail`, one it was handed.
    async fn event(&self, kind: &str, mail: &Value, about: Value) -> StatusCode {
        use hmac::{Hmac, Mac};

        // It hands the tags back as an object.
        let tags: serde_json::Map<String, Value> =
            mail["tags"].as_array().into_iter().flatten().map(|tag| (tag["name"].as_str().unwrap().to_string(), tag["value"].clone())).collect();
        let mut data = json!({ "to": mail["to"], "tags": tags });
        data.as_object_mut().unwrap().extend(about.as_object().unwrap().clone());
        let body = json!({ "type": kind, "created_at": "2027-01-05T10:20:30.5Z", "data": data }).to_string().into_bytes();
        let now = Utc::now().timestamp();
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(WEBHOOK_KEY).unwrap();
        mac.update(format!("msg_1.{now}.").as_bytes());
        mac.update(&body);
        let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        let headers = [("svix-id", "msg_1".to_string()), ("svix-timestamp", now.to_string()), ("svix-signature", format!("v1,{signature}"))];

        Client::new(build_router(self.app.clone())).send_raw("/api/mail/resend", &headers, body).await.0
    }
}

fn permanent(said: &str) -> Value {
    json!({ "bounce": { "type": "Permanent", "subType": "General", "message": said } })
}

/// The numbers of a message on the list: sent, waiting, not delivered.
fn numbers(message: &Value) -> (i64, i64, i64) {
    let [sent, waiting, undelivered] = ["sent", "waiting", "undelivered"].map(|name| message[name].as_i64().unwrap());

    (sent, waiting, undelivered)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_goes_to_every_account_that_can_be_told_or_to_owners_once_each() {
    let mut world = World::start().await;
    // Olga owns organizations 2 and 3, Iga owns 3 with her, and Kuba was an owner of 2 and is switched off there.
    let (_, olga_id) = other_org(&world.app, &mut world.admin, "Olga Other", "olga@newco.dev").await;
    let (_, iga_id) = world.admin.member("Iga Second", "iga@newco.dev").await;
    let (_, kuba_id) = world.admin.member("Kuba Former", "kuba@corp.dev").await;
    world.exec("INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third company', 'third', '2026-01-01')");

    for (org_id, user_id) in [(3, olga_id), (3, iga_id), (2, kuba_id)] {
        join_org(&world.app, org_id, user_id);
        world.exec(&format!("UPDATE org_member SET role = 'owner', active = {} WHERE org_id = {org_id} AND user_id = {user_id}", org_id == 3));
    }

    // Somebody who wants no mail at all, somebody suspended, somebody whose address was never confirmed
    // and somebody who has left every organization get it too: they have a contract.
    let (mut ola, _) = world.admin.member("Ola Nowak", "ola@corp.dev").await;
    ola.patch("/api/me/mail", json!({ "kinds": { "agent": "off", "assigned": "off", "mention": "off", "watching": "off" } })).await;
    world.admin.member("Zoe Suspended", "zoe@corp.dev").await;
    world.admin.post("/api/admin/accounts/suspend", json!({ "email": "zoe@corp.dev", "reason": "Unpaid" })).await;
    let (_, max_id) = world.admin.member("Max Gone", "max@corp.dev").await;
    world.exec(&format!("DELETE FROM org_member WHERE user_id = {max_id}"));
    assert_eq!(world.count("SELECT count(*) FROM user WHERE email = 'ola@corp.dev' AND email_proven = 0"), 1);

    // An account nobody can sign in to, a deleted one, and one whose address leads nowhere do not. Nor does
    // the administrator's here, admin@example.com, or the people of the demo.
    world.admin.member("Nora Nopass", "nora@corp.dev").await;
    world.exec("UPDATE user SET password_hash = NULL WHERE email = 'nora@corp.dev'");
    let (mut dora, _) = world.admin.member("Dora Deleted", "dora@corp.dev").await;
    assert_eq!(dora.refused(Method::POST, "/api/me/deletion", Some(json!({ "password": "long enough", "organizations": [] }))).await, StatusCode::OK);
    world.admin.member("Nobody", "nobody@site.test").await;

    let everybody = ["olga@newco.dev", "iga@newco.dev", "kuba@corp.dev", "ola@corp.dev", "zoe@corp.dev", "max@corp.dev"];
    let mut of_second = message("k3", "organization");
    of_second["orgId"] = json!(2);

    // Zoe is told about the suspension first.
    world.rounds(1);

    for (message, expected) in [(message("k1", "accounts"), &everybody[..]), (message("k2", "owners"), &everybody[..2]), (of_second, &everybody[..1])] {
        let preview = world.admin.post("/api/admin/messages/preview", message.clone()).await;
        assert_eq!(preview["recipients"], expected.len(), "{preview}");
        let before = world.told().len();
        let answer = world.send(message).await;
        assert_eq!(numbers(&answer), (0, expected.len() as i64, 0), "nothing goes out while the administrator waits: {answer}");
        world.rounds(3);
        assert_eq!(world.told()[before..], *expected);
    }

    let listed = world.listed().await;
    let seen: Vec<_> = listed.iter().map(|one| (one["audience"].as_str().unwrap(), one["organization"].as_str(), numbers(one))).collect();
    assert_eq!(seen, [("organization", Some("Other company"), (1, 0, 0)), ("owners", None, (2, 0, 0)), ("accounts", None, (6, 0, 0))], "the last one first");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_letter_is_in_the_language_of_the_account_and_the_preview_is_what_goes_out() {
    let mut world = World::start().await;
    let (mut ola, _) = world.admin.member("Ola Nowak", "ola@corp.dev").await;
    ola.patch("/api/me/mail", json!({ "language": "pl" })).await;
    world.admin.member("Jan Kowal", "jan@corp.dev").await;
    let mut typed = message("k1", "accounts");
    typed["subjectPl"] = json!("  Nowy\nregulamin ");
    typed["bodyPl"] = json!("Nowe zasady:\r\n\r\n  § 1. <b>Limity</b> & \"ceny\"\r\n");

    let preview = world.admin.post("/api/admin/messages/preview", typed.clone()).await;
    world.send(typed).await;
    world.rounds(1);
    let sent: Vec<Value> = world.resend.sent.lock().unwrap().iter().map(|(_, body)| body.clone()).collect();

    // Polish for Ola; English for Jan, whose browser never said a language.
    for (letter, (language, mail)) in preview["letters"].as_array().unwrap().iter().zip([("pl", &sent[0]), ("en", &sent[1])]) {
        assert_eq!((&letter["language"], &letter["subject"], &letter["html"]), (&json!(language), &mail["subject"], &mail["html"]));
        assert!(mail.get("headers").is_none(), "nobody unsubscribes from it: {mail}");
        assert_eq!(mail["reply_to"], "kontakt@hub.dev", "a reply reaches the administrator");
    }

    assert_eq!((&sent[0]["subject"], &sent[1]["subject"]), (&json!("Nowy regulamin"), &json!("New terms")));
    assert_eq!(
        sent[0]["text"],
        "Cześć!\n\nNowe zasady:\n\n  § 1. <b>Limity</b> & \"ceny\"\n\nPrzejdź do TeamHub:\nhttps://hub.example\n\nDostajesz tę wiadomość od administratora hub.example, bo masz tam konto. \
         Nie zależy ona od ustawień powiadomień i nie można jej wyłączyć.\n"
    );
    assert_eq!(
        sent[1]["text"],
        "Hello,\n\nnew terms apply from 1 February.\n\nGo to TeamHub:\nhttps://hub.example\n\nThe administrator of hub.example sends you this message because you have an account there. \
         It does not depend on your notification settings and cannot be switched off.\n"
    );
    // Outlook on Windows knows no `white-space`, so the lines are broken by tags too.
    let html = sent[0]["html"].as_str().unwrap();
    assert!(html.contains("white-space:pre-wrap\">Nowe zasady:<br><br>  § 1. &lt;b&gt;Limity&lt;/b&gt; &amp; &quot;ceny&quot;</p>"), "{html}");

    // An owner reads that it is for owners.
    let (_, _) = other_org(&world.app, &mut world.admin, "Olga Other", "olga@newco.dev").await;
    world.send(message("k2", "owners")).await;
    world.rounds(1);
    let text = world.resend.last()["text"].as_str().unwrap().to_string();
    assert!(text.contains("because you own an organization there."), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_goes_on_after_a_restart_and_reaches_nobody_twice() {
    let mut world = World::start().await;

    for number in 0..7 {
        world.admin.member(&format!("Person {number}"), &format!("person{number}@corp.dev")).await;
    }

    // A double click, and a request sent again because its answer was lost, make one message.
    let first = world.send(message("k1", "accounts")).await;
    assert_eq!(world.send(message("k1", "accounts")).await["id"], first["id"]);
    // Another text under the same key is another message, and is not taken for the one that went.
    let mut other = message("k1", "accounts");
    other["bodyEn"] = json!("Something else");
    let (status, said) = world.refused("/api/admin/messages", other).await;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "This message was sent already, with other words or to others; open the form again to send another one"));

    // Five go in the first second; then the server stops.
    world.rounds(1);
    assert_eq!(world.told().len(), 5);
    world.restart();
    assert_eq!(numbers(&world.listed().await[0]), (5, 2, 0));
    // Asked again after the restart, too.
    assert_eq!(world.send(message("k1", "accounts")).await["id"], first["id"]);
    world.rounds(3);
    world.restart();
    world.rounds(3);

    let mut told = world.told();
    told.sort();
    assert_eq!(told, (0..7).map(|number| format!("person{number}@corp.dev")).collect::<Vec<_>>());
    assert_eq!(numbers(&world.listed().await[0]), (7, 0, 0));
    // The table itself takes one row of a message for an account.
    let twice = "INSERT INTO mail_outbox (user_id, kind, message_id, created_at, next_attempt_at) SELECT user_id, kind, message_id, created_at, next_attempt_at FROM mail_outbox LIMIT 1";
    assert!(world.app.db.write(|tx| Ok(tx.execute(twice, [])?)).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_cannot_go_is_refused_before_anybody_confirms_it() {
    let mut world = World::start().await;
    let paths = ["/api/admin/messages/preview", "/api/admin/messages"];

    // Nobody to send to: the demo's people and the administrator have addresses that lead nowhere.
    for path in paths {
        let (status, said) = world.refused(path, message("k1", "accounts")).await;
        assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Nobody would get this message"), "{path}");
    }

    let (mut ola, _) = world.admin.member("Ola Nowak", "ola@corp.dev").await;
    let mut wrong = Vec::new();

    for (field, value) in [("subjectPl", " \n "), ("subjectEn", ""), ("bodyPl", "\n\n"), ("bodyEn", " ")] {
        let mut empty = message("k1", "accounts");
        empty[field] = json!(value);
        wrong.push((empty, StatusCode::BAD_REQUEST));
    }

    for (field, length) in [("subjectPl", 201), ("subjectEn", 201), ("bodyPl", 50_001), ("bodyEn", 50_001)] {
        let mut long = message("k1", "accounts");
        long[field] = json!("ż".repeat(length));
        wrong.push((long, StatusCode::BAD_REQUEST));
    }

    // The owners of one organization, without saying which, or of one there is not.
    wrong.push((message("k1", "organization"), StatusCode::BAD_REQUEST));
    let mut unknown = message("k1", "organization");
    unknown["orgId"] = json!(99);
    wrong.push((unknown, StatusCode::NOT_FOUND));

    for path in paths {
        for (message, expected) in &wrong {
            assert_eq!(world.refused(path, message.clone()).await.0, *expected, "{path}");
        }
    }

    for key in ["", " ", &"k".repeat(101)] {
        assert_eq!(world.refused(paths[1], message(key, "accounts")).await.0, StatusCode::BAD_REQUEST, "a key {key:?}");
    }

    // The administrator, in person: nobody else, and no token of theirs.
    let token = world.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(world.admin.router.clone()) };

    for client in [&mut ola, &mut script] {
        assert_eq!(client.refused(Method::GET, paths[1], None).await, StatusCode::FORBIDDEN);

        for path in paths {
            assert_eq!(client.refused(Method::POST, path, Some(message("k1", "accounts"))).await, StatusCode::FORBIDDEN, "{path}");
        }
    }

    // The longest one goes, whole.
    let mut long = message("k1", "accounts");
    long["bodyPl"] = json!("ż".repeat(50_000));
    long["bodyEn"] = json!("ż".repeat(50_000));
    world.send(long).await;
    world.rounds(1);
    assert!(world.resend.last()["text"].as_str().unwrap().contains(&"ż".repeat(50_000)));

    world.exec("DELETE FROM setting WHERE key = 'mail.from'");

    for path in paths {
        let (status, said) = world.refused(path, message("k2", "accounts")).await;
        assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Sending e-mail is not set up; an administrator can do that in Settings → E-mail"), "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_mail_goes_before_a_message_to_many() {
    let mut world = World::start().await;
    let mut last = 0;

    for number in 0..6 {
        last = world.admin.member(&format!("Person {number}"), &format!("person{number}@corp.dev")).await.1;
    }

    world.send(message("k1", "accounts")).await;
    world.admin.patch("/api/issues/WEB-1", json!({ "assigneeId": last })).await;
    world.rounds(1);
    let subject = world.resend.sent.lock().unwrap()[0].1["subject"].as_str().unwrap().to_string();
    assert!(subject.starts_with("[Acme Works] WEB-1"), "{subject}");
    assert_eq!(world.told().len(), 5, "the rest of the second is the message's");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_record_of_whom_a_message_went_to_stays_for_30_days_or_until_the_account_is_deleted() {
    let mut world = World::start().await;
    let (mut ola, ola_id) = world.admin.member("Ola Nowak", "ola@corp.dev").await;
    let (mut olga, _) = other_org(&world.app, &mut world.admin, "Olga Other", "olga@newco.dev").await;
    let mut typed = message("k1", "organization");
    typed["orgId"] = json!(2);
    world.send(typed).await;
    world.send(message("k2", "accounts")).await;
    // The address of the moment it goes is what it goes to, and what is written down.
    world.exec("UPDATE user SET email = 'ola.nowak@corp.dev' WHERE email = 'ola@corp.dev'");
    world.rounds(1);
    world.exec("UPDATE user SET email = 'new@corp.dev' WHERE email = 'ola.nowak@corp.dev'");

    world.pass(29 * 24 * 60);
    world.rounds(1);
    assert_eq!(world.record(&format!("user_id = {ola_id}")), [("ola.nowak@corp.dev".to_string(), true, false, None)]);
    assert_eq!(world.record("address = 'olga@newco.dev'").len(), 2);

    // An organization deleted takes no record with it.
    olga.post("/api/org/deletion", json!({ "confirm": "Other company" })).await;
    assert_eq!(org_deletion::run_due(&world.app, Utc::now() + chrono::Duration::days(8)).unwrap(), [2]);
    let listed = world.listed().await;
    assert_eq!((numbers(&listed[1]), listed[1].get("organization")), ((1, 0, 0), None), "{listed:?}");
    assert_eq!(numbers(&listed[0]), (2, 0, 0));

    // An account does.
    let (status, answer) = ola.send(Method::POST, "/api/me/deletion", Some(json!({ "password": "long enough", "organizations": [] }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(numbers(&world.listed().await[0]), (1, 0, 0));
    assert_eq!(world.count(&format!("SELECT count(*) FROM mail_outbox WHERE user_id = {ola_id}")), 0);

    // Then it goes as other mail does, and the message with the last of its mail. One that still waits stays.
    world.send(message("k3", "accounts")).await;
    world.exec("UPDATE instance_message SET created_at = '2020-01-01T00:00:00.000Z' WHERE key = 'k3'");
    world.exec("UPDATE mail_outbox SET next_attempt_at = '2999-01-01T00:00:00.000Z' WHERE sent_at IS NULL");
    world.pass(2 * 24 * 60);
    world.rounds(1);
    let listed = world.listed().await;
    assert_eq!(listed.iter().map(numbers).collect::<Vec<_>>(), [(0, 1, 0)], "{listed:?}");
    assert_eq!(world.count("SELECT count(*) FROM mail_outbox WHERE sent_at IS NOT NULL"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_says_how_many_it_did_not_reach_and_names_nobody() {
    let mut world = World::start().await;

    for name in ["ola", "jan", "ewa", "iza"] {
        world.admin.member(name, &format!("{name}@corp.dev")).await;
    }

    // Ola's address bounced before; Ewa's changed to one that leads nowhere while the message waited; Jan's
    // is refused by Resend.
    world.exec("INSERT INTO mail_suppression (email, reason, detail, at) VALUES ('ola@corp.dev', 'bounced', '', '2026-01-01')");
    world.send(message("k1", "accounts")).await;
    world.exec("UPDATE user SET email = 'ewa@site.test' WHERE email = 'ewa@corp.dev'");
    world.resend.answer(422, json!({ "name": "validation_error", "message": "Invalid `to` field" }));
    world.rounds(1);

    let listed = world.listed().await;
    assert_eq!(numbers(&listed[0]), (1, 0, 3), "{listed:?}");
    assert!(!json!(listed).to_string().contains('@'), "the administrator has no list of accounts: {listed:?}");
    let given_up = |address: &str, why: &str| (address.to_string(), false, false, Some(why.to_string()));
    assert_eq!(
        world.record("given_up_at IS NOT NULL"),
        [
            given_up("ola@corp.dev", "Mail to this address bounced or was reported as spam"),
            given_up("jan@corp.dev", "Resend did not send the message: Invalid `to` field"),
            given_up("ewa@site.test", "No message can reach that address"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_bounces_after_it_went_is_not_delivered() {
    let mut world = World::start().await;
    let (_, ola_id) = world.admin.member("Ola Nowak", "ola@corp.dev").await;

    for name in ["jan", "ewa", "iza", "max"] {
        world.admin.member(name, &format!("{name}@corp.dev")).await;
    }

    world.send(message("k1", "accounts")).await;
    world.rounds(1);
    let mails: Vec<Value> = world.resend.sent.lock().unwrap().iter().map(|(_, body)| body.clone()).collect();
    let [ola, jan, ewa, iza, max] = &mails[..] else { panic!("{mails:?}") };
    let tag = ola["tags"][0]["value"].as_str().unwrap();
    assert!(tag.len() <= 256 && tag.chars().all(|character| character.is_ascii_alphanumeric() || "_-".contains(character)), "what Resend takes for a tag: {tag}");

    // Another mail to Ola bounces: the message reached her all the same. So did it when a mailbox was only
    // full, and when she called it spam.
    world.admin.patch("/api/issues/WEB-1", json!({ "assigneeId": ola_id })).await;
    world.rounds(1);
    let other = world.resend.last();
    assert_eq!(other["to"], json!(["ola@corp.dev"]));
    assert_eq!(world.event("email.bounced", &other, permanent("Mailbox does not exist")).await, StatusCode::OK);
    assert_eq!(world.event("email.bounced", ola, json!({ "bounce": { "type": "Transient", "message": "Mailbox full" } })).await, StatusCode::OK);
    assert_eq!(world.event("email.complained", ola, json!({})).await, StatusCode::OK);
    assert_eq!(world.event("email.delivered", ola, json!({})).await, StatusCode::OK);
    assert_eq!(numbers(&world.listed().await[0]), (5, 0, 0));

    // Jan's comes back for good, Ewa's address is on Resend's own list of such, which it says in two ways,
    // and Max's never left Resend.
    let suppressed = json!({ "bounce": { "type": "Permanent", "subType": "Suppressed", "message": "" } });
    assert_eq!(world.event("email.bounced", jan, permanent("Mailbox does not exist")).await, StatusCode::OK);
    assert_eq!(world.event("email.bounced", ewa, suppressed).await, StatusCode::OK);
    assert_eq!(world.event("email.suppressed", iza, json!({ "suppressed": { "type": "OnAccountSuppressionList", "message": "On the list" } })).await, StatusCode::OK);
    assert_eq!(world.event("email.failed", max, json!({ "failed": { "reason": "reached_daily_quota" } })).await, StatusCode::OK);
    // Told again: nothing changes.
    assert_eq!(world.event("email.bounced", jan, permanent("Mailbox does not exist")).await, StatusCode::OK);

    let listed = world.listed().await;
    assert_eq!(numbers(&listed[0]), (1, 0, 4), "{listed:?}");
    let back = |name: &str| (format!("{name}@corp.dev"), true, true, None);
    assert_eq!(world.record("bounced_at IS NOT NULL"), ["jan", "ewa", "iza", "max"].map(back));

    // About a mail whose account is gone, and one whose number another mail has now.
    world.exec("DELETE FROM mail_outbox WHERE address = 'jan@corp.dev'");
    assert_eq!(world.event("email.bounced", jan, permanent("Mailbox does not exist")).await, StatusCode::OK);
    world.exec("UPDATE mail_outbox SET created_at = '2026-01-01T00:00:00.000Z' WHERE address = 'ola@corp.dev'");
    assert_eq!(world.event("email.bounced", ola, permanent("Mailbox does not exist")).await, StatusCode::OK);
    assert_eq!(numbers(&world.listed().await[0]), (1, 0, 3));
}
