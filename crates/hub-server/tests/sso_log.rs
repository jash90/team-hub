//! What a trip to an organization's identity provider (TEAM-220) leaves in the server's log, the organization's
//! audit log and the answers: never the client's secret, a code or a token. In a file of its own, as the log is
//! the whole process's.

mod common;

use std::io;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::oidc::{FakeProvider, Signed, CLIENT_ID, CLIENT_SECRET, EMAIL, SUBJECT};
use common::Client;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::json;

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
async fn no_secret_code_or_token_is_logged_or_answered() {
    let written = Written::default();
    let writer = written.clone();
    let subscriber = tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).with_ansi(false).with_writer(move || writer.clone()).finish();
    tracing::subscriber::set_global_default(subscriber).expect("no other test sets a subscriber");

    let provider = FakeProvider::start().await;
    let directory = std::env::temp_dir().join(format!("team-hub-sso-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { sso: true, dns_url: provider.dns_url(), base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let mut said = admin.put("/api/org/sso", json!({ "issuer": provider.url, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET })).await.to_string();

    // One that goes well, one the token fails, one the provider refuses with words of its own, one it does not answer.
    for (round, landing) in ["tested", "problem", "problem", "problem"].into_iter().enumerate() {
        let url = admin.post("/api/org/sso/test", json!({})).await["url"].as_str().unwrap().to_string();
        assert!(!url.contains("client_secret") && !url.contains("verifier"), "{url}");
        let back = provider.consent(&url);

        match round {
            1 => provider.state().signed = Signed::Forged,
            2 => {
                let refused = format!(r#"{{"error":"invalid_grant","error_description":"sso-description-4711 {CLIENT_SECRET}"}}"#);
                provider.state().instead.insert("/token", (StatusCode::BAD_REQUEST, refused, "/"));
            }
            3 => provider.state().metadata = json!({ "token_endpoint": "http://127.0.0.1:9/token" }),
            _ => {}
        }

        let location = admin.visit(&back).await.1.unwrap();
        assert_eq!(location, format!("/settings/sso?sso={landing}"), "{round}");
        said += &location;
        said += &admin.get("/api/org/sso").await.to_string();
    }

    admin.post("/api/org/sso/domains", json!({ "domain": "acme.example" })).await;
    admin.refused(Method::POST, "/api/org/sso/domains/verify", Some(json!({ "domain": "acme.example" }))).await;
    said += &admin.get("/api/org/audit").await.to_string();
    assert!(said.contains("org.sso_tested") && said.contains("secret.set"), "{said}");

    let log = String::from_utf8(written.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("a test of an organization's identity provider failed") && log.contains("an identity provider does not answer"), "{log}");
    let secrets = provider.state().secrets.clone();
    assert!(secrets.len() > 9, "codes, nonces, states, verifiers and tokens");

    for secret in secrets.iter().map(String::as_str).chain([CLIENT_SECRET, "sso-description-4711", SUBJECT, EMAIL]) {
        assert!(!log.contains(secret), "{secret} is in the log: {log}");
        assert!(!said.contains(secret), "{secret} is in an answer: {said}");
    }
}
