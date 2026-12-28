#![allow(dead_code)]

pub mod atlassian;
pub mod company;
pub mod github;
#[cfg(feature = "gitlab")]
pub mod gitlab;
pub mod identity;
pub mod oidc;
pub mod resend;
pub mod routes;
pub mod smtp;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use hub_app::{App, Config, Module};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

pub fn test_app(modules: Vec<Arc<dyn Module>>) -> App {
    test_app_with(modules, |config| config)
}

pub fn test_app_with(modules: Vec<Arc<dyn Module>>, change: impl FnOnce(Config) -> Config) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    App::new(change(Config::for_tests(directory)), modules).expect("the test application starts")
}

/// A browser, more or less: keeps the session cookie and sends the CSRF token.
#[derive(Clone)]
pub struct Client {
    pub router: Router,
    pub cookie: Option<String>,
    pub csrf: Option<String>,
    pub bearer: Option<String>,
    /// Sent with every request, as a proxy in front would add them (`X-Real-IP`, say).
    pub headers: Vec<(String, String)>,
}

impl Client {
    pub fn new(router: Router) -> Self {
        Self { router, cookie: None, csrf: None, bearer: None, headers: Vec::new() }
    }

    pub async fn send(&mut self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);

        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }

        if let Some(csrf) = &self.csrf {
            request = request.header("x-csrf-token", csrf);
        }

        if let Some(bearer) = &self.bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }

        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }

        let request = match body {
            Some(body) => request.header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .expect("a valid request");
        let response = self.router.clone().oneshot(request).await.expect("the router answers");
        let status = response.status();

        if let Some(cookie) = response.headers().get(header::SET_COOKIE).and_then(|value| value.to_str().ok()) {
            self.cookie = cookie.split(';').next().map(String::from);
        }

        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));

        if let Some(csrf) = value.get("csrf").and_then(Value::as_str) {
            self.csrf = Some(csrf.to_string());
        }

        (status, value)
    }

    /// A request with a raw body and extra headers, as another system would send it.
    pub async fn send_raw(&mut self, path: &str, headers: &[(&str, String)], body: Vec<u8>) -> (StatusCode, Value) {
        let mut request = Request::builder().method(Method::POST).uri(path);

        if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }

        if let Some(bearer) = &self.bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }

        for (name, value) in headers {
            request = request.header(*name, value);
        }

        let response = self.router.clone().oneshot(request.body(Body::from(body)).expect("a valid request")).await.expect("the router answers");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();

        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A page the browser is sent to: the status and where it is sent on, if anywhere.
    pub async fn visit(&mut self, path: &str) -> (StatusCode, Option<String>) {
        let mut request = Request::builder().method(Method::GET).uri(path);

        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }

        if let Some(bearer) = &self.bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }

        let response = self.router.clone().oneshot(request.body(Body::empty()).expect("a valid request")).await.expect("the router answers");
        let location = response.headers().get(header::LOCATION).and_then(|value| value.to_str().ok()).map(String::from);

        (response.status(), location)
    }

    pub async fn get(&mut self, path: &str) -> Value {
        let (status, value) = self.send(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}: {value}");

        value
    }

    pub async fn post(&mut self, path: &str, body: Value) -> Value {
        let (status, value) = self.send(Method::POST, path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "POST {path}: {value}");

        value
    }

    pub async fn patch(&mut self, path: &str, body: Value) -> Value {
        let (status, value) = self.send(Method::PATCH, path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "PATCH {path}: {value}");

        value
    }

    pub async fn put(&mut self, path: &str, body: Value) -> Value {
        let (status, value) = self.send(Method::PUT, path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "PUT {path}: {value}");

        value
    }

    pub async fn delete(&mut self, path: &str) -> Value {
        let (status, value) = self.send(Method::DELETE, path, None).await;
        assert_eq!(status, StatusCode::OK, "DELETE {path}: {value}");

        value
    }

    /// The status of a request expected to be refused.
    pub async fn refused(&mut self, method: Method, path: &str, body: Option<Value>) -> StatusCode {
        self.send(method, path, body).await.0
    }

    pub async fn setup(&mut self, demo: bool) {
        self.post("/api/setup", json!({ "name": "Bartek Admin", "email": "admin@example.com", "password": "correct horse", "demo": demo })).await;
    }

    /// Creates a member as the signed-in administrator and returns a client signed in as them.
    pub async fn member(&mut self, name: &str, email: &str) -> (Client, i64) {
        let user = self.post("/api/users", json!({ "name": name, "email": email, "password": "long enough" })).await;
        let mut client = Client::new(self.router.clone());
        client.post("/api/login", json!({ "email": email, "password": "long enough" })).await;

        (client, user["id"].as_i64().expect("a user id"))
    }

    pub async fn search_keys(&mut self, query: &str) -> Vec<String> {
        let encoded: String =
            query.bytes().map(|byte| if byte.is_ascii_alphanumeric() { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect();
        let result = self.get(&format!("/api/search?q={encoded}&limit=200")).await;
        assert!(result["error"].is_null(), "query \"{query}\" failed: {}", result["error"]);

        result["issues"].as_array().expect("issues").iter().map(|issue| issue["key"].as_str().unwrap_or("").to_string()).collect()
    }
}

pub fn keys(value: &Value) -> Vec<String> {
    value.as_array().expect("an array").iter().map(|item| item["key"].as_str().unwrap_or("").to_string()).collect()
}

/// Organization 2, another company, with `name` as its owner, who belongs to it alone and is not
/// the instance's administrator. `admin` is organization 1's owner and the instance's
/// administrator, signed in. Answers a client signed in to organization 2 and the new person's id.
pub async fn other_org(app: &App, admin: &mut Client, name: &str, email: &str) -> (Client, i64) {
    let user = admin.post("/api/users", json!({ "name": name, "email": email, "password": "long enough" })).await;
    let user_id = user["id"].as_i64().expect("a user id");
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO organization (id, name, join_code, created_at) VALUES (2, 'Other company', 'other', '2026-01-01')",
                [],
            )?;
            tx.execute("UPDATE org_member SET org_id = 2, role = 'owner' WHERE user_id = ?1", [user_id])?;
            Ok(())
        })
        .expect("organization 2");
    let mut client = Client::new(admin.router.clone());
    client.post("/api/login", json!({ "email": email, "password": "long enough" })).await;

    (client, user_id)
}

/// Makes `user_id` a member of organization `org_id` as well.
pub fn join_org(app: &App, org_id: i64, user_id: i64) {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (?1, ?2, 'member', 1, '2026-01-01')",
                (org_id, user_id),
            )?;
            Ok(())
        })
        .expect("another membership");
}

/// Moves the newest session of `user_id` to organization `org_id`, of which they are a member:
/// a client signed in afterwards then acts there, as one that switched would.
pub fn act_in(app: &App, user_id: i64, org_id: i64) {
    app.db
        .write(|tx| {
            tx.execute(
                "UPDATE session SET org_id = ?2 WHERE id = (SELECT id FROM session WHERE user_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1)",
                (user_id, org_id),
            )?;
            Ok(())
        })
        .expect("a session in that organization");
}
