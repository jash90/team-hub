//! The addresses an organization or the instance's administrator sets for Jira, Confluence, the AI
//! provider, GitHub, GitLab and the SMTP server cannot lead to the server's own network (TEAM-90): such an address is
//! refused when it is saved, and a request is refused when its name leads there by the time it is
//! sent. Only the operator allows hosts or ranges, with `TEAM_HUB_ALLOWED_PRIVATE_HOSTS`.

mod common;

use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::github::{FakeGithub, Hub};
use common::Client;
use hub_app::outbound::{Outbound, INTERNAL_ADDRESS};
use hub_app::{App, Config};
use hub_mod_github::app::{exchange_code, revoke_grant};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Names lead where these tests say, so nothing depends on the network.
fn lookup(name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let address = match name {
        "localhost" => "127.0.0.1",
        "jira.example.com" | "wiki.example.com" | "ai.example.com" | "ghes.example.com" | "gitlab.example.com" => "93.184.215.14",
        "jira.corp.local" => "10.20.1.5",
        "metadata.example.com" => "169.254.169.254",
        _ => return Err(io::Error::new(io::ErrorKind::NotFound, "no such name")),
    };

    Ok(vec![SocketAddr::new(address.parse().unwrap(), port)])
}

fn app_with(outbound: Outbound) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-private-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { base_url: "https://hub.example/".to_string(), outbound, ..Config::for_tests(directory) };

    App::new(config, modules()).unwrap()
}

async fn signed_in(outbound: Outbound) -> Client {
    let mut admin = Client::new(build_router(app_with(outbound)));
    admin.setup(false).await;

    admin
}

/// The production rules: nothing internal, whatever the organization enters.
fn strict() -> Outbound {
    Outbound::strict().with_lookup(lookup)
}

/// Addresses on the server's own network, each in a form every module's own check of the form
/// takes (`http://` only for this machine).
const INTERNAL: &[&str] = &[
    "http://localhost:8080",
    "http://127.0.0.1:4010",
    "https://[::1]",
    "https://10.1.2.3",
    "https://192.168.0.7",
    "https://169.254.169.254",
    "https://[::ffff:169.254.169.254]",
    "https://jira.corp.local",
    "https://metadata.example.com",
];

fn assert_internal(path: &str, url: &str, status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {url}: {body}");
    assert_eq!(body["error"]["message"], INTERNAL_ADDRESS, "{path} {url}");
}

/// Saves `url` through `path` with the body `body(url)`; answers the status and the body.
async fn save(admin: &mut Client, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    admin.send(method, path, Some(body)).await
}

fn jira(url: &str) -> Value {
    json!({ "baseUrl": url, "email": "admin@example.com", "token": "secret-token" })
}

