//! Mail through an SMTP server (TEAM-182): what is stored and refused, how a mail looks on its way,
//! and what becomes of the queue when the server takes nothing or refuses one mail.

mod common;

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine;
use chrono::Utc;
use common::resend::Resend;
use common::smtp::{authority, fixture, Encryption, Smtp, PASSWORD};
use common::Client;
use hub_app::config::smtp_ca;
use hub_app::outbound::Outbound;
use hub_app::services::outbox::Postman;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

const MINUTE: Duration = Duration::from_secs(60);
const FIVE_MINUTES: Duration = Duration::from_secs(300);

/// Names lead where these tests say, some of them to an address where nothing listens as well.
fn lookup(name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let addresses: &[&str] = match name {
        "localhost" => &["127.0.0.1"],
        "first-gone.example.com" => &["::1", "127.0.0.1"],
        "second-gone.example.com" => &["127.0.0.1", "::1"],
        _ => return Err(io::Error::new(io::ErrorKind::NotFound, "no such name")),
    };

    Ok(addresses.iter().map(|address| SocketAddr::new(address.parse().unwrap(), port)).collect())
}

struct World {
    app: App,
    admin: Client,
    resend: Arc<Resend>,
    postman: Postman,
    /// How far the postman's clock is ahead of the real one.
    later: Arc<Mutex<chrono::Duration>>,
}

