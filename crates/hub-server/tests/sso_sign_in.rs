//! People sign in through their organization's identity provider (TEAM-220): who goes in at once, who says yes to
//! something first, who is turned away and what the page says of it, and what each of them has afterwards. Then how
//! a person with a password connects the company account to theirs, and disconnects it.

mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use common::identity::let_in;
use common::oidc::{FakeProvider, CLIENT_ID, CLIENT_SECRET, SUBJECT};
use common::resend::Resend;
use common::{act_in, join_org, other_org, Client};
use http_body_util::BodyExt;
use hub_app::config::{LegalText, LegalTexts};
use hub_app::outbound::Outbound;
use hub_app::services::outbox::Postman;
use hub_app::services::retention;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);
const SSO: &str = "/api/org/sso";
const OWN: &str = "/api/me/sso";
const FINISH: &str = "/api/sso/finish";
const PASSWORD: &str = "long enough";
const ASKED: &str = "/sso/finish";
const REFUSED: &str = "/sso?error=refused";
/// Whatever a refused sign-in must leave as it was.
const EVERYTHING: &str = "SELECT (SELECT count(*) FROM user) || ' ' || (SELECT count(*) FROM session) || ' ' || (SELECT group_concat(user_id || subject) FROM user_identity)
    || ' ' || (SELECT group_concat(org_id || role || user_id || active) FROM org_member) || ' ' || (SELECT count(*) FROM invitation) || ' ' || (SELECT count(*) FROM org_audit)";

/// A browser: it keeps every cookie it is given, each under its name.
#[derive(Clone)]
struct Browser {
    router: Router,
    cookies: BTreeMap<String, String>,
    /// The cookies of the last answer, as they were set.
    set: Vec<String>,
}

