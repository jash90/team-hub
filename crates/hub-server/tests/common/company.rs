//! An organization whose people sign in through its identity provider (TEAM-220), and the browsers they do it in.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use hub_app::config::LegalTexts;
use hub_app::outbound::Outbound;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

use super::oidc::{FakeProvider, CLIENT_ID, CLIENT_SECRET};
use super::resend::Resend;
use super::{other_org, Client};

static NEXT: AtomicU32 = AtomicU32::new(0);
pub const SSO: &str = "/api/org/sso";
pub const REFUSED: &str = "/sso?error=refused";
/// Whatever a refused sign-in must leave as it was.
pub const EVERYTHING: &str = "SELECT (SELECT count(*) FROM user) || ' ' || (SELECT count(*) FROM session) || ' ' || (SELECT group_concat(user_id || subject) FROM user_identity)
    || ' ' || (SELECT group_concat(org_id || role || user_id || active) FROM org_member) || ' ' || (SELECT count(*) FROM invitation) || ' ' || (SELECT count(*) FROM org_audit)";

/// A browser: it keeps every cookie it is given, each under its name.
#[derive(Clone)]
pub struct Browser {
    pub router: Router,
    pub cookies: BTreeMap<String, String>,
    /// The cookies of the last answer, as they were set.
    pub set: Vec<String>,
}

impl Browser {
    pub async fn send(&mut self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Option<String>, Value) {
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
    pub async fn landing(&mut self, path: &str) -> String {
        let (status, location, _) = self.send(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{path}");

        location.expect("a redirect")
    }

    pub async fn ok(&mut self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, _, answer) = self.send(method.clone(), path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");

        answer
    }

    pub async fn message(&mut self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let (status, _, answer) = self.send(method, path, body).await;

        (status, message(&answer))
    }

    /// What it is signed in as, for ordinary requests.
    pub async fn person(&self) -> Client {
        let session = self.cookies.get("th_session").expect("a session");
        let mut client = Client { cookie: Some(format!("th_session={session}")), ..Client::new(self.router.clone()) };
        client.get("/api/bootstrap").await;

        client
    }

    pub fn is_signed_in(&self) -> bool {
        self.cookies.contains_key("th_session")
    }
}

pub fn message(answer: &Value) -> String {
    answer["error"]["message"].as_str().unwrap_or_default().to_string()
}

/// Organization 1 with the instance's administrator, who is in it alone, and organization 2 ("Other company") of
/// Olga, whose people sign in at `provider` and which has proven acme.example, and acme.dev for invitations: no mail
/// goes to an address of the first.
pub struct Hub {
    pub app: App,
    pub router: Router,
    pub admin: Client,
    pub olga: Client,
    pub olga_id: i64,
    pub provider: FakeProvider,
    pub resend: Arc<Resend>,
}

impl Hub {
    pub async fn start() -> Self {
        Self::with(LegalTexts::default()).await
    }

    pub async fn with(legal: LegalTexts) -> Self {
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

    pub fn browser(&self) -> Browser {
        Browser { router: self.router.clone(), cookies: BTreeMap::new(), set: Vec::new() }
    }

    /// A person of organization 2 with a password.
    pub async fn member(&mut self, name: &str, email: &str, proven: bool) -> (Client, i64) {
        let (client, id) = self.olga.member(name, email).await;
        self.exec(&format!("UPDATE user SET email_proven = {} WHERE id = {id}", i64::from(proven)));

        (client, id)
    }

    /// A person of organization 1 alone, who has shown that they read their address.
    pub async fn elsewhere(&mut self, name: &str, email: &str) -> i64 {
        let (_, id) = self.admin.member(name, email).await;
        self.exec(&format!("UPDATE user SET email_proven = 1 WHERE id = {id}"));

        id
    }

    /// Who the provider says signs in there from now on.
    pub fn signs_in(&self, subject: &str, email: &str) {
        self.provider.state().claims = json!({ "sub": subject, "email": email });
    }

    /// `browser` goes to the provider and is about to come back.
    pub async fn trip(&self, browser: &mut Browser) -> String {
        let answer = browser.ok(Method::POST, "/api/sso/start", Some(json!({ "email": "anybody@acme.example" }))).await;

        self.provider.consent(answer["url"].as_str().unwrap())
    }

    /// Where `browser` lands after a whole trip.
    pub async fn arrive(&self, browser: &mut Browser) -> String {
        let back = self.trip(browser).await;

        browser.landing(&back).await
    }

    pub fn text(&self, sql: &str) -> String {
        self.app
            .read(|connection| Ok(connection.query_row(sql, [], |row| row.get::<_, Option<String>>(0))?))
            .unwrap_or_else(|error| panic!("{sql}: {}", error.message))
            .unwrap_or_default()
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
    }

    pub fn exec(&self, sql: &str) {
        self.app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
    }

    /// The audit log of organization 2 about who came in how: kind and whom, oldest first.
    pub fn logged(&self) -> Vec<String> {
        let sql = "SELECT group_concat(line, ';') FROM (SELECT kind || ' ' || target_label AS line FROM org_audit
                   WHERE org_id = 2 AND (kind LIKE 'member.%sso%' OR kind = 'invitation.accepted') ORDER BY id)";

        self.text(sql).split(';').filter(|line| !line.is_empty()).map(String::from).collect()
    }

    /// Everything about `browser`'s sign-in is refused with the same words as any other, and nothing changed.
    pub async fn turned_away(&self, case: &str) {
        let before = self.text(EVERYTHING);
        let mut browser = self.browser();
        assert_eq!(self.arrive(&mut browser).await, REFUSED, "{case}");
        assert!(browser.cookies.is_empty(), "{case}: {:?}", browser.cookies);
        assert_eq!(self.text(EVERYTHING), before, "{case}");
        assert_eq!(self.count("SELECT count(*) FROM sso_sign_in"), 0, "{case}");
    }
}