impl World {
    /// An instance that trusts the authority of the stand-in server when `trusting`, with no mail set up.
    async fn start(trusting: bool) -> Self {
        let (resend, url) = Resend::start();
        let directory = std::env::temp_dir().join(format!("team-hub-smtp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&directory);
        let config = Config {
            resend_url: url,
            base_url: "https://hub.example/".to_string(),
            registration: true,
            outbound: Outbound::for_tests().with_lookup(lookup),
            smtp_ca: trusting.then(|| smtp_ca(&authority()).unwrap()),
            ..Config::for_tests(directory)
        };
        let app = App::new(config, modules()).unwrap();
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(true).await;
        let later = Arc::new(Mutex::new(chrono::Duration::zero()));
        let clock = later.clone();
        let postman = Postman::new(&app, move || Utc::now() + *clock.lock().unwrap());

        Self { app, admin, resend, postman, later }
    }

    /// An instance that sends through `server`, and Ola, who is mailed about her work.
    async fn sending_through(server: Value) -> (Self, i64) {
        let mut world = Self::start(true).await;
        let saved = world.save(json!({ "transport": "smtp", "from": "TeamHub <hello@hub.dev>", "smtp": server })).await;
        assert_eq!(saved["ready"], true, "{saved}");
        let (_, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;

        (world, ola_id)
    }

    async fn save(&mut self, patch: Value) -> Value {
        self.admin.put("/api/admin/mail", patch).await
    }

    /// Why the server does not take `patch`.
    async fn refused(&mut self, patch: Value) -> String {
        let (status, body) = self.admin.send(Method::PUT, "/api/admin/mail", Some(patch.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{patch}: {body}");

        body["error"]["message"].as_str().unwrap().to_string()
    }

    async fn assign(&mut self, key: &str, user_id: i64) {
        let (status, body) = self.admin.send(Method::PATCH, &format!("/api/issues/{key}"), Some(json!({ "assigneeId": user_id }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// What the administrator hears when they send themselves a test.
    async fn test(&mut self) -> String {
        let (status, body) = self.admin.send(Method::POST, "/api/admin/mail/test", Some(json!({}))).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");

        body["error"]["message"].as_str().unwrap().to_string()
    }

    /// What the administrator reads in the settings about mail that stands still: the cause and what was said.
    async fn trouble(&mut self) -> Option<(String, String)> {
        let trouble = self.admin.get("/api/admin/mail").await["trouble"].clone();

        trouble.is_object().then(|| (trouble["cause"].as_str().unwrap().to_string(), trouble["said"].as_str().unwrap().to_string()))
    }

    fn round(&self) -> Duration {
        self.postman.round().unwrap()
    }

    fn pass(&self, minutes: i64) {
        *self.later.lock().unwrap() += chrono::Duration::minutes(minutes);
    }

    /// The queue: how many mails wait, how often they were tried together, how many went and how many were given up.
    fn queue(&self) -> (i64, i64, i64, i64) {
        let sql = "SELECT count(*) FILTER (WHERE sent_at IS NULL AND given_up_at IS NULL), coalesce(sum(attempts) FILTER (WHERE sent_at IS NULL AND given_up_at IS NULL), 0),
                          count(sent_at), count(given_up_at) FROM mail_outbox";

        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?)).unwrap()
    }
}

/// The stand-in server on `port`, without a sign-in.
fn open(port: u16) -> Value {
    json!({ "host": "localhost", "port": port, "security": "none" })
}

fn signing_in(port: u16, security: &str) -> Value {
    json!({ "host": "localhost", "port": port, "security": security, "username": "team-hub", "password": PASSWORD })
}

fn cause(name: &str, said: &str) -> Option<(String, String)> {
    Some((name.to_string(), said.to_string()))
}

#[tokio::test(flavor = "multi_thread")]
async fn invitations_confirmations_and_news_go_through_the_server_and_none_through_resend() {
    let (smtp, port) = Smtp::start(Encryption::Offered, "PLAIN LOGIN");
    let mut world = World::start(true).await;
    world.save(json!({ "apiKey": "re_secret_1234", "from": "Wydawnictwo Żuraw, Sp. z o.o. <hello@hub.dev>" })).await;
    let saved = world.save(json!({ "transport": "smtp", "smtp": signing_in(port, "starttls") })).await;
    assert_eq!((&saved["ready"], &saved["transport"]), (&json!(true), &json!("smtp")));
    let (mut ola, ola_id) = world.admin.member("Ola Nowak", "ola@example.com").await;
    ola.patch("/api/me/mail", json!({ "language": "pl" })).await;

    world.admin.post("/api/invitations", json!({ "name": "Zofia Żółć", "email": "zofia@hub.dev", "language": "pl" })).await;
    let invitation = smtp.last();
    assert_eq!((invitation.from.as_str(), invitation.to.as_str()), ("hello@hub.dev", "zofia@hub.dev"));
    assert_eq!((invitation.user.as_deref(), invitation.encrypted), (Some("team-hub"), true));
    assert_eq!(invitation.header("To"), "zofia@hub.dev");
    assert!(invitation.raw.is_ascii(), "{}", invitation.raw);
    assert_eq!(invitation.header("From"), "Wydawnictwo Żuraw, Sp. z o.o. <hello@hub.dev>");
    assert!(invitation.header("Subject").contains("zaprasza Cię do"), "{}", invitation.header("Subject"));
    assert!(invitation.part("text/plain").contains("https://hub.example/invite#"), "{}", invitation.raw);
    assert!(invitation.part("text/html").contains("Zofia Żółć"), "{}", invitation.raw);

    let mut nina = Client::new(world.admin.router.clone());
    nina.post("/api/register", json!({ "name": "Nina Newcomer", "email": "nina@hub.dev", "password": "long enough", "language": "en" })).await;
    assert_eq!(smtp.last().to, "nina@hub.dev");
    assert!(smtp.last().part("text/plain").contains("https://hub.example/confirm#"));

    let summary = "Zażółć gęślą jaźń: ".repeat(8);
    world.admin.patch("/api/issues/WEB-1", json!({ "summary": summary.trim() })).await;
    world.assign("WEB-1", ola_id).await;
    world.round();
    let news = smtp.last();
    assert_eq!(news.to, "ola@example.com");
    assert_eq!(news.header("Subject"), format!("[Wydawnictwo Żuraw, Sp. z o.o.] WEB-1: {}", summary.trim()));
    let text = news.part("text/plain");
    assert!(text.starts_with("Przypisano Ci zadanie WEB-1.") && text.contains(summary.trim()), "{text}");
    let way_out = news.header("List-Unsubscribe");
    assert!(way_out.starts_with(&format!("<https://hub.example/api/mail/unsubscribe?user={ola_id}&kind=assigned&sig=")) && way_out.ends_with('>'), "{way_out}");
    assert!(!way_out.contains(' '), "the address is whole: {way_out}");
    assert_eq!(news.header("List-Unsubscribe-Post"), "List-Unsubscribe=One-Click");
    assert_eq!(news.header("Auto-Submitted"), "auto-generated");
    let (id, domain) = news.header("Message-ID").trim_matches(['<', '>']).split_once('@').map(|(id, domain)| (id.to_string(), domain.to_string())).unwrap();
    assert_eq!((id.len(), domain.as_str()), (32, "hub.dev"));
    assert_ne!(news.header("Message-ID"), invitation.header("Message-ID"));
    assert!(!news.header("Date").is_empty());

    for name in ["From", "To", "Subject", "Date", "Message-ID", "MIME-Version"] {
        assert_eq!(news.header_names().iter().filter(|one| one.as_str() == name).count(), 1, "{name}: {}", news.raw);
    }

    // Who it says it is, and nothing before the connection is encrypted.
    assert_eq!(smtp.last_talk()[..3], ["EHLO hub.example", "STARTTLS", "EHLO hub.example"]);
    assert_eq!((smtp.count(), world.resend.count()), (3, 0));
    assert_eq!(world.queue(), (0, 0, 1, 0));

    // Back to Resend: its key was kept, and so is the server.
    let back = world.save(json!({ "transport": "resend" })).await;
    assert_eq!((&back["ready"], &back["smtp"]["host"], &back["smtp"]["passwordStored"]), (&json!(true), &json!("localhost"), &json!(true)));
    world.admin.post("/api/admin/mail/test", json!({})).await;
    assert_eq!((smtp.count(), world.resend.count()), (3, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_is_set_up_once_there_is_a_server_and_the_password_it_asks_for() {
    let (_smtp, port) = Smtp::start(Encryption::FromTheStart, "PLAIN");
    let mut world = World::start(true).await;
    let (mut ola, _) = world.admin.member("Ola Nowak", "ola@example.com").await;
    let mut nina = Client::new(world.admin.router.clone());
    nina.post("/api/register", json!({ "name": "Nina Newcomer", "email": "nina@hub.dev", "password": "long enough", "language": "en" })).await;
    let new = world.admin.get("/api/admin/mail").await;
    assert_eq!((&new["transport"], &new["smtp"]), (&json!("resend"), &Value::Null), "Resend, until something else is chosen");

    // The sender alone, then a server that is chosen: only both together send.
    for (patch, ready) in [
        (json!({ "from": "TeamHub <hello@hub.dev>" }), false),
        (json!({ "transport": "smtp" }), false),
        (json!({ "smtp": signing_in(port, "tls") }), true),
        (json!({ "from": "" }), false),
        (json!({ "from": "TeamHub <hello@hub.dev>" }), true),
        (json!({ "transport": "resend" }), false),
        (json!({ "transport": "smtp" }), true),
    ] {
        let saved = world.save(patch.clone()).await;
        assert_eq!(saved["ready"], ready, "{patch}");
        assert_eq!(world.admin.get("/api/admin/mail").await["ready"], ready, "{patch}");
        assert_eq!(world.admin.get("/api/invitations/ready").await["ready"], ready, "{patch}");
        assert_eq!(ola.get("/api/me/mail").await["ready"], ready, "{patch}");
        assert_eq!(nina.get("/api/bootstrap").await["lobby"]["needsConfirmation"], ready, "{patch}");
    }

    let saved = world.admin.get("/api/admin/mail").await;
    assert_eq!(saved["smtp"], json!({ "host": "localhost", "port": port, "security": "tls", "username": "team-hub", "passwordStored": true }));

    for answer in [saved, world.admin.get("/api/invitations/ready").await, ola.get("/api/me/mail").await] {
        let answer = answer.to_string();
        assert!(!answer.contains(PASSWORD) && !answer.contains("42\"") && !answer.contains('…'), "{answer}");
    }

    let stored: (Vec<u8>, String) =
        world.app.read(|connection| Ok(connection.query_row("SELECT sealed, hint FROM secret WHERE name = 'mail:smtp'", [], |row| Ok((row.get(0)?, row.get(1)?)))?)).unwrap();
    assert!(!String::from_utf8_lossy(&stored.0).contains("42") && stored.1 == "…", "stored encrypted, and its end nowhere else: {stored:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_server_or_would_give_a_password_away_is_not_stored() {
    let (_smtp, port) = Smtp::start(Encryption::Offered, "PLAIN");
    let mut world = World::start(true).await;

    for host in ["", " ", "smtp://localhost", "localhost:587", "localhost/mail", "local host", "hello@localhost"] {
        let said = world.refused(json!({ "smtp": { "host": host, "port": port, "security": "none" } })).await;
        assert!(said.starts_with("The mail server has to be a name or an IP address alone"), "{host}: {said}");
    }

    let said = world.refused(json!({ "smtp": { "host": "localhost", "port": 0, "security": "none" } })).await;
    assert_eq!(said, "The mail server's port has to be a number from 1 to 65535");
    let never = "A password is never sent without encryption; choose STARTTLS or TLS, or leave the user name empty";
    assert_eq!(world.refused(json!({ "smtp": signing_in(port, "none") })).await, never);
    let nameless = json!({ "smtp": { "host": "localhost", "port": port, "security": "starttls", "password": PASSWORD } });
    assert_eq!(world.refused(nameless).await, "Enter the user name the password is for");
    let line_break = json!({ "smtp": { "host": "localhost", "port": port, "security": "starttls", "username": "team-hub", "password": "a\r\nb" } });
    assert_eq!(world.refused(line_break).await, "The user name and the password cannot have line breaks or other control characters");
    let without = json!({ "host": "localhost", "port": port, "security": "starttls", "username": "team-hub" });
    assert_eq!(world.refused(json!({ "smtp": without })).await, "Enter the password for this user name");
    assert_eq!(world.admin.get("/api/admin/mail").await["smtp"], Value::Null, "nothing refused was stored");

    // The stored password stays for the same server, however it encrypts, and for no other.
    world.save(json!({ "transport": "smtp", "from": "hello@hub.dev", "smtp": signing_in(port, "starttls") })).await;
    let kept = world.save(json!({ "smtp": { "host": " LOCALHOST. ", "port": port, "security": "tls", "username": "team-hub" } })).await;
    assert_eq!((&kept["smtp"]["host"], &kept["smtp"]["passwordStored"]), (&json!("localhost"), &json!(true)));
    let elsewhere = "The settings point to another mail server or user; enter the password for it";

    for (host, port, username) in [("127.0.0.1", port, "team-hub"), ("localhost", port - 1, "team-hub"), ("localhost", port, "somebody")] {
        let moved = json!({ "host": host, "port": port, "security": "starttls", "username": username });
        assert_eq!(world.refused(json!({ "smtp": moved })).await, elsewhere, "{moved}");
    }

    assert_eq!(world.refused(json!({ "smtp": { "host": "localhost", "port": port, "security": "none", "username": "team-hub" } })).await, never);
    assert_eq!(world.admin.get("/api/admin/mail").await["smtp"], kept["smtp"]);

    // A server that asks for no sign-in may be anywhere, and takes the password with it.
    let open = world.save(json!({ "smtp": { "host": "127.0.0.1", "port": port, "security": "none" } })).await;
    assert_eq!((&open["smtp"]["passwordStored"], &open["ready"]), (&json!(false), &json!(true)));
    assert_eq!(world.refused(json!({ "smtp": without })).await, "Enter the password for this user name");
}

/// The form of Settings → E-mail knows nothing of SMTP: it sends the sender, a key and a webhook's secret.
#[tokio::test(flavor = "multi_thread")]
async fn saving_the_sender_or_a_resend_key_leaves_mail_with_the_server() {
    let (smtp, port) = Smtp::start(Encryption::Offered, "LOGIN");
    let mut world = World::start(true).await;
    world.save(json!({ "transport": "smtp", "from": "hello@hub.dev", "smtp": signing_in(port, "starttls") })).await;
    let saved = world.save(json!({ "from": "Acme, Works <other@hub.dev>" })).await;
    assert_eq!((&saved["transport"], &saved["ready"], &saved["smtp"]["passwordStored"]), (&json!("smtp"), &json!(true), &json!(true)));
    world.admin.post("/api/admin/mail/test", json!({})).await;
    assert_eq!(smtp.last().header("From"), "Acme, Works <other@hub.dev>");
    assert!(!smtp.last().raw.contains("Acme, Works"), "encoded, so that the comma does not make two senders of one: {}", smtp.last().raw);
    assert_eq!((smtp.last().from.as_str(), smtp.last().user.as_deref()), ("other@hub.dev", Some("team-hub")), "signed in the other way, too");

    // What stands in the way of the server is not gone with a new key, only with something new about the server.
    smtp.answer("AUTH", "535 5.7.8 Wrong user name or password");
    world.test().await;
    let saved = world.save(json!({ "apiKey": "re_secret_1234", "from": "Acme, Works <other@hub.dev>" })).await;
    assert_eq!((&saved["transport"], &saved["trouble"]["cause"]), (&json!("smtp"), &json!("key")));
    let same = json!({ "host": "localhost", "port": port, "security": "starttls", "username": "team-hub" });
    assert_eq!(world.save(json!({ "smtp": same })).await["trouble"]["cause"], "key", "the same server again");

    for renewed in [json!({ "smtp": signing_in(port, "starttls") }), json!({ "smtp": open(port) }), json!({ "transport": "resend" })] {
        assert_eq!(world.save(renewed.clone()).await["trouble"], Value::Null, "{renewed}");
        world.save(json!({ "transport": "smtp" })).await;
        smtp.answer("MAIL", "553 5.1.8 Bad sender");
        world.test().await;
    }

    assert_eq!(world.resend.count(), 0);
}

/// Whatever fails before the server took the sender would fail for every mail: the queue waits and no mail loses a try.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_takes_nothing_stops_the_queue_and_loses_no_mail() {
    let (smtp, port) = Smtp::start(Encryption::Offered, "PLAIN");
    let (mut world, ola_id) = World::sending_through(signing_in(port, "starttls")).await;
    world.assign("WEB-1", ola_id).await;
    world.assign("WEB-2", ola_id).await;

    for (command, answer, wait, why, said) in [
        ("AUTH", "535 5.7.8 Wrong user name or password", FIVE_MINUTES, "key", "The mail server refused the sign-in: 535 5.7.8 Wrong user name or password"),
        ("AUTH", "454 4.7.0 Try later", MINUTE, "other", "The mail server refused the sign-in: 454 4.7.0 Try later"),
        ("CONNECT", "554 5.7.1 No mail from your address", FIVE_MINUTES, "other", "The mail server refused the connection: 554 5.7.1 No mail from your address"),
        ("CONNECT", "421 4.3.2 Too many connections", MINUTE, "other", "The mail server refused the connection: 421 4.3.2 Too many connections"),
        ("STARTTLS", "454 4.7.0 TLS not available", MINUTE, "encryption", "The mail server did not switch encryption on: 454 4.7.0 TLS not available"),
        ("MAIL", "553 5.7.1 <hello@hub.dev>: Sender address rejected: not owned by user team-hub", FIVE_MINUTES, "sender", "The mail server did not take the sender: 553 5.7.1 [address] Sender address rejected: not owned by user team-hub"),
        ("MAIL", "450 4.1.8 <hello@hub.dev>: Domain not found", MINUTE, "sender", "The mail server did not take the sender: 450 4.1.8 [address] Domain not found"),
        ("MAIL", "452 4.3.1 Out of space", MINUTE, "other", "The mail server did not take the sender: 452 4.3.1 Out of space"),
        ("MAIL", "530 5.7.0 Authentication required", FIVE_MINUTES, "key", "The mail server did not take the sender: 530 5.7.0 Authentication required"),
        ("MAIL", "530-5.7.0 Must issue a\r\n530 5.7.0 STARTTLS command first", FIVE_MINUTES, "encryption", "The mail server did not take the sender: 530 5.7.0 Must issue a STARTTLS command first"),
        ("AUTH", "", MINUTE, "connection", "The mail server closed the connection without an answer"),
    ] {
        smtp.answer(command, answer);
        assert_eq!(world.round(), wait, "{command} {answer}");
        assert_eq!(world.trouble().await, cause(why, said), "{command} {answer}");
        assert_eq!((world.queue(), smtp.count()), ((2, 0, 0, 0), 0), "{command} {answer}");
    }

    // Both go once the server takes mail again.
    world.round();
    assert_eq!((world.queue(), world.trouble().await), ((0, 0, 2, 0), None));

    // The daily summaries come from the same queue.
    let (mut jan, _) = world.admin.member("Jan Kowal", "jan@example.com").await;
    jan.patch("/api/me/mail", json!({ "kinds": { "mention": "digest" } })).await;
    world.admin.post("/api/issues/WEB-5/comments", json!({ "body": "Could @jan.kowal look at the totals?" })).await;
    smtp.answer("AUTH", "535 5.7.8 Wrong user name or password");
    assert_eq!(world.round(), FIVE_MINUTES);
    let before = smtp.count();
    world.round();
    assert_eq!((smtp.count(), smtp.last().to.as_str()), (before + 1, "jan@example.com"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_is_down_is_tried_again_in_a_minute() {
    // Nothing listens there.
    let (mut world, ola_id) = World::sending_through(open(9)).await;
    world.assign("WEB-1", ola_id).await;
    assert_eq!((world.round(), world.queue()), (MINUTE, (1, 0, 0, 0)));
    let (why, said) = world.trouble().await.unwrap();
    assert!(why == "connection" && said.starts_with("Could not connect to the mail server: "), "{why}: {said}");

    // A name nobody knows.
    world.save(json!({ "smtp": { "host": "smtp.nowhere.example", "port": 25, "security": "none" } })).await;
    assert_eq!((world.round(), world.queue()), (MINUTE, (1, 0, 0, 0)));
    let (why, said) = world.trouble().await.unwrap();
    assert!(why == "connection" && said.starts_with("Could not connect to the mail server: "), "{why}: {said}");
}

/// A name may lead to several addresses, not all of which can be reached from here.
#[tokio::test(flavor = "multi_thread")]
async fn another_address_of_the_server_is_tried_when_one_cannot_be_reached_and_only_then() {
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, _) = World::sending_through(json!({ "host": "first-gone.example.com", "port": port, "security": "none" })).await;
    world.admin.post("/api/admin/mail/test", json!({})).await;
    assert_eq!(smtp.count(), 1);

    // The one that answers has the say, not the one that cannot be reached.
    world.save(json!({ "smtp": { "host": "second-gone.example.com", "port": port, "security": "tls" } })).await;
    assert!(world.test().await.starts_with("The connection to the mail server could not be encrypted: "));
    assert_eq!(world.trouble().await.unwrap().0, "encryption");
}

/// Once the server took the sender, a refusal is about the one mail: the others go, and only a
/// refusal that holds for them too is trouble.
#[tokio::test(flavor = "multi_thread")]
async fn one_mail_that_is_refused_is_in_no_other_mails_way() {
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, _) = World::sending_through(open(port)).await;
    let (_, jan_id) = world.admin.member("Jan Kowal", "jan@example.com").await;
    let ola_id = world.app.read(|connection| Ok(connection.query_row("SELECT id FROM user WHERE email = 'ola@example.com'", [], |row| row.get::<_, i64>(0))?)).unwrap();
    let not_taken = "The mail server did not take the message: ";
    // Given up at once: for good, and nothing but this mail.
    let given_up = [
        ("RCPT", "550 5.1.1 <ola@example.com>: Recipient address rejected: User unknown"),
        ("RCPT", "550 No such user"),
        // Postfix in front of another mail server, which knows the people.
        ("RCPT", "550 5.1.1 <ola@example.com>: Recipient address rejected: User unknown in relay recipient table"),
        ("RCPT", "550 No such user at relay.example.com"),
        ("RCPT", "554 5.2.1 <ola@example.com>: mail from hello@hub.dev is not wanted here"),
        ("MESSAGE", "552 5.3.4 Message too big"),
    ];
    // Tried again: it may pass, or somebody may allow it.
    let tried_again = [
        ("RCPT", "450 4.7.1 <ola@example.com>: Greylisted, come back later", None),
        ("RCPT", "421 4.7.0 TLS required for RCPT domain, closing connection", None),
        ("RCPT", "550 5.7.1 <ola@example.com>: Members only", None),
        ("RCPT", "421 4.2.1 <ola@example.com>: Mailbox busy", None),
        // The server itself is broken, and says so only here.
        ("RCPT", "451 4.3.5 Server configuration error", Some(("other", "451 4.3.5 Server configuration error"))),
        ("RCPT", "451 4.3.0 <ola@example.com>: Temporary lookup failure", Some(("other", "451 4.3.0 [address] Temporary lookup failure"))),
        ("RCPT", "421 Service not available, closing transmission channel", Some(("other", "421 Service not available, closing transmission channel"))),
        ("DATA", "451 4.7.1 Service unavailable - try again later", Some(("other", "451 4.7.1 Service unavailable - try again later"))),
        ("MESSAGE", "451 4.3.0 Try again later", Some(("other", "451 4.3.0 Try again later"))),
        ("MESSAGE", "554 5.3.5 System incorrectly configured", Some(("other", "554 5.3.5 System incorrectly configured"))),
        // Postfix refuses the sender and whoever connected only here.
        ("RCPT", "553 5.7.1 <hello@hub.dev>: Sender address rejected: not owned by user", Some(("sender", "553 5.7.1 [address] Sender address rejected: not owned by user"))),
        ("RCPT", "550 5.1.8 Sender address rejected: Domain not found", Some(("sender", "550 5.1.8 Sender address rejected: Domain not found"))),
        ("MESSAGE", "554 5.7.60 Client does not have permissions to send as this sender", Some(("sender", "554 5.7.60 Client does not have permissions to send as this sender"))),
        ("RCPT", "554 5.7.1 <ola@example.com>: Relay access denied", Some(("other", "554 5.7.1 [address] Relay access denied"))),
        ("RCPT", "550 relay not permitted", Some(("other", "550 relay not permitted"))),
        ("RCPT", "554 5.7.1 Service unavailable; Client host [192.0.2.1] blocked using a list", Some(("other", "554 5.7.1 Service unavailable; Client host [192.0.2.1] blocked using a list"))),
        ("RCPT", "530 5.7.0 Authentication required", Some(("key", "530 5.7.0 Authentication required"))),
        ("MESSAGE", "550 5.4.5 Daily user sending limit exceeded.", Some(("other", "550 5.4.5 Daily user sending limit exceeded."))),
    ];
    let all = given_up.iter().map(|(command, answer)| (*command, *answer, false, None)).chain(tried_again.iter().map(|(command, answer, trouble)| (*command, *answer, true, *trouble)));

    for (index, (command, answer, again, trouble)) in all.enumerate() {
        let (_, _, sent, given) = world.queue();
        world.assign("WEB-1", ola_id).await;
        smtp.answer(command, answer);
        assert_eq!(world.round(), Duration::from_secs(1), "{answer}: the queue goes on");
        assert_eq!(world.queue(), if again { (1, 1, sent, given) } else { (0, 0, sent, given + 1) }, "{answer}");
        assert_eq!(world.trouble().await, trouble.map(|(why, said)| (why.to_string(), format!("{not_taken}{said}"))), "{answer}");

        // The next one, to somebody else, does not wait for it, and ends the trouble.
        world.assign("WEB-2", if index % 2 == 0 { jan_id } else { ola_id }).await;
        world.round();
        assert_eq!((world.queue().2, world.trouble().await), (sent + 1, None), "{answer}");
        world.pass(2);
        world.round();
        assert_eq!(world.queue().0, 0, "{answer}");
        world.assign("WEB-1", jan_id).await;
        world.round();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mail_whose_answer_was_lost_comes_again_under_the_same_message_id() {
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, ola_id) = World::sending_through(open(port)).await;
    world.assign("WEB-1", ola_id).await;
    smtp.answer("MESSAGE", "");
    world.round();
    assert_eq!((world.queue(), smtp.count()), ((1, 1, 0, 0), 1));
    assert_eq!(world.trouble().await, cause("connection", "The mail server closed the connection without an answer"));
    world.pass(2);
    world.round();
    assert_eq!((world.queue(), smtp.count(), world.trouble().await), ((0, 0, 1, 0), 2, None));
    let letters = smtp.letters.lock().unwrap().clone();
    assert_eq!(letters[0].header("Message-ID"), letters[1].header("Message-ID"));

    // Mail that a request sends is tried twice at once.
    smtp.answer("MESSAGE", "");
    world.admin.post("/api/admin/mail/test", json!({})).await;
    let letters = smtp.letters.lock().unwrap().clone();
    assert_eq!((letters.len(), letters[2].header("Message-ID")), (4, letters[3].header("Message-ID")));
}

/// A daily limit holds for every mail and says nothing about the address. A message to everybody (TEAM-200) may
/// need days to go out under one, so it is not given up for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_everybody_outlasts_the_daily_limit_of_the_mail_server() {
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, ola_id) = World::sending_through(open(port)).await;
    world.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email = 'ola@corp.dev' WHERE id = ?1", [ola_id])?)).unwrap();
    let message = |key: &str| json!({ "key": key, "audience": "accounts", "subjectPl": "Regulamin", "bodyPl": "Nowy.", "subjectEn": "Terms", "bodyEn": "New." });
    world.admin.post("/api/admin/messages", message("k1")).await;

    for _ in 0..12 {
        smtp.answer("MESSAGE", "550 5.4.5 Daily user sending limit exceeded.");
        world.round();
        world.pass(12 * 60);
    }

    assert_eq!((world.queue(), smtp.count()), ((1, 7, 0, 0), 12));
    world.round();
    assert_eq!(world.queue(), (0, 0, 1, 0));

    // A try whose answer was lost may have brought the mail, so those are counted as for any other.
    world.admin.post("/api/admin/messages", message("k2")).await;

    for _ in 0..8 {
        smtp.answer("MESSAGE", "");
        world.round();
        world.pass(12 * 60);
    }

    assert_eq!(world.queue(), (0, 0, 1, 1));
}

/// Nothing counts how often a summary was tried, and one that waits is tried every ten minutes until the next day's.
#[tokio::test(flavor = "multi_thread")]
async fn a_daily_summary_that_may_have_arrived_is_not_sent_again() {
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, _) = World::sending_through(open(port)).await;
    let (mut jan, _) = world.admin.member("Jan Kowal", "jan@example.com").await;
    jan.patch("/api/me/mail", json!({ "kinds": { "mention": "digest" } })).await;
    world.admin.post("/api/issues/WEB-5/comments", json!({ "body": "Could @jan.kowal look at the totals?" })).await;

    // Refused, so it did not arrive: tried again.
    smtp.answer("MESSAGE", "451 4.3.0 Try again later");
    world.round();
    assert_eq!((smtp.count(), world.trouble().await.unwrap().0.as_str()), (1, "other"));

    // Taken without an answer, however often that happens.
    for _ in 0..4 {
        smtp.answer("MESSAGE", "");
    }

    for _ in 0..4 {
        world.pass(11);
        world.round();
        assert_eq!(smtp.count(), 2);
        assert_eq!(world.trouble().await, cause("connection", "The mail server closed the connection without an answer"));
    }
}

/// What the server said is about the instance: its administrator reads it, and somebody who invites
/// hears only that it did not go.
#[tokio::test(flavor = "multi_thread")]
async fn the_administrator_alone_reads_what_the_server_said_and_nobody_the_password() {
    let (smtp, port) = Smtp::start(Encryption::Offered, "PLAIN");
    let (mut world, _) = World::sending_through(signing_in(port, "starttls")).await;
    let (mut anna, anna_id) = world.admin.member("Anna Owner", "anna@hub.dev").await;
    world.admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let zofia = json!({ "name": "Zofia Maj", "email": "zofia@hub.dev" });
    let encoded = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    let sent = encoded(&format!("\0team-hub\0{PASSWORD}"));

    smtp.answer("AUTH", "535 5.7.8 Wrong user name or password for team-hub at mx3.corp.local");
    let (status, body) = anna.send(Method::POST, "/api/invitations", Some(zofia.clone())).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let general = "The mail server of this instance did not take the message; its administrator sees why in Settings → E-mail";
    assert_eq!(body["error"]["message"], general);
    assert_eq!(world.trouble().await.unwrap().1, "The mail server refused the sign-in: 535 5.7.8 Wrong user name or password for team-hub at mx3.corp.local");
    assert_eq!(anna.refused(Method::GET, "/api/admin/mail", None).await, StatusCode::FORBIDDEN);

    // A server may repeat what it was sent, whole or cut.
    for repeated in [
        format!("AUTH PLAIN {sent}"),
        format!("\"AUTH PLAIN {}\"", &sent[..20]),
        format!("({})", encoded(PASSWORD)),
        PASSWORD.to_string(),
    ] {
        smtp.answer("AUTH", &format!("500 5.5.2 Not known: {repeated}"));
        let said = world.test().await;
        assert!(said.starts_with("The mail server refused the sign-in: 500 5.5.2 Not known: ") && said.contains("[password]"), "{said}");

        for part in [PASSWORD, "zażółć", &sent[..20], &encoded(PASSWORD)[..12]] {
            assert!(!said.contains(part) && !world.trouble().await.unwrap().1.contains(part), "{said}");
        }
    }

    // Some say what is wrong with every mail only in their answer to the recipient. Somebody who has
    // just registered, and belongs to no organization, hears no more of it either.
    let mut nina = Client::new(world.admin.router.clone());
    nina.post("/api/register", json!({ "name": "Nina Newcomer", "email": "nina@hub.dev", "password": "long enough", "language": "en" })).await;
    nina.post("/api/login", json!({ "email": "nina@hub.dev", "password": "long enough" })).await;

    for said in [
        "554 5.7.1 Service unavailable; Client host [192.0.2.1] blocked using a list",
        "554 5.7.1 Relay access denied",
        "553 5.7.1 <hello@hub.dev>: Sender address rejected: not owned by user team-hub",
        "451 4.3.5 Server configuration error",
        "",
    ] {
        for (person, path, asked) in [(&mut anna, "/api/invitations", &zofia), (&mut nina, "/api/me/confirm-address", &json!({ "language": "en" }))] {
            smtp.answer("RCPT", said);
            smtp.answer("RCPT", said);
            let (status, body) = person.send(Method::POST, path, Some(asked.clone())).await;
            assert_eq!((status, &body["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!(general)), "{path}: {said}");
        }

        smtp.answer("RCPT", said);
        smtp.answer("RCPT", said);
        let told = world.test().await;
        assert!(if said.is_empty() { told == "The mail server closed the connection without an answer" } else { told.ends_with(said) }, "{told}");
    }

    // What it says about one recipient, whoever writes to them has to read.
    smtp.answer("RCPT", "550 5.1.1 <zofia@hub.dev>: User unknown");
    let (_, body) = anna.send(Method::POST, "/api/invitations", Some(zofia)).await;
    assert_eq!(body["error"]["message"], "The mail server did not take the message: 550 5.1.1 <zofia@hub.dev>: User unknown");
}

/// The server's log, as `main` sets it up.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl io::Write for Written {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);

        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_log_names_nobody_a_refused_mail_was_to() {
    let written = Written::default();
    let writer = written.clone();
    let subscriber = tracing_subscriber::fmt().with_target(false).with_ansi(false).with_writer(move || writer.clone()).finish();
    // For the whole process: requests are answered on other threads than this one.
    tracing::subscriber::set_global_default(subscriber).expect("no other test sets a subscriber");
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, _) = World::sending_through(open(port)).await;
    let refuse = |email: &str| smtp.answer("RCPT", &format!("550 5.1.1 <{email}>: User unknown to its server"));

    refuse("invited@logged.dev");
    let (status, body) = world.admin.send(Method::POST, "/api/invitations", Some(json!({ "name": "Iga", "email": "invited@logged.dev" }))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(body.to_string().contains("<invited@logged.dev>"), "whoever typed the address reads it: {body}");
    refuse("rita@logged.dev");
    let mut rita = Client::new(world.admin.router.clone());
    rita.post("/api/register", json!({ "name": "Rita", "email": "rita@logged.dev", "password": "long enough", "language": "en" })).await;
    // She has an account that no organization here made, so adding her asks her first.
    refuse("rita@logged.dev");
    world.admin.post("/api/users", json!({ "name": "Rita", "email": "rita@logged.dev" })).await;
    refuse("rita@logged.dev");
    rita.post("/api/password-reset", json!({ "email": "rita@logged.dev" })).await;

    // The last one is mailed after the answer.
    let log = || String::from_utf8(written.0.lock().unwrap().clone()).unwrap();
    let lines = [
        "code=\"upstream\"",
        "an invitation was kept without its message:",
        "a mail about registering did not go out:",
        "a mail about a new password did not go out:",
    ];
    let began = std::time::Instant::now();

    while !log().contains(lines[3]) && began.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    for line in lines {
        let refused = "The mail server did not take the message: 550 5.1.1 [address] User unknown to its server";
        assert!(log().lines().any(|written| written.contains(line) && written.contains(refused)), "{line}: {}", log());
    }

    assert!(!log().contains("logged.dev"), "{}", log());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_without_the_encryption_that_was_chosen() {
    // STARTTLS is chosen, and the server (or somebody on the way) does not offer it.
    let (smtp, port) = Smtp::start(Encryption::Never, "PLAIN");
    let (mut world, ola_id) = World::sending_through(signing_in(port, "starttls")).await;
    world.assign("WEB-1", ola_id).await;
    assert_eq!((world.round(), world.queue()), (FIVE_MINUTES, (1, 0, 0, 0)));
    assert_eq!(world.trouble().await, cause("encryption", "The mail server does not offer to encrypt the connection (STARTTLS), so nothing was sent to it"));
    assert_eq!(smtp.last_talk(), ["EHLO hub.example"], "neither the password nor the mail");

    // TLS is chosen, and the server speaks without it.
    world.save(json!({ "smtp": signing_in(port, "tls") })).await;
    assert_eq!((world.round(), world.queue()), (FIVE_MINUTES, (1, 0, 0, 0)));
    let (why, said) = world.trouble().await.unwrap();
    assert!(why == "encryption" && said.starts_with("The connection to the mail server could not be encrypted: "), "{why}: {said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_certificate_somebody_known_vouches_for_is_taken_and_the_companys_own_authority_may() {
    for (security, encryption) in [("starttls", Encryption::Offered), ("tls", Encryption::FromTheStart)] {
        let (smtp, port) = Smtp::start(encryption, "PLAIN");
        let mut world = World::start(false).await;
        world.save(json!({ "transport": "smtp", "from": "hello@hub.dev", "smtp": signing_in(port, security) })).await;
        let said = world.test().await;
        assert!(said.starts_with("The connection to the mail server could not be encrypted: invalid peer certificate: "), "{security}: {said}");
        assert_eq!(world.trouble().await, cause("encryption", &said));
        assert!(smtp.last_talk().iter().all(|line| line.starts_with("EHLO") || line == "STARTTLS"), "{:?}", smtp.last_talk());

        let mut world = World::start(true).await;
        world.save(json!({ "transport": "smtp", "from": "hello@hub.dev", "smtp": signing_in(port, security) })).await;
        world.admin.post("/api/admin/mail/test", json!({})).await;
        assert_eq!((smtp.count(), smtp.last().encrypted, smtp.last().user.as_deref()), (1, true, Some("team-hub")), "{security}");

        // The certificate is for the server's name, not for its address.
        let mut by_address = signing_in(port, security);
        by_address["host"] = json!("127.0.0.1");
        world.save(json!({ "smtp": by_address })).await;
        let said = world.test().await;
        assert!(said.starts_with("The connection to the mail server could not be encrypted: invalid peer certificate: certificate not valid for name"), "{security}: {said}");
        assert_eq!(smtp.count(), 1);
    }
}

#[test]
fn a_file_without_the_authoritys_certificate_stops_the_start() {
    assert!(smtp_ca(&authority()).is_ok());

    for (file, why) in [(fixture("no-such-file.pem"), "No such file"), (fixture("smtp-test-server-key-not-a-secret.pem"), "no certificate found")] {
        let message = smtp_ca(&file).unwrap_err().message;
        assert!(message.starts_with("TEAM_HUB_SMTP_CA: ") && message.contains(file.to_str().unwrap()) && message.contains(why), "{message}");
    }

    let broken = std::env::temp_dir().join(format!("team-hub-smtp-ca-{}.pem", std::process::id()));
    std::fs::write(&broken, "-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n").unwrap();
    assert!(smtp_ca(&broken).unwrap_err().message.starts_with("TEAM_HUB_SMTP_CA: "));
    std::fs::remove_file(&broken).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_an_smtp_server_cannot_be_given_fails_alone_and_a_domain_in_other_letters_does_not() {
    let (smtp, port) = Smtp::start(Encryption::Never, "");
    let (mut world, _) = World::sending_through(open(port)).await;

    world.admin.post("/api/invitations", json!({ "name": "Zofia Maj", "email": "zofia@żółw.pl" })).await;
    assert_eq!(smtp.last().to, "zofia@xn--w-uga1v8h.pl");
    let (status, body) = world.admin.send(Method::POST, "/api/invitations", Some(json!({ "name": "Zofia Maj", "email": "żofia@hub.dev" }))).await;
    assert_eq!((status, &body["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!("The recipient is not written as an address an SMTP server takes")));
    assert_eq!(world.trouble().await, None);

    world.save(json!({ "from": "TeamHub <halló@hub.dev>" })).await;
    assert_eq!(world.test().await, "The sender is not written as an address an SMTP server takes");
    assert_eq!(world.trouble().await.unwrap().0, "sender");
    assert_eq!(smtp.count(), 1);
}