impl Browser {
    async fn send(&mut self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Option<String>, Value) {
        let cookies: Vec<String> = self.cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
        let mut request = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");

        if !cookies.is_empty() {
            request = request.header(header::COOKIE, cookies.join("; "));
        }

        let request = request.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string()))).unwrap();
        let response = self.router.clone().oneshot(request).await.expect("the router answers");
        let text = |value: &header::HeaderValue| value.to_str().unwrap().to_string();
        let (status, location) = (response.status(), response.headers().get(header::LOCATION).map(text));
        self.set = response.headers().get_all(header::SET_COOKIE).iter().map(text).collect();

        for cookie in &self.set {
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();

            if cookie.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_string(), value.to_string());
            }
        }

        let bytes = response.into_body().collect().await.unwrap().to_bytes();

        (status, location, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Where opening `path` sends it.
    async fn landing(&mut self, path: &str) -> String {
        let (status, location, _) = self.send(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{path}");

        location.expect("a redirect")
    }

    async fn ok(&mut self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, _, answer) = self.send(method.clone(), path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");

        answer
    }

    async fn message(&mut self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let (status, _, answer) = self.send(method, path, body).await;

        (status, message(&answer))
    }

    /// What it is signed in as, for ordinary requests.
    async fn person(&self) -> Client {
        let session = self.cookies.get("th_session").expect("a session");
        let mut client = Client { cookie: Some(format!("th_session={session}")), ..Client::new(self.router.clone()) };
        client.get("/api/bootstrap").await;

        client
    }

    fn is_signed_in(&self) -> bool {
        self.cookies.contains_key("th_session")
    }
}

fn message(answer: &Value) -> String {
    answer["error"]["message"].as_str().unwrap_or_default().to_string()
}

/// Organization 1 with the instance's administrator, who is in it alone, and organization 2 ("Other company") of
/// Olga, whose people sign in at `provider` and which has proven acme.example, and acme.dev for invitations: no mail
/// goes to an address of the first.
struct Hub {
    app: App,
    router: Router,
    admin: Client,
    olga: Client,
    olga_id: i64,
    provider: FakeProvider,
    resend: Arc<Resend>,
}

impl Hub {
    async fn start() -> Self {
        Self::with(LegalTexts::default()).await
    }

    async fn with(legal: LegalTexts) -> Self {
        let provider = FakeProvider::start().await;
        let (resend, resend_url) = Resend::start();
        let directory = std::env::temp_dir().join(format!("team-hub-sso-sign-in-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&directory);
        let config = Config {
            sso: true,
            dns_url: provider.dns_url(),
            base_url: "https://hub.example/".to_string(),
            outbound: Outbound::for_tests(),
            legal,
            resend_url,
            client_ip_header: Some("x-real-ip".to_string()),
            ..Config::for_tests(directory)
        };
        assert!(!config.registration, "nobody registers here");
        let app = App::new(config, modules()).unwrap();
        let router = build_router(app.clone());
        let mut admin = Client::new(router.clone());
        admin.setup(false).await;
        admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
        let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
        olga.put(SSO, json!({ "issuer": provider.url, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET })).await;
        let hub = Self { app, router, admin, olga, olga_id, provider, resend };
        hub.exec(
            "UPDATE org_sso SET tested_at = '2026-01-01', enabled = 1;
             INSERT INTO org_domain (org_id, domain, proof_token, verified_at) VALUES (2, 'acme.example', 'p', '2026-01-01'), (2, 'acme.dev', 'p', '2026-01-01')",
        );

        hub
    }

    fn browser(&self) -> Browser {
        Browser { router: self.router.clone(), cookies: BTreeMap::new(), set: Vec::new() }
    }

    /// A person of organization 2 with a password.
    async fn member(&mut self, name: &str, email: &str, proven: bool) -> (Client, i64) {
        let (client, id) = self.olga.member(name, email).await;
        self.exec(&format!("UPDATE user SET email_proven = {} WHERE id = {id}", i64::from(proven)));

        (client, id)
    }

    /// A person of organization 1 alone, who has shown that they read their address.
    async fn elsewhere(&mut self, name: &str, email: &str) -> i64 {
        let (_, id) = self.admin.member(name, email).await;
        self.exec(&format!("UPDATE user SET email_proven = 1 WHERE id = {id}"));

        id
    }

    /// Who the provider says signs in there from now on.
    fn signs_in(&self, subject: &str, email: &str) {
        self.provider.state().claims = json!({ "sub": subject, "email": email });
    }

    /// `browser` goes to the provider and is about to come back.
    async fn trip(&self, browser: &mut Browser) -> String {
        let answer = browser.ok(Method::POST, "/api/sso/start", Some(json!({ "email": "anybody@acme.example" }))).await;

        self.provider.consent(answer["url"].as_str().unwrap())
    }

    /// Where `browser` lands after a whole trip.
    async fn arrive(&self, browser: &mut Browser) -> String {
        let back = self.trip(browser).await;

        browser.landing(&back).await
    }

    fn text(&self, sql: &str) -> String {
        self.app
            .read(|connection| Ok(connection.query_row(sql, [], |row| row.get::<_, Option<String>>(0))?))
            .unwrap_or_else(|error| panic!("{sql}: {}", error.message))
            .unwrap_or_default()
    }

    fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
    }

    fn exec(&self, sql: &str) {
        self.app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
    }

    /// The audit log of organization 2 about who came in how: kind and whom, oldest first.
    fn logged(&self) -> Vec<String> {
        let sql = "SELECT group_concat(line, ';') FROM (SELECT kind || ' ' || target_label AS line FROM org_audit
                   WHERE org_id = 2 AND (kind LIKE 'member.%sso%' OR kind = 'invitation.accepted') ORDER BY id)";

        self.text(sql).split(';').filter(|line| !line.is_empty()).map(String::from).collect()
    }

    /// Everything about `browser`'s sign-in is refused with the same words as any other, and nothing changed.
    async fn turned_away(&self, case: &str) {
        let before = self.text(EVERYTHING);
        let mut browser = self.browser();
        assert_eq!(self.arrive(&mut browser).await, REFUSED, "{case}");
        assert!(browser.cookies.is_empty(), "{case}: {:?}", browser.cookies);
        assert_eq!(self.text(EVERYTHING), before, "{case}");
        assert_eq!(self.count("SELECT count(*) FROM sso_sign_in"), 0, "{case}");
    }
}

// ---- Going in ----

#[tokio::test(flavor = "multi_thread")]
async fn somebody_the_company_vouches_for_goes_into_that_organization_for_a_day() {
    let mut hub = Hub::start().await;
    let (_, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    join_org(&hub.app, 1, mia_id);
    hub.signs_in("mia-at-acme", "Mia@ACME.example");
    let mut browser = hub.browser();

    // The browser gets a secret of its own for the trip, which goes nowhere else and ends with it.
    let back = hub.trip(&mut browser).await;
    let secret = browser.set[0].clone();
    for part in ["th_sso=", "HttpOnly", "SameSite=Lax", "Path=/api/sso", "Max-Age=600", "Secure"] {
        assert!(secret.contains(part), "{part}: {secret}");
    }
    assert_eq!(browser.landing(&back).await, "/");
    assert_eq!(browser.cookies.keys().collect::<Vec<_>>(), ["th_session"], "{:?}", browser.set);
    assert_eq!(hub.logged(), ["member.sso_connected Mia Member"]);

    let mut mia = browser.person().await;
    let boot = mia.get("/api/bootstrap").await;
    assert_eq!((&boot["user"]["id"], &boot["org"]["id"]), (&json!(mia_id), &json!(2)));
    assert_eq!(mia.get("/api/me/orgs").await.as_array().unwrap().len(), 1, "her other organization is out of its reach");
    let hours = "SELECT CAST(round((julianday(expires_at) - julianday('now')) * 24) AS INTEGER) FROM session WHERE sso_org_id = 2";
    assert_eq!(hub.count(hours), 24);

    // Known now, she comes back whatever address the provider gives, or none, and nothing more is connected.
    for email in [json!("somebody.else@elsewhere.example"), Value::Null] {
        hub.provider.state().claims = json!({ "sub": "mia-at-acme", "email": email });
        let mut browser = hub.browser();
        assert_eq!(hub.arrive(&mut browser).await, "/");
        assert_eq!(browser.person().await.get("/api/bootstrap").await["user"]["id"], json!(mia_id));
    }

    // Also after the organization gave the domain up: what is connected is not the domain's.
    hub.olga.delete("/api/org/sso/domains/acme.example").await;
    let answer = hub.browser().message(Method::POST, "/api/sso/start", Some(json!({ "email": "mia@acme.example" }))).await;
    assert!(answer.0 == StatusCode::CONFLICT && answer.1.starts_with("This domain has no company sign-in here"), "{answer:?}");
    assert_eq!(hub.logged().len(), 1);
    assert_eq!(hub.count("SELECT count(*) FROM user_identity"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_has_no_account_gets_one_after_saying_yes_where_the_owner_wants_that() {
    let terms = LegalText { english: "the terms".into(), polish: "regulamin".into() };
    let mut hub = Hub::with(LegalTexts { terms: Some(terms), ..LegalTexts::default() }).await;
    hub.provider.state().claims = json!({ "sub": "nina", "email": "Nina@acme.example", "name": "  Nina \n New  " });
    hub.turned_away("the organization lets nobody new in").await;

    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let mut browser = hub.browser();
    let before = hub.text(EVERYTHING);
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    assert_eq!(browser.ok(Method::GET, FINISH, None).await, json!({ "organization": "Other company", "email": "nina@acme.example", "asksTerms": true }));
    let refused = browser.message(Method::POST, FINISH, Some(json!({}))).await;
    assert_eq!(refused, (StatusCode::BAD_REQUEST, "Accept the terms to create an account".to_string()));
    assert!(!browser.is_signed_in());
    assert_eq!(hub.text(EVERYTHING), before, "neither coming back nor a refusal makes anything");

    let sent = hub.resend.sent.lock().unwrap().len();
    browser.ok(Method::POST, FINISH, Some(json!({ "acceptTerms": true }))).await;
    assert_eq!(browser.cookies.keys().collect::<Vec<_>>(), ["th_session"], "{:?}", browser.set);
    let mut nina = browser.person().await;
    let boot = nina.get("/api/bootstrap").await;
    assert_eq!((&boot["user"]["name"], &boot["user"]["email"], &boot["org"]["id"]), (&json!("Nina New"), &json!("nina@acme.example"), &json!(2)));
    let account = "SELECT (password_hash IS NULL) || ' ' || email_proven || ' ' || u.role || ' ' || m.role || ' ' || (SELECT count(*) FROM terms_acceptance t WHERE t.user_id = u.id)
                   FROM user u JOIN org_member m ON m.user_id = u.id WHERE u.email = 'nina@acme.example'";
    assert_eq!(hub.text(account), "1 0 member member 1");
    assert_eq!(hub.logged(), ["member.sso_connected Nina New", "member.joined_sso Nina New"]);

    // Olga reads who came and how.
    Postman::new(&hub.app, chrono::Utc::now).round().unwrap();
    let mails: Vec<Value> = hub.resend.sent.lock().unwrap()[sent..].iter().map(|(_, mail)| mail.clone()).collect();
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(mails[0]["to"], json!(["olga@other.example"]));
    let text = mails[0]["text"].as_str().unwrap();
    assert!(text.contains("Nina New (nina@acme.example) signed in through the identity provider and joined the organization") && text.contains("Role: member."), "{text}");

    // It is finished once, and from now on she is known.
    let over = browser.message(Method::POST, FINISH, Some(json!({ "acceptTerms": true }))).await;
    assert_eq!(over, (StatusCode::CONFLICT, "This sign-in took too long or was already finished. Start again".to_string()));
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/");

    // One without a name is called by their address.
    hub.provider.state().claims = json!({ "sub": "sam", "email": "sam.short@acme.example", "name": null });
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    let answer = browser.ok(Method::POST, FINISH, Some(json!({ "acceptTerms": true }))).await;
    assert_eq!(answer["user"]["name"], json!("sam.short"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_with_an_account_elsewhere_joins_with_it_after_saying_yes() {
    let mut hub = Hub::start().await;
    let ada_id = hub.elsewhere("Ada Elsewhere", "ada@acme.example").await;
    hub.turned_away("she is in another organization").await;

    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    assert_eq!(hub.count(&format!("SELECT count(*) FROM org_member WHERE user_id = {ada_id}")), 1, "not before she says so");
    assert_eq!(browser.ok(Method::GET, FINISH, None).await, json!({ "organization": "Other company", "email": "ada@acme.example", "asksTerms": false }));
    browser.ok(Method::POST, FINISH, Some(json!({}))).await;
    assert_eq!(browser.person().await.get("/api/bootstrap").await["org"]["id"], json!(2));
    assert_eq!(hub.text(&format!("SELECT group_concat(org_id || role) FROM org_member WHERE user_id = {ada_id}")), "1member,2member");
    assert_eq!(hub.count(&format!("SELECT count(*) FROM session WHERE user_id = {ada_id} AND sso_org_id = 2 AND org_id = 2")), 1);
    // Her password still lets her in everywhere.
    let mut own = Client::new(hub.router.clone());
    own.post("/api/login", json!({ "email": "ada@acme.example", "password": PASSWORD })).await;
    assert_eq!(own.get("/api/me/orgs").await.as_array().unwrap().len(), 2);

    // Another account whose address nobody has shown to read is not hers to join with.
    let id = hub.elsewhere("Una Unproven", "una@acme.example").await;
    hub.exec(&format!("UPDATE user SET email_proven = 0 WHERE id = {id}"));
    hub.signs_in("una", "una@acme.example");
    hub.turned_away("unproven, elsewhere").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_an_owner_added_without_a_password_claims_the_account() {
    let terms = LegalText { english: "the terms".into(), polish: "regulamin".into() };
    let mut hub = Hub::with(LegalTexts { terms: Some(terms), ..LegalTexts::default() }).await;
    let (_, ada_id) = hub.member("Ada Added", "ada@acme.example", false).await;
    hub.exec(&format!(
        "UPDATE user SET password_hash = NULL WHERE id = {ada_id};
         INSERT INTO password_link (user_id, token_hash, email, sent_by, org_id, sent_at, expires_at)
             VALUES ({ada_id}, 'handed', 'ada@acme.example', {}, 2, '2026-01-01', '2999-01-01')",
        hub.olga_id,
    ));
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    assert_eq!(browser.ok(Method::GET, FINISH, None).await["asksTerms"], json!(true));
    browser.ok(Method::POST, FINISH, Some(json!({ "acceptTerms": true }))).await;
    assert_eq!(browser.person().await.get("/api/bootstrap").await["user"]["id"], json!(ada_id));
    assert_eq!(hub.count("SELECT count(*) FROM password_link"), 0, "a link somebody else may hold opens it no more");
    assert_eq!(hub.logged(), ["member.sso_connected Ada Added"], "she was in already");
}

// ---- Turned away ----

/// Whoever runs the provider, and whoever signs in there, reads the same words whatever stands in the way.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_may_be_somebody_else_is_turned_away_with_the_same_words() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;

    for (case, claims) in [
        ("another company's address", json!({ "sub": "x", "email": "ada@elsewhere.example" })),
        ("a domain under the proven one", json!({ "sub": "x", "email": "ada@sub.acme.example" })),
        ("an address the provider has not verified", json!({ "sub": "x", "email": "ada@acme.example", "email_verified": false })),
        ("no address", json!({ "sub": "x", "email": null })),
    ] {
        hub.provider.state().claims = claims;
        hub.turned_away(case).await;
    }

    // Bob typed his colleague's address into his own account. The colleague does not get into it.
    let (_, bob_id) = hub.member("Bob Mistyped", "ada@acme.example", false).await;
    hub.signs_in("ada", "ada@acme.example");
    hub.turned_away("a member's address nobody has shown to read").await;
    // Nor does it help that Bob has a company account of his own there.
    hub.exec(&format!(
        "UPDATE user SET password_hash = NULL WHERE id = {bob_id};
         INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (1, {bob_id}, 'https://login.example', 'bob', '2026-01-01')"
    ));
    hub.turned_away("the same, of somebody who signs in through another organization").await;

    // The address went to somebody new at the company, who is not the person it was before.
    let (_, eve_id) = hub.member("Eve Earlier", "eve@acme.example", true).await;
    hub.signs_in("eve-1", "eve@acme.example");
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/");
    hub.signs_in("eve-2", "eve@acme.example");
    hub.turned_away("a second subject").await;

    // Switched off by an owner, gone, or suspended by the administrator: known or not, `jit` or not.
    let (mut dan, dan_id) = hub.member("Dan Different", "dan@acme.example", true).await;
    for (subject, email, id) in [("eve-1", "eve@acme.example", eve_id), ("dan", "dan@acme.example", dan_id)] {
        hub.signs_in(subject, email);
        hub.exec(&format!("UPDATE org_member SET active = 0 WHERE user_id = {id}"));
        hub.turned_away(&format!("{subject} is switched off")).await;
        hub.exec(&format!("UPDATE org_member SET active = 1 WHERE user_id = {id}"));
        hub.admin.post("/api/admin/accounts/suspend", json!({ "email": email, "reason": "Spam" })).await;
        hub.turned_away(&format!("{subject} is suspended")).await;
        hub.admin.post(&format!("/api/admin/accounts/{id}/restore"), json!({})).await;
        hub.exec(&format!("UPDATE user SET role = 'admin' WHERE id = {id}"));
        hub.turned_away(&format!("{subject} runs the instance")).await;
        hub.exec(&format!("UPDATE user SET role = 'member' WHERE id = {id}"));
    }
    dan.post("/api/login", json!({ "email": "dan@acme.example", "password": PASSWORD })).await;
    dan.post("/api/org/leave", json!({})).await;
    hub.turned_away("he left").await;
    hub.olga.delete(&format!("/api/users/{eve_id}/membership")).await;
    hub.signs_in("eve-1", "eve@acme.example");
    hub.turned_away("she was removed").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_the_administrator_closed_gets_no_account() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let sue_id = hub.elsewhere("Sue Suspended", "sue@acme.example").await;
    hub.admin.post("/api/admin/accounts/suspend", json!({ "email": "sue@acme.example", "reason": "Spam" })).await;
    hub.admin.post("/api/admin/accounts/delete", json!({ "email": "sue@acme.example", "organizations": [] })).await;
    assert_eq!(hub.count(&format!("SELECT count(*) FROM user WHERE id = {sue_id} AND barred_address IS NOT NULL")), 1);
    hub.signs_in("sue", "sue@acme.example");
    hub.turned_away("a barred address").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_new_gets_into_a_full_organization_or_one_to_be_deleted() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let (_, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    hub.signs_in("mia", "mia@acme.example");
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/");
    hub.elsewhere("Ada Elsewhere", "ada@acme.example").await;

    // One was already asked when it filled up: the refusal says why and changes nothing, and they can still finish.
    hub.signs_in("nina", "nina@acme.example");
    let mut waiting = hub.browser();
    assert_eq!(hub.arrive(&mut waiting).await, ASKED);
    hub.admin.put("/api/admin/orgs/2/limits", json!({ "people": 2 })).await;
    let before = hub.text(EVERYTHING);
    let (status, words) = waiting.message(Method::POST, FINISH, Some(json!({}))).await;
    assert!(status == StatusCode::CONFLICT && words.contains("people"), "{status} {words}");

    // The same for somebody with an account and for somebody without.
    for (subject, email) in [("nina", "nina@acme.example"), ("ada", "ada@acme.example")] {
        hub.signs_in(subject, email);
        assert_eq!(hub.arrive(&mut hub.browser()).await, "/sso?error=full", "{subject}");
    }
    hub.exec("UPDATE organization SET delete_after = '2999-01-01T00:00:00.000Z', deletion_requested_at = '2026-01-01T00:00:00.000Z' WHERE id = 2");
    for (subject, email) in [("nina", "nina@acme.example"), ("ada", "ada@acme.example")] {
        hub.signs_in(subject, email);
        assert_eq!(hub.arrive(&mut hub.browser()).await, "/sso?error=frozen", "{subject}");
    }
    let (status, words) = waiting.message(Method::GET, FINISH, None).await;
    assert!(status == StatusCode::LOCKED && words.contains("deleted"), "{status} {words}");
    assert_eq!(hub.text(EVERYTHING), before);

    // Whoever is in goes on coming in, to read what is there.
    hub.signs_in("mia", "mia@acme.example");
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, "/");
    assert_eq!(browser.person().await.get("/api/bootstrap").await["user"]["id"], json!(mia_id));

    hub.exec("UPDATE organization SET delete_after = NULL, deletion_requested_at = NULL WHERE id = 2");
    hub.admin.put("/api/admin/orgs/2/limits", json!({ "people": 3 })).await;
    waiting.ok(Method::POST, FINISH, Some(json!({}))).await;
}

// ---- Invitations ----

/// An owner's invitation lets in whoever the organization's settings alone would not, with the role it says.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_that_holds_is_answered_by_signing_in() {
    let mut hub = Hub::start().await;
    let ada_id = hub.elsewhere("Ada Elsewhere", "ada@acme.dev").await;
    hub.signs_in("ada", "ada@acme.dev");
    hub.olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let invite = json!({ "name": "Ada", "email": "ada@acme.dev", "orgRole": "owner", "language": "en" });

    // One that has run out counts as none, and so does one that was withdrawn.
    hub.olga.post("/api/invitations", invite.clone()).await;
    hub.exec("UPDATE invitation SET expires_at = '2026-01-01T00:00:00.000Z'");
    hub.turned_away("the invitation has run out").await;
    hub.olga.delete("/api/invitations/pending/ada@acme.dev").await;
    hub.turned_away("it was withdrawn").await;

    // Nor does one help an account whose address nobody has shown to read: the link in it does.
    hub.olga.post("/api/invitations", invite.clone()).await;
    hub.exec(&format!("UPDATE user SET email_proven = 0 WHERE id = {ada_id}"));
    hub.turned_away("invited, unproven").await;
    hub.exec(&format!("UPDATE user SET email_proven = 1 WHERE id = {ada_id}"));

    // Withdrawn while she reads the page that asks her.
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    hub.olga.delete("/api/invitations/pending/ada@acme.dev").await;
    let (status, words) = browser.message(Method::POST, FINISH, Some(json!({}))).await;
    assert!(status == StatusCode::FORBIDDEN && words.starts_with("Your company's sign-in does not let this account in here"), "{status} {words}");
    assert_eq!(hub.count("SELECT count(*) FROM user_identity"), 0);

    hub.olga.post("/api/invitations", invite.clone()).await;
    assert_eq!(browser.ok(Method::GET, FINISH, None).await["organization"], json!("Other company"));
    browser.ok(Method::POST, FINISH, Some(json!({}))).await;
    let place = format!("SELECT role || active FROM org_member WHERE org_id = 2 AND user_id = {ada_id}");
    assert_eq!(hub.text(&place), "owner1", "the invitation's role");
    assert_eq!(hub.count("SELECT count(*) FROM invitation"), 0, "it is used up");
    assert_eq!(hub.logged(), ["member.sso_connected Ada Elsewhere", "invitation.accepted Ada Elsewhere"]);

    // Switched off, she is in again once an owner switches her on: an invitation cannot be sent to her.
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    hub.olga.patch(&format!("/api/users/{ada_id}"), json!({ "active": false })).await;
    hub.turned_away("switched off").await;
    assert_eq!(hub.olga.refused(Method::POST, "/api/invitations", Some(invite)).await, StatusCode::CONFLICT);
    hub.olga.patch(&format!("/api/users/{ada_id}"), json!({ "active": true })).await;
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/");

    // Removed, she comes back with a new invitation alone, though the provider knows her and `jit` is on.
    hub.olga.delete(&format!("/api/users/{ada_id}/membership")).await;
    hub.turned_away("removed").await;
    hub.olga.post("/api/invitations", json!({ "name": "Ada", "email": "ada@acme.dev", "orgRole": "member", "language": "en" })).await;
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    browser.ok(Method::POST, FINISH, Some(json!({}))).await;
    assert_eq!(hub.text(&place), "member1");
    assert_eq!((hub.count("SELECT count(*) FROM invitation"), hub.count("SELECT count(*) FROM user_identity")), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_invited_who_has_no_password_answers_the_invitation_itself() {
    let mut hub = Hub::start().await;
    hub.olga.post("/api/invitations", json!({ "name": "Ivy Invited", "email": "ivy@acme.dev", "orgRole": "owner", "language": "en" })).await;
    hub.signs_in("ivy", "ivy@acme.dev");

    for jit in [false, true] {
        hub.olga.patch(SSO, json!({ "jit": jit })).await;
        hub.turned_away(&format!("invited, no password, jit {jit}")).await;
    }
    let lasts = hub.text("SELECT expires_at FROM invitation");
    hub.exec("UPDATE invitation SET expires_at = '2026-01-01T00:00:00.000Z'");
    hub.turned_away("it has run out: an owner sends a new one").await;
    hub.exec(&format!("UPDATE invitation SET expires_at = '{lasts}'"));

    // Its link gives her an account in the role she was invited for, and from then on the company's sign-in works.
    let text = hub.resend.last()["text"].as_str().unwrap().to_string();
    let token = text.split_once("https://hub.example/invite#").expect("a link").1.split_whitespace().next().unwrap().to_string();
    Client::new(hub.router.clone()).post("/api/invitations/accept", json!({ "token": token, "password": PASSWORD })).await;
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/");
    assert_eq!(hub.text("SELECT m.role FROM org_member m JOIN user u ON u.id = m.user_id WHERE u.email = 'ivy@acme.dev'"), "owner");

    // One that was withdrawn, or that another organization sent and let run out, leaves an address like any other.
    hub.olga.post("/api/invitations", json!({ "name": "Will Withdrawn", "email": "will@acme.dev", "language": "en" })).await;
    hub.olga.delete("/api/invitations/pending/will@acme.dev").await;
    hub.admin.post("/api/invitations", json!({ "name": "Zoe Elsewhere", "email": "zoe@acme.dev", "language": "en" })).await;
    hub.exec("UPDATE invitation SET expires_at = '2026-01-01T00:00:00.000Z'");
    for name in ["will", "zoe"] {
        hub.signs_in(name, &format!("{name}@acme.dev"));
        let mut browser = hub.browser();
        assert_eq!(hub.arrive(&mut browser).await, ASKED, "{name}");
        browser.ok(Method::POST, FINISH, Some(json!({}))).await;
        let place = format!("SELECT group_concat(m.org_id || m.role) FROM org_member m JOIN user u ON u.id = m.user_id WHERE u.email = '{name}@acme.dev'");
        assert_eq!(hub.text(&place), "2member", "{name}");
    }
}

// ---- After the provider was removed ----

#[tokio::test(flavor = "multi_thread")]
async fn an_account_left_without_a_way_in_is_connected_again_in_the_same_organization_alone() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    browser.ok(Method::POST, FINISH, Some(json!({}))).await;
    let ada_id = hub.count("SELECT id FROM user WHERE email = 'ada@acme.example'");
    let mut inside = browser.person().await;

    hub.olga.delete(SSO).await;
    assert_eq!(inside.refused(Method::GET, "/api/me/orgs", None).await, StatusCode::UNAUTHORIZED);
    let entered = json!({ "issuer": hub.provider.url, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET });
    hub.olga.put(SSO, entered.clone()).await;
    let answer = hub.browser().message(Method::POST, "/api/sso/start", Some(json!({ "email": "ada@acme.example" }))).await;
    assert_eq!(answer.0, StatusCode::CONFLICT, "not before the new one is tested and switched on");
    hub.exec("UPDATE org_sso SET tested_at = '2026-01-01'");
    hub.olga.patch(SSO, json!({ "enabled": true })).await;

    // Another organization's provider, which another organization let in through, has no claim on it.
    let first = "!1";
    let left = hub.text(&format!("SELECT password_hash FROM user WHERE id = {ada_id}"));
    assert_eq!(left, "!2");
    hub.exec(&format!("UPDATE user SET password_hash = '{first}' WHERE id = {ada_id}"));
    hub.turned_away("the provider of organization 1 let her in").await;
    hub.exec(&format!("UPDATE user SET password_hash = '{left}' WHERE id = {ada_id}"));

    // Nor in this one, when the domain is not proven any more.
    hub.exec("UPDATE org_domain SET domain = 'acme2.example' WHERE domain = 'acme.example'");
    let mut browser = hub.browser();
    let answer = browser.ok(Method::POST, "/api/sso/start", Some(json!({ "email": "ada@acme2.example" }))).await;
    assert_eq!(browser.landing(&hub.provider.consent(answer["url"].as_str().unwrap())).await, REFUSED);
    hub.exec("UPDATE org_domain SET domain = 'acme.example' WHERE domain = 'acme2.example'");

    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, "/");
    assert_eq!(browser.person().await.get("/api/bootstrap").await["user"]["id"], json!(ada_id));
}

// ---- The trip ----

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_is_finished_once_in_the_browser_that_started_it_while_it_lasts() {
    let mut hub = Hub::start().await;
    hub.member("Ada Acme", "ada@acme.example", true).await;
    let state = "/sso?error=state";

    // Another browser, with a secret of its own or with none, is not let in and does not use it up.
    let (mut browser, mut other) = (hub.browser(), hub.browser());
    let back = hub.trip(&mut browser).await;
    assert_eq!(hub.browser().landing(&back).await, state);
    hub.trip(&mut other).await;
    assert_eq!(other.landing(&back).await, state);
    assert!(!other.is_signed_in());
    assert_eq!(hub.provider.asked("/token"), 0, "its code is not traded");
    assert_eq!(browser.landing(&back).await, "/");

    // Replayed, in the very browser, also by somebody who kept its secret.
    let mut again = hub.browser();
    let back = hub.trip(&mut again).await;
    let mut kept = again.clone();
    assert_eq!(again.landing(&back).await, "/");
    assert_eq!(kept.landing(&back).await, state);
    assert!(!kept.is_signed_in());

    // It took too long, the provider was changed, or people no longer sign in there.
    for (case, change) in [
        ("late", "UPDATE sso_sign_in SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-11 minutes')"),
        ("changed", "UPDATE org_sso SET updated_at = '2999-01-01'"),
        ("switched off", "UPDATE org_sso SET enabled = 0"),
    ] {
        let mut browser = hub.browser();
        let back = hub.trip(&mut browser).await;

        // The second and third happen while the provider is asked, which the change before the return stands for
        // only where it leaves the trip there.
        hub.exec(change);
        let landed = browser.landing(&back).await;
        assert!(if case == "changed" { landed == "/" } else { landed == state }, "{case}: {landed}");
        hub.exec("UPDATE org_sso SET enabled = 1");
    }

    // Cancelled at the provider, and answered with something that proves nothing.
    let mut browser = hub.browser();
    let back = hub.trip(&mut browser).await;
    let cancelled = format!("/api/sso/callback?error=access_denied&state={}", back.split_once("state=").unwrap().1);
    assert_eq!(browser.landing(&cancelled).await, "/sso?error=declined");
    hub.provider.state().claims = json!({ "aud": "somebody else" });
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/sso?error=provider");
}

/// A page that waits for a yes is the browser's that came back, for ten minutes.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_left_to_say_yes_to_is_that_browsers() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let gone = (StatusCode::CONFLICT, "This sign-in took too long or was already finished. Start again".to_string());
    assert_eq!(hub.browser().message(Method::GET, FINISH, None).await, gone);
    let mut browser = hub.browser();
    let mut other = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    hub.trip(&mut other).await;
    assert_eq!(other.message(Method::POST, FINISH, Some(json!({}))).await, gone, "one still at the provider");

    for change in ["UPDATE sso_sign_in SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-11 minutes')", "DELETE FROM sso_sign_in"] {
        hub.exec(change);
        assert_eq!(browser.message(Method::POST, FINISH, Some(json!({}))).await, gone);
    }
    assert_eq!(hub.count("SELECT count(*) FROM user WHERE email = 'ada@acme.example'"), 0);

    // The owner switches it off, or lets nobody new in, while they read it.
    for switched in [json!({ "enabled": false }), json!({ "enabled": true, "jit": false })] {
        hub.olga.patch(SSO, json!({ "enabled": true, "jit": true })).await;
        let mut browser = hub.browser();
        assert_eq!(hub.arrive(&mut browser).await, ASKED);
        hub.olga.patch(SSO, switched.clone()).await;
        let (status, _, _) = browser.send(Method::POST, FINISH, Some(json!({}))).await;
        assert!([StatusCode::CONFLICT, StatusCode::FORBIDDEN].contains(&status), "{switched}: {status}");
        assert!(!browser.is_signed_in());
    }
}

/// Between the provider's word and the person's yes the rules are asked again: whom they would turn away by now gets
/// nothing, and is not told which of them it was.
#[tokio::test(flavor = "multi_thread")]
async fn what_changed_while_they_read_the_page_counts() {
    for case in ["another organization proved the domain", "somebody typed the address into their own account", "the address is the administrator's"] {
        let mut hub = Hub::start().await;
        hub.olga.patch(SSO, json!({ "jit": true })).await;
        hub.signs_in("ada", "ada@acme.example");
        let mut browser = hub.browser();
        assert_eq!(hub.arrive(&mut browser).await, ASKED, "{case}");

        match case {
            "another organization proved the domain" => hub.exec("UPDATE org_domain SET org_id = 1 WHERE domain = 'acme.example'"),
            "somebody typed the address into their own account" => {
                hub.member("Bob Mistyped", "ada@acme.example", false).await;
            }
            _ => {
                let id = hub.elsewhere("Ida Instance", "ada@acme.example").await;
                hub.exec(&format!("UPDATE user SET role = 'admin' WHERE id = {id}"));
            }
        }

        let before = hub.text(EVERYTHING);
        for (method, body) in [(Method::GET, None), (Method::POST, Some(json!({})))] {
            let (status, words) = browser.message(method, FINISH, body).await;
            assert!(status == StatusCode::FORBIDDEN && words.starts_with("Your company's sign-in does not let this account in here"), "{case}: {status} {words}");
        }
        assert!(!browser.is_signed_in(), "{case}");
        assert_eq!(hub.text(EVERYTHING), before, "{case}");
    }
}

/// Somebody who came back in two browsers and says yes in both gets one account, and is that person in both.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_in_two_browsers_makes_one_account() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    hub.signs_in("ada", "ada@acme.example");
    let (mut first, mut second) = (hub.browser(), hub.browser());
    assert_eq!((hub.arrive(&mut first).await.as_str(), hub.arrive(&mut second).await.as_str()), (ASKED, ASKED));

    let one = first.ok(Method::POST, FINISH, Some(json!({}))).await;
    let two = second.ok(Method::POST, FINISH, Some(json!({}))).await;
    assert_eq!(one["user"]["id"], two["user"]["id"], "{one} {two}");
    assert_eq!(hub.count("SELECT count(*) FROM user WHERE email = 'ada@acme.example'"), 1);
    assert_eq!(hub.count("SELECT count(*) FROM user_identity"), 1);
}

/// Somebody may close the page that asks them. What the provider said of them goes with the next round of the clean-up,
/// also where nobody signs in any more.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_provider_said_of_somebody_who_never_says_yes_is_not_kept() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "jit": true })).await;
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, ASKED);
    let kept = "SELECT count(*) FROM sso_sign_in WHERE email = 'ada@acme.example' AND name IS NOT NULL";

    retention::clean(&hub.app, chrono::Utc::now()).unwrap();
    assert_eq!(hub.count(kept), 1, "they may still say yes");
    retention::clean(&hub.app, chrono::Utc::now() + chrono::Duration::minutes(11)).unwrap();
    assert_eq!(hub.count("SELECT (SELECT count(*) FROM sso_sign_in) + (SELECT count(*) FROM sso_state)"), 0);
}

// ---- What the start says ----

#[tokio::test(flavor = "multi_thread")]
async fn the_start_says_nothing_of_the_address() {
    let mut hub = Hub::start().await;
    hub.member("Mia Member", "mia@acme.example", true).await;
    hub.admin.post("/api/admin/accounts/suspend", json!({ "email": "mia@acme.example", "reason": "Spam" })).await;
    let start = |email: &str| Some(json!({ "email": email }));
    let mut answers = Vec::new();

    for email in ["mia@acme.example", "nobody@acme.example", "Nobody@ACME.example"] {
        let answer = hub.browser().ok(Method::POST, "/api/sso/start", start(email)).await;
        let url = answer["url"].as_str().unwrap();
        assert!(url.starts_with(&hub.provider.url) && !url.to_lowercase().contains("mia") && !url.to_lowercase().contains("nobody"), "{url}");
        answers.push(answer.as_object().unwrap().keys().cloned().collect::<Vec<_>>());
    }
    assert!(answers.iter().all(|keys| *keys == answers[0]));
    assert_eq!(hub.count("SELECT count(*) FROM sso_sign_in WHERE email IS NOT NULL OR subject IS NOT NULL"), 0);

    // A domain nobody proved, one only entered, one of an organization that lets nobody in: the same words.
    let asked = hub.provider.state().asked.len();
    hub.exec("INSERT INTO org_domain (org_id, domain, proof_token) VALUES (2, 'entered.example', 'p')");
    let mut none = vec![hub.browser().message(Method::POST, "/api/sso/start", start("a@never.example")).await];
    none.push(hub.browser().message(Method::POST, "/api/sso/start", start("a@entered.example")).await);
    hub.olga.patch(SSO, json!({ "enabled": false })).await;
    none.push(hub.browser().message(Method::POST, "/api/sso/start", start("mia@acme.example")).await);
    assert!(none.iter().all(|answer| *answer == none[0] && answer.0 == StatusCode::CONFLICT), "{none:?}");
    assert_eq!(hub.browser().message(Method::POST, "/api/sso/start", start("no address")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(hub.provider.state().asked.len(), asked, "nobody is asked for those");

    // What is wrong with the provider is its owner's to read.
    hub.olga.patch(SSO, json!({ "enabled": true })).await;
    hub.provider.state().metadata = json!({ "issuer": "https://another.example" });
    let (status, words) = hub.browser().message(Method::POST, "/api/sso/start", start("mia@acme.example")).await;
    assert!(status == StatusCode::CONFLICT && words.starts_with("Your company's sign-in does not work right now"), "{status} {words}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_address_starts_only_so_many() {
    let hub = Hub::start().await;
    let from = |ip: &str| Client { headers: vec![("x-real-ip".to_string(), ip.to_string())], ..Client::new(hub.router.clone()) };
    let start = || Some(json!({ "email": "a@never.example" }));
    let (mut office, mut home) = (from("203.0.113.9"), from("198.51.100.9"));

    for _ in 0..300 {
        assert_eq!(office.refused(Method::POST, "/api/sso/start", start()).await, StatusCode::CONFLICT);
    }

    assert_eq!(office.refused(Method::POST, "/api/sso/start", start()).await, StatusCode::TOO_MANY_REQUESTS);
    // Another address is not held up by it, nor whoever is on their way back.
    assert_eq!(home.refused(Method::POST, "/api/sso/start", start()).await, StatusCode::CONFLICT);
    assert_eq!(office.refused(Method::GET, "/api/sso/callback", None).await, StatusCode::SEE_OTHER);
}

// ---- Off ----

#[tokio::test(flavor = "multi_thread")]
async fn while_the_instance_has_it_off_nobody_signs_in_this_way() {
    let mut hub = Hub::start().await;
    let (mia, mia_id) = hub.member("Mia Member", "mia@acme.example", true).await;
    hub.signs_in("mia", "mia@acme.example");
    let mut browser = hub.browser();
    assert_eq!(hub.browser().ok(Method::GET, "/api/bootstrap", None).await["sso"], json!(true), "the sign-in page offers it");
    assert_eq!(hub.arrive(&mut browser).await, "/");
    let mut waiting = hub.browser();
    let back = hub.trip(&mut waiting).await;
    let asked = hub.provider.state().asked.len();

    let app = App::new(Config { sso: false, ..hub.app.config.clone() }, modules()).unwrap();
    let router = build_router(app);
    waiting.router = router.clone();
    for (method, path) in [
        (Method::POST, "/api/sso/start"),
        (Method::GET, back.as_str()),
        (Method::GET, FINISH),
        (Method::POST, FINISH),
        (Method::PATCH, SSO),
        (Method::GET, OWN),
        (Method::POST, OWN),
        (Method::DELETE, OWN),
    ] {
        let body = json!({ "email": "mia@acme.example", "currentPassword": PASSWORD, "enabled": true });
        let mut own = Client { router: router.clone(), ..mia.clone() };
        assert_eq!(waiting.send(method.clone(), path, Some(body.clone())).await.0, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(own.refused(method.clone(), path, Some(body)).await, StatusCode::NOT_FOUND, "{method} {path}, signed in");
    }
    assert!(waiting.ok(Method::GET, "/api/bootstrap", None).await.get("sso").is_none(), "the sign-in page shows nothing");
    assert_eq!(hub.provider.state().asked.len(), asked, "nobody was contacted");

    // Who it let in is out; the password lets the same person in as ever.
    browser.router = router.clone();
    assert!(browser.ok(Method::GET, "/api/bootstrap", None).await["user"].is_null());
    assert_eq!(browser.send(Method::GET, "/api/me/orgs", None).await.0, StatusCode::UNAUTHORIZED);
    let mut own = Client::new(router);
    own.post("/api/login", json!({ "email": "mia@acme.example", "password": PASSWORD })).await;
    assert_eq!(own.get("/api/bootstrap").await["user"]["id"], json!(mia_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_page_offers_it_once_an_organization_lets_people_in() {
    let mut hub = Hub::start().await;
    hub.olga.patch(SSO, json!({ "enabled": false })).await;
    assert!(hub.browser().ok(Method::GET, "/api/bootstrap", None).await.get("sso").is_none());
    hub.olga.patch(SSO, json!({ "enabled": true })).await;
    assert_eq!(hub.browser().ok(Method::GET, "/api/bootstrap", None).await["sso"], json!(true));
}

// ---- From the profile ----

/// `person` goes to connect the company account and is about to come back.
async fn connecting(hub: &Hub, person: &mut Client) -> String {
    let answer = person.post(OWN, json!({ "currentPassword": PASSWORD })).await;

    hub.provider.consent(answer["url"].as_str().unwrap())
}

async fn connected(person: &mut Client, back: &str) -> String {
    let (status, location) = person.visit(back).await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    location.unwrap().strip_prefix("/settings/profile?sso=").expect("the profile").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_connects_the_company_account_with_their_password_and_disconnects_it() {
    let mut hub = Hub::start().await;
    // An address no provider may vouch for, which nobody has shown to read either.
    let (mut mia, mia_id) = hub.member("Mia Member", "mia@home.example", false).await;
    hub.signs_in("mia", "mia@elsewhere.example");
    assert_eq!(mia.get(OWN).await, json!({ "issuer": hub.provider.url, "connectedAt": null }));

    let (status, answer) = mia.send(Method::POST, OWN, Some(json!({ "currentPassword": "a guess at it" }))).await;
    assert_eq!((status, message(&answer).as_str()), (StatusCode::FORBIDDEN, "The current password is not right"));
    assert_eq!(hub.provider.state().asked.len(), 0);

    let back = connecting(&hub, &mut mia).await;
    assert_eq!(connected(&mut mia, &back).await, "connected");
    assert_eq!(hub.arrive(&mut hub.browser()).await, "/", "it lets her in");
    assert!(mia.get(OWN).await["connectedAt"].is_string());
    assert_eq!(hub.logged(), ["member.sso_connected Mia Member"]);
    let (status, answer) = mia.send(Method::POST, OWN, Some(json!({ "currentPassword": PASSWORD }))).await;
    assert_eq!((status, message(&answer).as_str()), (StatusCode::CONFLICT, "Your company account is connected already"));

    // Disconnected, it lets her in no longer: what it let in is over, what her password did is not.
    let mut browser = hub.browser();
    assert_eq!(hub.arrive(&mut browser).await, "/");
    let mut inside = browser.person().await;
    assert_eq!(inside.get("/api/bootstrap").await["user"]["id"], json!(mia_id));
    for (method, body) in [(Method::POST, json!({ "currentPassword": PASSWORD })), (Method::DELETE, json!({}))] {
        assert_eq!(inside.refused(method.clone(), OWN, Some(body)).await, StatusCode::FORBIDDEN, "{method} from such a session");
    }
    mia.delete(OWN).await;
    assert_eq!(inside.refused(Method::GET, "/api/me/orgs", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(mia.get(OWN).await["connectedAt"], Value::Null);
    mia.delete(OWN).await;
    assert_eq!(hub.logged(), ["member.sso_connected Mia Member", "member.sso_disconnected Mia Member"], "once");
    hub.turned_away("disconnected, and the address is none of the company's").await;
    let mut own = Client::new(hub.router.clone());
    own.post("/api/login", json!({ "email": "mia@home.example", "password": PASSWORD })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_account_is_connected_to_one_person_from_the_session_that_asked() {
    let mut hub = Hub::start().await;
    let (mut mia, mia_id) = hub.member("Mia Member", "mia@home.example", false).await;
    let (mut tom, tom_id) = hub.member("Tom Taker", "tom@home.example", false).await;
    hub.signs_in("shared", "shared@acme.example");
    let back = connecting(&hub, &mut mia).await;

    // Another session of hers, somebody else, and nobody.
    let mut again = Client::new(hub.router.clone());
    again.post("/api/login", json!({ "email": "mia@home.example", "password": PASSWORD })).await;
    assert_eq!(connected(&mut again, &back).await, "state");
    assert_eq!(connected(&mut tom, &back).await, "state");
    assert_eq!(connected(&mut Client::new(hub.router.clone()), &back).await, "signed-out");
    assert_eq!(connected(&mut mia, &back).await, "connected");

    // Somebody else's already.
    let back = connecting(&hub, &mut tom).await;
    assert_eq!(connected(&mut tom, &back).await, "taken");
    assert_eq!(hub.text("SELECT group_concat(user_id) FROM user_identity"), mia_id.to_string());

    // The session acts in another organization by now, and then in one whose people sign in nowhere else.
    hub.signs_in("tom", "tom@acme.example");
    join_org(&hub.app, 1, tom_id);
    let back = connecting(&hub, &mut tom).await;
    act_in(&hub.app, tom_id, 1);
    assert_eq!(connected(&mut tom, &back).await, "organization");
    assert_eq!(tom.get(OWN).await, json!({ "issuer": null, "connectedAt": null }));
    let (status, answer) = tom.send(Method::POST, OWN, Some(json!({ "currentPassword": PASSWORD }))).await;
    assert_eq!((status, message(&answer).as_str()), (StatusCode::CONFLICT, "The people of this organization do not sign in with a company account"));
    act_in(&hub.app, tom_id, 2);

    // Cancelled, a provider that proves nothing, and an organization that can only be read.
    let back = connecting(&hub, &mut tom).await;
    let cancelled = format!("/api/sso/callback?error=access_denied&state={}", back.split_once("state=").unwrap().1);
    assert_eq!(connected(&mut tom, &cancelled).await, "declined");
    hub.provider.state().claims = json!({ "aud": "somebody else" });
    let back = connecting(&hub, &mut tom).await;
    assert_eq!(connected(&mut tom, &back).await, "provider");
    hub.signs_in("tom", "tom@acme.example");
    let back = connecting(&hub, &mut tom).await;
    hub.exec("UPDATE organization SET delete_after = '2999-01-01T00:00:00.000Z', deletion_requested_at = '2026-01-01T00:00:00.000Z' WHERE id = 2");
    assert_eq!(connected(&mut tom, &back).await, "failed");
    assert_eq!(hub.count("SELECT count(*) FROM user_identity"), 1);
    // Disconnecting still works there.
    mia.delete(OWN).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn neither_a_token_nor_whoever_runs_the_instance_connects_one() {
    let mut hub = Hub::start().await;
    let (mut mia, mia_id) = hub.member("Mia Member", "mia@home.example", false).await;
    let token = mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(hub.router.clone()) };

    for (method, body) in [(Method::POST, json!({ "currentPassword": PASSWORD })), (Method::DELETE, json!({}))] {
        let (status, answer) = script.send(method, OWN, Some(body)).await;
        assert_eq!((status, message(&answer).as_str()), (StatusCode::FORBIDDEN, "How you sign in is changed in the browser, signed in, not with an API token"));
    }

    let back = connecting(&hub, &mut mia).await;
    hub.exec(&format!("UPDATE user SET role = 'admin' WHERE id = {mia_id}"));
    assert_eq!(connected(&mut mia, &back).await, "failed", "she was given the instance to run meanwhile");
    assert_eq!(mia.get(OWN).await["issuer"], Value::Null, "nothing is offered to her");
    let (status, answer) = mia.send(Method::POST, OWN, Some(json!({ "currentPassword": PASSWORD }))).await;
    assert_eq!((status, message(&answer).as_str()), (StatusCode::FORBIDDEN, "The administrator of this instance signs in with a password alone"));
    assert_eq!(hub.count("SELECT count(*) FROM user_identity"), 0);

    // One an administrator already had lets nobody in, and she disconnects it.
    hub.exec(&format!("INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (2, {mia_id}, '{}', '{SUBJECT}', '2026-01-01')", hub.provider.url));
    hub.turned_away("she runs the instance").await;
    assert!(mia.get(OWN).await["connectedAt"].is_string());
    mia.delete(OWN).await;
}

/// What a person did not finish in one place is not finished in another: the owner's test, a sign-in, connecting.
#[tokio::test(flavor = "multi_thread")]
async fn a_trip_of_one_kind_is_not_finished_as_another() {
    let mut hub = Hub::start().await;
    let test = hub.olga.post("/api/org/sso/test", json!({})).await;
    let back = hub.provider.consent(test["url"].as_str().unwrap());
    let mut browser = hub.browser();
    hub.trip(&mut browser).await;
    assert_eq!(browser.landing(&back).await, "/settings/sso?error=signed-out", "a test does not sign anybody in");

    // The owner tests it while a sign-in of the same browser is under way.
    let session = hub.olga.cookie.clone().unwrap();
    browser.cookies.insert("th_session".to_string(), session.strip_prefix("th_session=").unwrap().to_string());
    assert_eq!(browser.landing(&back).await, "/settings/sso?sso=tested");
    assert_eq!(hub.count("SELECT count(*) FROM user_identity"), 0);

    // An owner whom the provider let in tests nothing, as before.
    let mut inside = let_in(&hub.app, &hub.router, 2, hub.olga_id).await;
    assert_eq!(inside.refused(Method::PATCH, SSO, Some(json!({ "enabled": false }))).await, StatusCode::FORBIDDEN);
}
