//! The outgoing proxy (TEAM-223), which the environment names with `HTTPS_PROXY` and its like: every HTTP
//! request goes out through it, mail through an SMTP server does not, and how to sign in there shows nowhere.
//! What the proxy is never asked for is in the tests of `hub_app::outbound`.

mod common;

use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::smtp::{authority, encrypt, Encryption, Smtp, Stream};
use common::Client;
use hub_app::outbound::Outbound;
use hub_app::services::outbox::Postman;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// The user name and the password for the proxy, as they are written in its address, and what a proxy is told.
const SIGN_IN: &str = "hub-user:s3cret%40pass";
const TOLD: &str = "aHViLXVzZXI6czNjcmV0QHBhc3M=";

fn directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-proxy-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

/// Reads one request, its body with it: the lines of its head. None once nobody asks any more.
fn head(stream: &mut impl BufRead) -> Option<Vec<String>> {
    let head: Vec<String> = stream.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
    let length = head.iter().find_map(|line| line.to_lowercase().strip_prefix("content-length: ").map(|length| length.parse().unwrap()));
    stream.read_exact(&mut vec![0; length.unwrap_or(0)]).ok()?;

    (!head.is_empty()).then_some(head)
}

/// Stands in for a proxy, which may be an https:// one, and for the servers behind it: whatever tunnel it is
/// asked for, it answers there as GitLab and Resend would, with a certificate of the test authority for
/// localhost and smtp.example.com. It refuses whoever does not sign in when `strict`. Its port, and what came:
/// the first line of each request.
fn proxy(https: bool, strict: bool) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let came = Arc::new(Mutex::new(Vec::new()));
    let it = came.clone();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let stream: Box<dyn Stream> = Box::new(stream.unwrap());
            let mut stream = BufReader::new(if https { encrypt(stream) } else { stream });
            // Whoever does not take the proxy's certificate says nothing.
            let Some(connect) = head(&mut stream) else { continue };
            it.lock().unwrap().push(connect[0].clone());

            if strict || !connect.contains(&format!("Proxy-Authorization: Basic {TOLD}")) {
                let _ = stream.get_mut().write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\nContent-Length: 0\r\n\r\n");
                continue;
            }

            stream.get_mut().write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
            let mut stream = BufReader::new(encrypt(stream.into_inner()));
            let Some(request) = head(&mut stream) else { continue };
            it.lock().unwrap().push(request[0].clone());
            let answer = json!({ "id": "1", "username": "team-hub", "scopes": ["read_api"] }).to_string();
            let head = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", answer.len());
            let _ = stream.get_mut().write_all(format!("{head}{answer}").as_bytes());
        }
    });

    (port, came)
}

/// An instance whose environment names `proxy`, and its administrator. It sends mail through a Resend at
/// smtp.example.com, a name that only the proxy can look up. `mail.corp.local` is a host of its own network.
async fn instance(directory: &Path, proxy: &str, ca: Option<&Path>) -> (App, Client) {
    let outbound = Outbound::for_tests().with_lookup(|name, port| match name {
        "mail.corp.local" | "localhost" => Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))]),
        _ => Err(io::Error::new(io::ErrorKind::NotFound, "no such name")),
    });
    let outbound = outbound.proxied(|name| (name == "HTTPS_PROXY").then(|| proxy.to_string())).unwrap();
    let config = Config {
        resend_url: "https://smtp.example.com".to_string(),
        outbound: match ca {
            Some(file) => outbound.trusting(file).unwrap(),
            None => outbound,
        },
        ..Config::for_tests(directory.to_path_buf())
    };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(true).await;
    admin.put("/api/admin/modules/gitlab", json!({ "enabled": true })).await;
    admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "hello@hub.dev" })).await;

    (app, admin)
}

/// What went wrong with a request to the instance, if anything did.
async fn wrong(admin: &mut Client, method: Method, path: &str, body: Value) -> Option<String> {
    let (status, body) = admin.send(method, path, Some(body)).await;

    (status != StatusCode::OK).then(|| body["error"]["message"].as_str().unwrap_or_default().to_string())
}

