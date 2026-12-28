//! The company's own certificate authority (TEAM-223): the one `TEAM_HUB_CA` names may vouch for every
//! server TeamHub connects to, beside those everybody knows; the one `TEAM_HUB_SMTP_CA` names, for the
//! SMTP server alone.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::smtp::{authority, encrypt, fixture, Encryption, Smtp};
use common::Client;
use hub_app::config::smtp_ca;
use hub_app::outbound::Outbound;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-company-ca-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

/// An authority that vouches for none of the stand-ins.
fn other_authority() -> PathBuf {
    fixture("other-test-authority.pem")
}

/// Stands in for GitLab and for Resend over HTTPS, with a certificate of the test authority for localhost and
/// smtp.example.com. Answers its port, and what it was asked: the first line of each request.
fn https() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let it = asked.clone();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(encrypt(Box::new(stream.unwrap())));
            let head: Vec<String> = stream.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            // Whoever does not take the certificate says nothing.
            let Some(first) = head.first() else { continue };
            let length = head.iter().find_map(|line| line.to_lowercase().strip_prefix("content-length: ").map(|length| length.parse().unwrap()));
            stream.read_exact(&mut vec![0; length.unwrap_or(0)]).unwrap();
            it.lock().unwrap().push(first.clone());

            let answer = json!({ "id": "1", "username": "team-hub", "scopes": ["read_api"] }).to_string();
            let head = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", answer.len());
            let _ = stream.get_mut().write_all(format!("{head}{answer}").as_bytes());
        }
    });

    (port, asked)
}

/// An instance with the files the two variables name, that sends mail through a Resend at `resend_url`.
/// Every name leads to this machine.
async fn instance(ca: Option<&Path>, for_smtp: Option<&Path>, resend_url: String) -> Client {
    let outbound = Outbound::for_tests().with_lookup(|_, port| Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))]));
    let config = Config {
        resend_url,
        outbound: match ca {
            Some(file) => outbound.trusting(file).unwrap(),
            None => outbound,
        },
        smtp_ca: for_smtp.map(|file| smtp_ca(file).unwrap()),
        ..Config::for_tests(directory())
    };
    let mut admin = Client::new(build_router(App::new(config, modules()).unwrap()));
    admin.setup(false).await;
    admin.put("/api/admin/modules/gitlab", json!({ "enabled": true })).await;
    admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "hello@hub.dev" })).await;

    admin
}

/// What went wrong with a request to the instance, if anything did.
async fn wrong(admin: &mut Client, method: Method, path: &str, body: Value) -> Option<String> {
    let (status, body) = admin.send(method, path, Some(body)).await;

    (status != StatusCode::OK).then(|| body["error"]["message"].as_str().unwrap_or_default().to_string())
}

/// Connects a GitLab: a request whose address is judged.
async fn gitlab(admin: &mut Client, url: String) -> Option<String> {
    wrong(admin, Method::PUT, "/api/m/gitlab/connection", json!({ "baseUrl": url, "token": "glpat-secret" })).await
}

/// Sends a mail through what is set up. Through Resend it is a request whose address only the operator sets.
async fn mail(admin: &mut Client) -> Option<String> {
    wrong(admin, Method::POST, "/api/admin/mail/test", json!({})).await
}

