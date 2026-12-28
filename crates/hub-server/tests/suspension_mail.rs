//! The mail about a suspension (TEAM-199, `services::outbox`): the person of a suspended account and the
//! owners of a suspended organization are mailed the reason, in their language, also when the program
//! itself suspends an account made for a barred address; nobody else learns why an account is suspended.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::resend::Resend;
use common::{join_org, other_org, Client};
use hub_app::services::outbox::Postman;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

const REASON: &str = "Invitations <b>sent</b> to \"strangers\"\nTwice";
const REASON_IN_HTML: &str = "Invitations &lt;b&gt;sent&lt;/b&gt; to &quot;strangers&quot;<br>Twice";
const WAITING: &str = "SELECT count(*) FROM mail_outbox WHERE kind IN ('account_suspended', 'org_suspended')";

/// Organization 1, the administrator's, and organization 2, "Other company": its owner Olga, who reads
/// Polish, and its member Mia, who reads English.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    mia: Client,
    resend: Arc<Resend>,
    postman: Postman,
}

async fn scene() -> Scene {
    scene_with(None, true).await
}

async fn scene_with(contact: Option<&str>, mail: bool) -> Scene {
    let (resend, url) = Resend::start();
    let directory = std::env::temp_dir().join(format!("team-hub-suspension-mail-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { resend_url: url, base_url: "https://hub.example/".to_string(), contact: contact.map(str::to_string), ..Config::for_tests(directory) };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.dev").await;
    let (mut mia, _) = olga.member("Mia Member", "mia@other.dev").await;
    olga.patch("/api/me/mail", json!({ "language": "pl" })).await;
    mia.patch("/api/me/mail", json!({ "language": "en" })).await;

    if mail {
        admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    }

    let postman = Postman::new(&app, Utc::now);

    Scene { app, admin, olga, mia, resend, postman }
}

impl Scene {
    async fn suspend(&mut self, email: &str) {
        self.admin.post("/api/admin/accounts/suspend", json!({ "email": email, "reason": REASON })).await;
    }

    async fn restore(&mut self, email: &str) {
        let id = self.count(&format!("SELECT id FROM user WHERE email = '{email}'"));
        self.admin.post(&format!("/api/admin/accounts/{id}/restore"), json!({})).await;
    }

    async fn suspend_organization(&mut self) {
        self.admin.post("/api/admin/organizations/2/suspend", json!({ "reason": REASON })).await;
    }

    fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
    }

    fn exec(&self, sql: &str) {
        self.app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
    }

    /// The mails that go out when the queue is worked through once: to whom, and what each says.
    fn mails(&self) -> Vec<(String, Value)> {
        let from = self.resend.count();
        self.postman.round().unwrap();

        self.resend.sent.lock().unwrap()[from..].iter().map(|(_, mail)| (mail["to"][0].as_str().unwrap().to_string(), mail.clone())).collect()
    }

    /// The only mail that goes out, which is to `email`.
    fn mail_to(&self, email: &str) -> Value {
        let mut mails = self.mails();
        assert_eq!(mails.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), [email]);

        mails.remove(0).1
    }

    /// Why the last mail about a suspension that was not sent was given up.
    fn given_up(&self) -> String {
        self.app
            .read(|connection| {
                Ok(connection.query_row("SELECT error FROM mail_outbox WHERE sent_at IS NULL AND given_up_at IS NOT NULL ORDER BY id DESC LIMIT 1", [], |row| row.get(0))?)
            })
            .expect("a mail given up")
    }

    /// Deletes the account of Mia while it is suspended, so that her address is barred.
    async fn bar_mias_address(&mut self) {
        self.suspend("mia@other.dev").await;
        self.admin.post("/api/admin/accounts/delete", json!({ "email": "mia@other.dev", "organizations": [] })).await;
        assert_eq!(self.count(WAITING), 0, "what waited for a deleted account goes with it");
    }
}

fn has(mail: &Value, part: &str, expected: &[&str]) {
    let text = mail[part].as_str().unwrap();

    for expected in expected {
        assert!(text.contains(expected), "no {expected:?} in: {text}");
    }
}