/// Connects a GitLab: a request whose address is judged.
async fn gitlab(admin: &mut Client, url: &str) -> Option<String> {
    wrong(admin, Method::PUT, "/api/m/gitlab/connection", json!({ "baseUrl": url, "token": "glpat-secret" })).await
}

/// Sends a mail through what is set up. Through Resend it is a request whose address only the operator sets.
async fn mail(admin: &mut Client) -> Option<String> {
    wrong(admin, Method::POST, "/api/admin/mail/test", json!({})).await
}

#[tokio::test(flavor = "multi_thread")]
async fn servers_are_reached_through_the_proxy_and_the_certificates_of_both_are_checked() {
    let tunnel = "CONNECT smtp.example.com:443 HTTP/1.1";

    for (https, scheme) in [(false, "http"), (true, "https")] {
        let (port, came) = proxy(https, false);
        let folder = directory();
        let (_, mut admin) = instance(&folder, &format!("{scheme}://{SIGN_IN}@localhost:{port}"), Some(&authority())).await;
        assert_eq!(gitlab(&mut admin, "https://smtp.example.com").await, None);
        assert_eq!(mail(&mut admin).await, None);
        assert_eq!(
            came.lock().unwrap()[..],
            [tunnel, "GET /api/v4/user HTTP/1.1", tunnel, "GET /api/v4/personal_access_tokens/self HTTP/1.1", tunnel, "POST /emails HTTP/1.1"]
        );

        // The proxy cannot stand in for a server either: a certificate for another name stays refused.
        let said = gitlab(&mut admin, "https://gitlab.example.com").await.unwrap();
        assert!(said.contains("invalid peer certificate: certificate not valid for name"), "{said}");
        std::fs::remove_dir_all(&folder).unwrap();

        // Without the authority neither certificate counts: the servers', nor before them the proxy's own.
        came.lock().unwrap().clear();
        let folder = directory();
        let (_, mut admin) = instance(&folder, &format!("{scheme}://{SIGN_IN}@localhost:{port}"), None).await;

        for said in [gitlab(&mut admin, "https://smtp.example.com").await.unwrap(), mail(&mut admin).await.unwrap()] {
            assert!(said.contains("invalid peer certificate: UnknownIssuer"), "{said}");
            assert_eq!(said.contains("no connection to the proxy: "), https, "{said}");
        }

        let came = came.lock().unwrap();
        assert!(came.iter().all(|line| line == tunnel), "no request went out: {came:?}");
        assert_eq!(came.is_empty(), https, "nor a password to a proxy nobody vouches for");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    // The proxy's certificate is for its name as well.
    let (port, came) = proxy(true, false);
    let folder = directory();
    let (_, mut admin) = instance(&folder, &format!("https://{SIGN_IN}@127.0.0.1:{port}"), Some(&authority())).await;
    let said = mail(&mut admin).await.unwrap();
    assert!(said.contains("no connection to the proxy: ") && said.contains("certificate not valid for name"), "{said}");
    assert!(came.lock().unwrap().is_empty());
    std::fs::remove_dir_all(&folder).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_through_an_smtp_server_goes_past_the_proxy() {
    let (port, came) = proxy(false, false);
    let (smtp, smtp_port) = Smtp::start(Encryption::Never, "");
    let folder = directory();
    let (_, mut admin) = instance(&folder, &format!("http://{SIGN_IN}@127.0.0.1:{port}"), None).await;
    admin.put("/api/admin/mail", json!({ "transport": "smtp", "smtp": { "host": "mail.corp.local", "port": smtp_port, "security": "none" } })).await;

    assert_eq!(mail(&mut admin).await, None);
    assert_eq!(smtp.count(), 1);
    assert!(came.lock().unwrap().is_empty());
    std::fs::remove_dir_all(&folder).unwrap();
}

/// What the test's process has written to the log.
static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Log;

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        LOG.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Everything in the files under `folder`, one after another.
fn stored(folder: &Path) -> Vec<u8> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| if path.is_dir() { stored(&path) } else { std::fs::read(&path).unwrap() })
        .collect()
}

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|window| window == text.as_bytes())
}