#[tokio::test(flavor = "multi_thread")]
async fn https_servers_the_companys_authority_vouches_for_are_taken_with_the_variable_alone() {
    let (port, asked) = https();
    let url = format!("https://localhost:{port}");

    // Without it, with another one, and with the one that counts for the SMTP server alone.
    for (ca, for_smtp) in [(None, None), (Some(other_authority()), None), (None, Some(authority()))] {
        let mut admin = instance(ca.as_deref(), for_smtp.as_deref(), url.clone()).await;

        for said in [gitlab(&mut admin, url.clone()).await.unwrap(), mail(&mut admin).await.unwrap()] {
            assert!(said.contains("invalid peer certificate: UnknownIssuer"), "{ca:?} {for_smtp:?}: {said}");
        }
    }

    assert!(asked.lock().unwrap().is_empty(), "neither the token nor the mail");

    let mut admin = instance(Some(&authority()), None, url.clone()).await;
    assert_eq!(gitlab(&mut admin, url).await, None);
    assert_eq!(mail(&mut admin).await, None);
    assert_eq!(asked.lock().unwrap()[..], ["GET /api/v4/user HTTP/1.1", "GET /api/v4/personal_access_tokens/self HTTP/1.1", "POST /emails HTTP/1.1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_for_another_name_stays_refused() {
    let (port, asked) = https();
    let mut admin = instance(Some(&authority()), None, format!("https://127.0.0.1:{port}")).await;

    for said in [gitlab(&mut admin, format!("https://gitlab.example.com:{port}")).await.unwrap(), mail(&mut admin).await.unwrap()] {
        assert!(said.contains("invalid peer certificate: certificate not valid for name"), "{said}");
    }

    assert!(asked.lock().unwrap().is_empty());

    // The same server under the other name its certificate is for.
    assert_eq!(gitlab(&mut admin, format!("https://smtp.example.com:{port}")).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_smtp_server_may_have_a_certificate_of_either_authority() {
    let (right, other) = (authority(), other_authority());

    for (ca, for_smtp, taken) in [(&right, None, true), (&right, Some(&other), true), (&other, Some(&right), true), (&other, Some(&other), false)] {
        for (security, encryption) in [("starttls", Encryption::Offered), ("tls", Encryption::FromTheStart)] {
            let (smtp, port) = Smtp::start(encryption, "");
            let mut admin = instance(Some(ca), for_smtp.map(PathBuf::as_path), "http://127.0.0.1:9".to_string()).await;
            let server = |host: &str| json!({ "transport": "smtp", "smtp": { "host": host, "port": port, "security": security } });
            admin.put("/api/admin/mail", server("localhost")).await;
            let said = mail(&mut admin).await;
            assert_eq!((said.is_none(), smtp.count()), (taken, usize::from(taken)), "{ca:?} {for_smtp:?} {security}: {said:?}");
            assert!(said.is_none_or(|said| said.contains("invalid peer certificate: UnknownIssuer")));

            // The certificate is for the server's name, not for its address.
            admin.put("/api/admin/mail", server("127.0.0.1")).await;
            assert!(mail(&mut admin).await.unwrap().contains("invalid peer certificate: "), "{ca:?} {for_smtp:?} {security}");
            assert_eq!(smtp.count(), usize::from(taken));
        }
    }
}

/// What the server says when it is started with `file` in `TEAM_HUB_CA`. It never stays up: the address it
/// is told to listen on is nobody's on this machine.
fn started(file: &Path) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_team-hub"))
        .env_clear()
        .env("TEAM_HUB_DATA_DIR", directory())
        .env("TEAM_HUB_BIND", "203.0.113.1")
        .env("TEAM_HUB_CA", file)
        .output()
        .expect("the server runs");
    assert!(!output.status.success());

    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_file_without_an_authoritys_certificate_stops_the_start() {
    let folder = directory();
    std::fs::create_dir_all(&folder).unwrap();
    let written = |name: &str, content: &str| {
        let file = folder.join(name);
        std::fs::write(&file, content).unwrap();

        file
    };
    let broken = "-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n";
    let good = std::fs::read_to_string(authority()).unwrap();

    for (file, why) in [
        (folder.join("no-such-file.pem"), "No such file"),
        (written("empty.pem", ""), "no certificate found"),
        (fixture("smtp-test-server-key-not-a-secret.pem"), "no certificate found"),
        (written("broken.pem", broken), "BadEncoding"),
        // One that cannot be read is not passed over for the sake of the others.
        (written("one-broken.pem", &format!("{good}{broken}")), "BadEncoding"),
        (written("cut-off.pem", &good[..good.len() / 2]), "invalid certificate"),
    ] {
        let said = started(&file);
        assert!(said.contains(&format!("TEAM_HUB_CA: {}: ", file.display())) && said.contains(why), "{why}: {said}");
    }

    // With the authority's certificate in it the server gets as far as the address to listen on.
    let said = started(&authority());
    assert!(!said.contains("TEAM_HUB_CA"), "{said}");
    std::fs::remove_dir_all(&folder).unwrap();
}