/// What a mail about the suspension that began last says of when.
fn since(scene: &Scene, table: &str) -> String {
    let at: String = scene
        .app
        .read(|connection| Ok(connection.query_row(&format!("SELECT suspended_at FROM {table} WHERE suspended_at IS NOT NULL"), [], |row| row.get(0))?))
        .unwrap();

    format!("{} (UTC)", at[..16].replace('T', " "))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_of_a_suspended_account_is_mailed_the_reason_and_nobody_else_is() {
    let mut s = scene().await;
    s.suspend("mia@other.dev").await;
    assert_eq!(s.resend.count(), 0, "nothing goes out while the suspension is saved");

    let mail = s.mail_to("mia@other.dev");
    let since = since(&s, "user");
    assert_eq!(mail["subject"], "Your TeamHub account is suspended");
    has(&mail, "text", &["suspended the account with the address mia@other.dev", &since, &format!("Reason: {REASON}"), "write to the administrator of this TeamHub.", "https://hub.example/login\n"]);
    has(&mail, "html", &[&format!("<p style=\"white-space:pre-wrap\">Reason: {REASON_IN_HTML}</p>")]);
    assert!(mail["headers"]["List-Unsubscribe"].is_null(), "nobody chooses this mail off");
    assert!(mail["reply_to"].is_null(), "no contact, nobody known to read a reply");
    assert!(s.mails().is_empty(), "once");

    // The organization knows that she is suspended; the reason is in nothing it can read, nor in the queue.
    for path in ["/api/users", "/api/admin/access", "/api/org/audit", "/api/notifications", "/api/bootstrap"] {
        let (status, answer) = s.olga.send(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert!(!answer.to_string().contains("strangers"), "{path}: {answer}");
    }
    assert_eq!(s.count("SELECT count(*) FROM mail_outbox WHERE topic || excerpt || coalesce(error, '') LIKE '%strangers%'"), 0);
    assert_eq!(s.count("SELECT count(*) FROM event WHERE payload LIKE '%strangers%'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mail_about_an_account_is_in_polish_for_whoever_reads_polish_and_names_the_contact() {
    let mut s = scene_with(Some("kontakt@hub.dev"), true).await;
    s.suspend("olga@other.dev").await;

    let mail = s.mail_to("olga@other.dev");
    let since = since(&s, "user");
    assert_eq!(mail["subject"], "Twoje konto w TeamHub zostało zawieszone");
    has(&mail, "text", &["zawiesił konto z adresem olga@other.dev", &since, &format!("Powód: {REASON}"), "napisz do administratora: kontakt@hub.dev"]);
    assert_eq!(mail["reply_to"], "kontakt@hub.dev", "a reply reaches whoever decided");
    assert!(mail["headers"].is_null(), "{mail}");
    has(&mail, "html", &[REASON_IN_HTML]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owners_of_a_suspended_organization_are_mailed_the_reason_each_in_their_language() {
    let mut s = scene_with(Some("https://hub.dev/contact"), true).await;
    let (mut otto, otto_id) = s.olga.member("Otto Owner", "otto@other.dev").await;
    otto.patch("/api/me/mail", json!({ "language": "en" })).await;
    let (_, ivy_id) = s.olga.member("Ivy Idle", "ivy@other.dev").await;
    s.exec(&format!("UPDATE org_member SET role = 'owner', active = user_id != {ivy_id} WHERE user_id IN ({otto_id}, {ivy_id})"));
    // An owner whose own account is suspended still owns the organization.
    s.suspend("otto@other.dev").await;
    s.mail_to("otto@other.dev");

    s.suspend_organization().await;

    let mut mails = s.mails();
    mails.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(mails.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["olga@other.dev", "otto@other.dev"], "the active owners alone");
    let since = since(&s, "organization");
    let polish = &mails[0].1;
    assert_eq!(polish["subject"], "Organizacja „Other company” w TeamHub została zawieszona");
    has(polish, "text", &["zawiesił organizację „Other company”", &since, &format!("Powód: {REASON}"), "https://hub.dev/contact", "https://hub.example/settings/organization?org=2\n"]);
    assert!(polish["reply_to"].is_null(), "nobody replies to a page");
    has(polish, "html", &[REASON_IN_HTML]);
    let english = &mails[1].1;
    assert_eq!(english["subject"], "The organization \u{201c}Other company\u{201d} on TeamHub is suspended");
    has(english, "text", &["suspended the organization \u{201c}Other company\u{201d}", &since, &format!("Reason: {REASON}"), "https://hub.dev/contact"]);
}

/// A barred address (`accounts::pass_bar_on`): its new account is suspended by the program itself, and the
/// address hears of it once, in the language of the invitation. The owner cannot tell it from any other.
#[tokio::test(flavor = "multi_thread")]
async fn the_barred_address_an_owner_invites_is_mailed_and_the_owner_learns_nothing() {
    let mut s = scene().await;
    s.bar_mias_address().await;
    let invitation = |email: &str| json!({ "name": "Mia Again", "email": email, "language": "pl" });

    let (of_any, any) = s.olga.send(Method::POST, "/api/invitations", Some(invitation("nina@new.dev"))).await;
    assert!(s.mails().is_empty(), "nothing but the invitation goes to any other address");
    let (of_barred, barred) = s.olga.send(Method::POST, "/api/invitations", Some(invitation("mia@other.dev"))).await;
    let told = |answer: &Value| answer.as_object().unwrap().iter().filter(|(key, _)| !["email", "sentAt", "expiresAt"].contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect::<Vec<_>>();
    assert_eq!((of_barred, told(&barred)), (of_any, told(&any)));

    let mail = s.mail_to("mia@other.dev");
    let since = since(&s, "user");
    assert_eq!(mail["subject"], "Twoje konto w TeamHub zostało zawieszone");
    has(&mail, "text", &["Program sam", "mia@other.dev", &since, "Powód: Konto z tym adresem zostało usunięte, gdy było zawieszone."]);
    assert!(!mail.to_string().contains("An account with this address"), "{mail}");

    // Invited again, by this organization or another, the same account waits: nothing new to tell.
    s.olga.post("/api/invitations", invitation("mia@other.dev")).await;
    s.admin.post("/api/invitations", invitation("mia@other.dev")).await;
    assert!(s.mails().is_empty());
    let pending = s.olga.get("/api/invitations").await;
    assert!(!pending.to_string().contains("suspen"), "{pending}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mail_about_a_barred_address_is_in_english_when_the_invitation_was() {
    let mut s = scene().await;
    s.bar_mias_address().await;
    s.olga.post("/api/invitations", json!({ "name": "Mia Again", "email": "mia@other.dev", "language": "en" })).await;

    let mail = s.mail_to("mia@other.dev");
    assert_eq!(mail["subject"], "Your TeamHub account is suspended");
    has(&mail, "text", &["The program itself", "Reason: An account with this address was deleted while it was suspended."]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_mail_goes_once_the_suspension_is_over_and_one_goes_about_the_next() {
    let mut s = scene().await;
    s.suspend("mia@other.dev").await;
    s.suspend_organization().await;
    s.restore("mia@other.dev").await;
    s.admin.post("/api/admin/organizations/2/restore", json!({})).await;
    assert!(s.mails().is_empty());
    assert_eq!(s.given_up(), "The suspension is over, or no longer this person's to hear of");

    // Suspended, restored and suspended again before anything went: the last suspension alone is told.
    s.suspend("mia@other.dev").await;
    s.restore("mia@other.dev").await;
    s.exec("UPDATE mail_outbox SET created_at = '2026-01-01T00:00:00.000Z' WHERE sent_at IS NULL AND given_up_at IS NULL");
    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "mia@other.dev", "reason": "The second reason" })).await;
    has(&s.mail_to("mia@other.dev"), "text", &["Reason: The second reason"]);

    // Somebody who gave the organization up meanwhile is not told.
    s.suspend_organization().await;
    s.exec("UPDATE org_member SET role = 'member' WHERE org_id = 2");
    assert!(s.mails().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_that_takes_no_mail_gets_none() {
    let mut s = scene().await;
    s.exec("INSERT INTO mail_suppression (email, reason, at) VALUES ('mia@other.dev', 'bounced', '2026-01-01'), ('olga@other.dev', 'complained', '2026-01-01')");
    s.suspend("mia@other.dev").await;
    assert!(s.mails().is_empty());
    assert_eq!(s.given_up(), "Mail to this address bounced or was reported as spam");

    // The administrator sees whom no mail tells: they have to be told another way.
    let accounts = s.admin.get("/api/admin/accounts/suspended").await;
    assert_eq!((accounts[0]["email"].as_str(), accounts[0]["mailStopped"].as_bool()), (Some("mia@other.dev"), Some(true)), "{accounts}");
    let organizations = s.admin.get("/api/admin/organizations").await;
    let owners: Vec<_> = organizations.as_array().unwrap().iter().flat_map(|org| org["owners"].as_array().unwrap()).map(|owner| (owner["email"].as_str().unwrap(), owner["mailStopped"].as_bool().unwrap())).collect();
    assert!(owners.contains(&("olga@other.dev", true)) && owners.iter().filter(|(_, stopped)| *stopped).count() == 1, "{owners:?}");

    let (_, kim_id) = s.olga.member("Kim Imported", "kim@jira.invalid").await;
    join_org(&s.app, 1, kim_id);
    s.suspend("kim@jira.invalid").await;
    assert!(s.mails().is_empty());
    assert_eq!(s.given_up(), "No message can reach that address");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_mail_a_suspension_works_as_before_and_queues_nothing() {
    let mut s = scene_with(None, false).await;
    s.suspend("mia@other.dev").await;
    assert_eq!(s.mia.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    s.suspend_organization().await;
    assert_eq!(s.olga.get("/api/bootstrap").await["org"]["suspension"]["reason"], REASON);
    s.admin.post("/api/admin/accounts/delete", json!({ "email": "mia@other.dev", "organizations": [] })).await;
    s.admin.post("/api/invitations", json!({ "name": "Mia Again", "email": "mia@other.dev" })).await;
    assert_eq!(s.count("SELECT count(*) FROM user WHERE email = 'mia@other.dev' AND active = 0"), 1);
    assert_eq!((s.count(WAITING), s.resend.count()), (0, 0));

    // Mail set up later tells nothing of what came before it.
    s.admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert!(s.mails().is_empty());
}