#[tokio::test(flavor = "multi_thread")]
async fn how_to_sign_in_at_the_proxy_shows_in_no_error_no_log_and_nothing_stored() {
    // More than the server ever logs, ureq's own lines among it.
    tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_ansi(false).with_writer(|| Log).init();
    let (refusing, came) = proxy(false, true);
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();

    for (port, why) in [(refusing, "proxy server responded 407"), (closed, "no connection to the proxy: io: Connection refused")] {
        let folder = directory();
        let (app, mut admin) = instance(&folder, &format!("http://{SIGN_IN}@127.0.0.1:{port}"), None).await;
        app.config.outbound.log_proxy();
        let (_, ola) = admin.member("Ola Nowak", "ola@example.com").await;
        admin.patch("/api/issues/WEB-1", json!({ "assigneeId": ola })).await;
        Postman::new(&app, Utc::now).round().unwrap();

        let trouble = admin.get("/api/admin/mail").await["trouble"]["said"].as_str().unwrap().to_string();
        let said = [gitlab(&mut admin, "https://smtp.example.com").await.unwrap(), mail(&mut admin).await.unwrap(), trouble];
        let kept = stored(&folder);
        assert!(holds(&kept, why), "the failed mail keeps its message");

        for said in &said {
            assert!(said.contains(why), "{said}");
        }

        let log = LOG.lock().unwrap().clone();
        assert!(holds(&log, &format!("go out through the proxy 127.0.0.1:{port}")));

        for (place, bytes) in [("an error", said.join("\n").as_bytes()), ("the data directory", &kept), ("the log", &log)] {
            for secret in ["hub-user", "s3cret", TOLD.trim_end_matches('=')] {
                assert!(!holds(bytes, secret), "{secret} is in {place}");
            }
        }

        std::fs::remove_dir_all(&folder).unwrap();
    }

    assert!(!came.lock().unwrap().is_empty(), "the proxy was asked");
}

/// What the server says when it is started with these variables. It never stays up: the address it is told
/// to listen on is nobody's on this machine.
fn started(variables: &[(&str, &str)]) -> String {
    let folder = directory();
    let output = Command::new(env!("CARGO_BIN_EXE_team-hub"))
        .env_clear()
        .env("TEAM_HUB_DATA_DIR", &folder)
        .env("TEAM_HUB_BIND", "203.0.113.1")
        .envs(variables.iter().copied())
        .output()
        .expect("the server runs");
    assert!(!output.status.success());
    let _ = std::fs::remove_dir_all(&folder);

    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

#[test]
fn a_proxy_of_no_use_stops_the_start_and_the_log_names_one_that_counts() {
    for address in ["socks5://hub-user:s3cret@proxy.example.com:1080", "http://hub-user:s3cret/x@proxy.example.com:3128", "http://hub-user:s3cret@"] {
        // An empty variable is as good as none.
        let said = started(&[("HTTPS_PROXY", " "), ("http_proxy", address)]);
        assert!(said.contains("team-hub: http_proxy: this is not the address of an HTTP proxy"), "{said}");
        assert!(!said.contains("s3cret") && !said.contains("hub-user") && !said.contains("listening"), "{said}");
    }

    let said = started(&[("HTTPS_PROXY", "http://hub-user:s3cret@proxy.example.com:3128"), ("NO_PROXY", ".corp.local, 10.0.0.0/8, git.corp.local:8443")]);
    assert!(said.contains("requests to other systems go out through the proxy proxy.example.com:3128"), "{said}");
    assert!(said.contains("these entries do not count: 10.0.0.0/8, git.corp.local:8443"), "{said}");
    assert!(!said.contains("s3cret") && !said.contains("hub-user") && !said.contains("this is not"), "{said}");

    for variables in [&[][..], &[("HTTPS_PROXY", ""), ("NO_PROXY", "10.0.0.0/8")]] {
        let said = started(variables);
        assert!(!said.to_lowercase().contains("proxy"), "{said}");
    }
}