#[tokio::test(flavor = "multi_thread")]
async fn jira_and_confluence_addresses_on_the_servers_network_are_refused_when_saved() {
    let mut admin = signed_in(strict()).await;

    for path in ["/api/m/jira/settings", "/api/m/confluence/settings"] {
        for url in INTERNAL {
            let (status, body) = save(&mut admin, Method::PUT, path, jira(url)).await;
            assert_internal(path, url, status, &body);
        }

        let (status, body) = save(&mut admin, Method::PUT, path, jira("https://jira.example.com")).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body["baseUrl"], "https://jira.example.com", "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ai_provider_addresses_on_the_servers_network_are_refused_when_saved() {
    let mut admin = signed_in(strict()).await;
    let path = "/api/m/agents/settings";

    for url in INTERNAL {
        let (status, body) = save(&mut admin, Method::PUT, path, json!({ "apiUrl": url })).await;
        assert_internal(path, url, status, &body);

        for provider in ["anthropic", "openai", "openrouter", "zai"] {
            let (status, body) = save(&mut admin, Method::PUT, path, json!({ "providers": [{ "id": provider, "apiUrl": url }] })).await;
            assert_internal(&format!("{path} ({provider})"), url, status, &body);
        }
    }

    let (status, body) = save(&mut admin, Method::PUT, path, json!({ "providers": [{ "id": "zai", "apiUrl": "https://ai.example.com/api/paas/v4" }] })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let zai = body["providers"].as_array().unwrap().iter().find(|provider| provider["id"] == "zai").unwrap().clone();
    assert_eq!(zai["apiUrl"], "https://ai.example.com/api/paas/v4");
}

#[tokio::test(flavor = "multi_thread")]
async fn github_addresses_on_the_servers_network_are_refused_when_saved() {
    let mut admin = signed_in(strict()).await;

    for url in INTERNAL {
        let (status, body) = save(&mut admin, Method::PUT, "/api/m/github/settings", json!({ "apiUrl": url })).await;
        assert_internal("/api/m/github/settings", url, status, &body);

        let (status, body) = save(&mut admin, Method::POST, "/api/m/github/app/manifest", json!({ "webUrl": url })).await;
        assert_internal("/api/m/github/app/manifest", url, status, &body);
    }

    assert_eq!(admin.get("/api/m/github/settings").await["apiUrl"], "https://api.github.com", "nothing refused was stored");

    admin.put("/api/m/github/settings", json!({ "apiUrl": "https://ghes.example.com/api/v3" })).await;
    assert_eq!(admin.get("/api/m/github/settings").await["apiUrl"], "https://ghes.example.com/api/v3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gitlab_on_the_servers_network_is_refused_when_saved() {
    let mut admin = signed_in(strict()).await;
    let path = "/api/m/gitlab/connection";
    // The module is off until the instance's administrator switches it on.
    admin.put("/api/admin/modules/gitlab", json!({ "enabled": true })).await;

    for url in INTERNAL {
        let (status, body) = save(&mut admin, Method::PUT, path, json!({ "baseUrl": url, "token": "secret-token" })).await;
        assert_internal(path, url, status, &body);
    }

    let kept = admin.get(path).await;
    assert_eq!((&kept["baseUrl"], &kept["tokenHint"]), (&json!("https://gitlab.com"), &Value::Null), "nothing refused was stored");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_allows_named_hosts_and_ranges_and_nothing_else() {
    let mut admin = signed_in(Outbound::parse("jira.corp.local, 10.30.0.0/16").unwrap().with_lookup(lookup)).await;

    for url in ["https://jira.corp.local", "https://10.30.4.5"] {
        for path in ["/api/m/jira/settings", "/api/m/confluence/settings"] {
            let (status, body) = save(&mut admin, Method::PUT, path, jira(url)).await;
            assert_eq!(status, StatusCode::OK, "{path} {url}: {body}");
        }

        let (status, body) = save(&mut admin, Method::PUT, "/api/m/agents/settings", json!({ "apiUrl": url })).await;
        assert_eq!(status, StatusCode::OK, "{url}: {body}");
        let (status, body) = save(&mut admin, Method::PUT, "/api/m/github/settings", json!({ "apiUrl": url })).await;
        assert_eq!(status, StatusCode::OK, "{url}: {body}");
    }

    for url in ["https://10.31.0.1", "http://127.0.0.1:4010", "https://169.254.169.254"] {
        let (status, body) = save(&mut admin, Method::PUT, "/api/m/jira/settings", jira(url)).await;
        assert_internal("/api/m/jira/settings", url, status, &body);
    }
}

fn mail_through(host: &str, port: u16) -> Value {
    json!({ "transport": "smtp", "from": "hello@hub.dev", "smtp": { "host": host, "port": port, "security": "none" } })
}

/// The SMTP server is no web address and no agent of `Outbound` connects to it, but the same rules
/// hold: when it is saved, and for the addresses its name leads to when a mail goes out.
#[tokio::test(flavor = "multi_thread")]
async fn the_mail_server_is_not_on_the_servers_own_network_unless_the_operator_allows_it() {
    let mut admin = signed_in(strict()).await;
    let path = "/api/admin/mail";

    for host in ["localhost", "127.0.0.1", "::1", "[::1]", "10.1.2.3", "0x7f.1", "::ffff:10.1.2.3", "jira.corp.local", "metadata.example.com"] {
        let (status, body) = save(&mut admin, Method::PUT, path, mail_through(host, 25)).await;
        assert_internal(path, host, status, &body);
    }

    assert_eq!(admin.get(path).await["smtp"], Value::Null, "nothing refused was stored");
    let mut admin = signed_in(Outbound::parse("jira.corp.local").unwrap().with_lookup(lookup)).await;
    assert_eq!(admin.put(path, mail_through("jira.corp.local", 25)).await["ready"], true);

    // A name that leads to this machine only once it was saved gets no connection.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = lookups.clone();
    let mut admin = signed_in(Outbound::strict().with_lookup(move |_, port| {
        let address = if counted.fetch_add(1, Ordering::SeqCst) == 0 { "93.184.215.14" } else { "127.0.0.1" };

        Ok(vec![SocketAddr::new(address.parse().unwrap(), port)])
    }))
    .await;
    admin.put(path, mail_through("smtp.example.com", listener.local_addr().unwrap().port())).await;
    let (status, body) = save(&mut admin, Method::POST, "/api/admin/mail/test", json!({})).await;
    assert_eq!((status, &body["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!(INTERNAL_ADDRESS)));
    let trouble = admin.get(path).await["trouble"].clone();
    assert_eq!((&trouble["cause"], &trouble["said"]), (&json!("connection"), &json!(INTERNAL_ADDRESS)));
    assert_eq!(lookups.load(Ordering::SeqCst), 2, "looked up once for the mail, and not again");
    assert!(listener.accept().is_err(), "nothing connected to this machine");
}

/// The catalog of OpenRouter models is fetched from the organization's address with the same
/// rules: a name that leads to this machine by then is not asked, and the owner is told why,
/// also when asking again before the fetch is retried.
#[tokio::test(flavor = "multi_thread")]
async fn the_model_catalog_is_not_fetched_from_the_servers_own_network() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = lookups.clone();
    let rebinding = Outbound::strict().with_lookup(move |name, port| {
        if name != "models.example.com" {
            return lookup(name, port);
        }

        let address = if counted.fetch_add(1, Ordering::SeqCst) == 0 { "93.184.215.14" } else { "127.0.0.1" };

        Ok(vec![SocketAddr::new(address.parse().unwrap(), port)])
    });
    let mut admin = signed_in(rebinding).await;
    let port = listener.local_addr().unwrap().port();
    let url = format!("https://models.example.com:{port}/api/v1");

    let (status, body) = save(&mut admin, Method::PUT, "/api/m/agents/settings", json!({ "providers": [{ "id": "openrouter", "apiUrl": url }] })).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    for _ in 0..2 {
        let (status, body) = admin.send(Method::GET, "/api/m/agents/providers/openrouter/models", None).await;
        assert_internal("/api/m/agents/providers/openrouter/models", &url, status, &body);
    }
    assert_eq!(lookups.load(Ordering::SeqCst), 2, "the fetch looked the name up again, and only once");
    assert!(listener.accept().is_err(), "nothing connected to this machine");
}

/// A name that led to a public address when it was saved leads to this machine by the time
/// of the request: the connection test is refused, and nothing reaches the listener there.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_name_that_leads_inside_later_is_refused_at_request_time() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = lookups.clone();
    let rebinding = Outbound::strict().with_lookup(move |name, port| {
        if name != "rebind.example.com" {
            return lookup(name, port);
        }

        let address = if counted.fetch_add(1, Ordering::SeqCst) % 2 == 0 { "93.184.215.14" } else { "127.0.0.1" };

        Ok(vec![SocketAddr::new(address.parse().unwrap(), port)])
    });
    let mut admin = signed_in(rebinding).await;
    let port = listener.local_addr().unwrap().port();
    let url = format!("https://rebind.example.com:{port}");

    for module in ["jira", "confluence"] {
        let (status, body) = save(&mut admin, Method::PUT, &format!("/api/m/{module}/settings"), jira(&url)).await;
        assert_eq!(status, StatusCode::OK, "{module}: {body}");

        let tested = admin.post(&format!("/api/m/{module}/test"), json!({})).await;
        assert_eq!(tested["ok"], false, "{module}: {tested}");
        assert_eq!(tested["message"], INTERNAL_ADDRESS, "{module}");
    }

    assert_eq!(lookups.load(Ordering::SeqCst), 4, "each save and each request looked the name up");
    assert!(listener.accept().is_err(), "nothing connected to this machine");
}

/// GitHub's OAuth calls carry the app's client secret: once GitHub's name leads to an address the
/// operator does not allow, exchanging a code and taking back a grant are refused, and nothing
/// reaches GitHub.
#[tokio::test(flavor = "multi_thread")]
async fn githubs_oauth_calls_are_refused_once_its_name_leads_inside() {
    let inside = Arc::new(AtomicBool::new(false));
    let flipped = inside.clone();
    // This machine is allowed (as in every test); localhost leads there until it leads to 10.0.0.7.
    let outbound = Outbound::for_tests().with_lookup(move |name, port| match name {
        "localhost" if flipped.load(Ordering::SeqCst) => Ok(vec![SocketAddr::new("10.0.0.7".parse().unwrap(), port)]),
        _ => lookup(name, port),
    });
    let mut github = FakeGithub::start().await;
    github.url = github.url.replace("127.0.0.1", "localhost");
    let app = app_with(outbound);
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.put("/api/m/github/settings", json!({ "apiUrl": github.url })).await;
    let mut hub = Hub { app, admin, github, deliveries: 0 };
    hub.register().await;
    let mut admin = hub.admin.clone();
    assert_eq!(hub.link(&mut admin).await, "/settings/profile?github=linked");

    inside.store(true, Ordering::SeqCst);
    let (exchanged, revoked) = hub
        .app
        .run(|app| Ok((exchange_code(app, "user-code").map(|_| ()).unwrap_err(), revoke_grant(app, "ghu_user").unwrap_err())))
        .await
        .unwrap();

    assert_eq!(exchanged.message, INTERNAL_ADDRESS);
    assert_eq!(revoked.message, INTERNAL_ADDRESS);
    assert!(hub.github.state().revoked_grants.is_empty(), "GitHub was not reached");
}
