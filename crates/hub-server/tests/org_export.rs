//! An owner downloads an archive of the organization's data and files (TEAM-63). It is made in the
//! background, holds this organization's rows and attachments and nothing of another's, never a
//! secret, a token, a password hash or a session; only owners ask for it and download it, one at a
//! time per organization; it can be downloaded for seven days and then the cleanup of old data
//! deletes it; and it counts against no storage quota.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::Engine;
use chrono::{Duration, Utc};
use common::resend::Resend;
use common::{other_org, Client};
use http_body_util::BodyExt;
use hub_app::config::FreeSpace;
use hub_app::db::query_all;
use hub_app::services::exports::{self, Export};
use hub_app::services::{retention, storage};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

const WEB_FILE: &[u8] = b"the bytes of the web shop's attachment";
const OTHER_FILE: &[u8] = b"the bytes of the other company's attachment";

/// What the stand-in disk answers when it cannot tell.
const UNKNOWN: u64 = u64::MAX;

/// The instance under test, which keeps 1000 bytes of disk for the database; `free` says how much
/// the disk has free. Its mail, once set up, goes to a stand-in for Resend.
fn app_with(free: Arc<AtomicU64>) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-export-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let probe = FreeSpace::new(move |_| Some(free.load(Ordering::SeqCst)).filter(|free| *free != UNKNOWN));
    let (_, resend_url) = Resend::start();
    let config = Config { disk_reserve_bytes: 1000, free_space: probe, resend_url, ..Config::for_tests(directory) };

    App::new(config, modules()).expect("the test application starts")
}

/// Organization 1 (WEB, with a page and a file) whose owner is `admin`, and organization 2 (OTH,
/// with its own) whose owner is `olga`.
struct Hub {
    app: App,
    admin: Client,
    olga: Client,
    free: Arc<AtomicU64>,
}

async fn hub() -> Hub {
    let free = Arc::new(AtomicU64::new(UNKNOWN));
    let app = app_with(free.clone());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    admin.post("/api/issues/WEB-1/comments", json!({ "body": "Happens on mobile only" })).await;
    attach(&admin, "WEB-1", WEB_FILE).await;
    admin.post("/api/m/wiki/spaces", json!({ "key": "ENG", "name": "Engineering" })).await;
    admin.post("/api/m/wiki/spaces/ENG/pages", json!({ "title": "Release plan", "body": "Ships WEB-1 on Friday." })).await;

    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    // Organization 2 is made by moving a person organization 1's owner added: that addition is no
    // part of organization 1's history, though its audit log recorded it.
    exec(&app, &format!("DELETE FROM org_audit WHERE org_id = 1 AND target_type = 'user' AND target_id = {olga_id}"));
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Confidential merger plan" })).await;
    attach(&olga, "OTH-1", OTHER_FILE).await;
    olga.post("/api/m/wiki/spaces", json!({ "key": "SEC", "name": "Secret notes" })).await;
    olga.post("/api/m/wiki/spaces/SEC/pages", json!({ "title": "Board minutes", "body": "Nobody else may read this." })).await;

    Hub { app, admin, olga, free }
}

async fn attach(client: &Client, key: &str, bytes: &[u8]) {
    let (status, answer) = raw(client, Method::POST, &format!("/api/issues/{key}/attachments"), bytes.to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&answer));
}

/// A request as the browser sends it, answered with its status and raw body.
async fn raw(client: &Client, method: Method, path: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
    let (status, _, body) = raw_with(client, method, path, body, &[]).await;

    (status, body)
}

/// A request as the browser sends it, with `headers` besides, answered with its status, headers
/// and raw body.
async fn raw_with(client: &Client, method: Method, path: &str, body: Vec<u8>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(method).uri(path).header("content-type", "text/plain").header("x-filename", "notes.txt");

    for (name, value) in headers {
        request = request.header(*name, *value);
    }

    if let Some(cookie) = &client.cookie {
        request = request.header(header::COOKIE, cookie);
    }

    if let Some(csrf) = &client.csrf {
        request = request.header("x-csrf-token", csrf);
    }

    let response = client.router.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();

    (status, headers, response.into_body().collect().await.unwrap().to_bytes().to_vec())
}

/// Waits until the organization's newest archive is no longer being made, and answers it.
async fn finished(client: &mut Client) -> Value {
    for _ in 0..600 {
        let export = client.get("/api/org/export").await;

        if export["state"] != "running" {
            return export;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the archive was not made within 15 seconds");
}

/// Asks for an archive and waits until it is ready.
async fn export(client: &mut Client) -> Value {
    let started = client.post("/api/org/export", json!({})).await;
    assert_eq!(started["state"], "running", "{started}");

    let export = finished(client).await;
    assert_eq!(export["state"], "ready", "{export}");

    export
}

/// Every entry of the archive, decompressed: name → bytes.
fn entries(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip archive");
    let mut entries = BTreeMap::new();

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        entries.insert(entry.name().expect("a name").to_string(), content);
    }

    entries
}

async fn download(client: &Client, export: &Value) -> BTreeMap<String, Vec<u8>> {
    let url = export["downloadUrl"].as_str().expect("a download link");
    let (status, bytes) = raw(client, Method::GET, url, Vec::new()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));

    entries(&bytes)
}

fn table(entries: &BTreeMap<String, Vec<u8>>, name: &str) -> Vec<Value> {
    let bytes = entries.get(&format!("data/{name}.json")).unwrap_or_else(|| panic!("data/{name}.json is in the archive"));

    serde_json::from_slice::<Value>(bytes).expect("a JSON array").as_array().expect("an array").clone()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// The entries of the archive that hold `needle`.
fn holding(entries: &BTreeMap<String, Vec<u8>>, needle: &[u8]) -> Vec<String> {
    entries.iter().filter(|(_, content)| contains(content, needle)).map(|(name, _)| name.clone()).collect()
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn strings(app: &App, sql: &str) -> Vec<String> {
    app.read(|connection| query_all(connection, sql, [], |row| row.get(0))).unwrap()
}

fn export_files(app: &App) -> usize {
    std::fs::read_dir(app.config.data_dir.join("exports").join("1")).map(|files| files.flatten().count()).unwrap_or(0)
}

#[tokio::test]
async fn the_archive_holds_this_organizations_projects_issues_pages_and_files_and_nothing_of_another() {
    let Hub { mut admin, .. } = hub().await;

    let export = export(&mut admin).await;
    let entries = download(&admin, &export).await;

    let projects = table(&entries, "project");
    assert_eq!(projects.iter().map(|project| project["key"].as_str().unwrap()).collect::<Vec<_>>(), ["WEB"]);
    let issues = table(&entries, "issue");
    assert_eq!(issues.iter().map(|issue| issue["summary"].as_str().unwrap()).collect::<Vec<_>>(), ["Checkout fails"]);
    assert_eq!(table(&entries, "comment")[0]["body"], "Happens on mobile only");
    assert_eq!(table(&entries, "wiki_space").iter().map(|space| space["key"].as_str().unwrap()).collect::<Vec<_>>(), ["ENG"]);
    assert_eq!(table(&entries, "wiki_page")[0]["title"], "Release plan");
    assert!(!table(&entries, "wiki_revision").is_empty(), "the history of its pages goes too");
    let people: BTreeSet<String> = table(&entries, "user").iter().map(|person| person["email"].as_str().unwrap().to_string()).collect();
    assert_eq!(people, BTreeSet::from(["admin@example.com".to_string()]));

    // The attachment's bytes are there, where its row says.
    let attachments = table(&entries, "attachment");
    assert_eq!(attachments.len(), 1);
    let path = attachments[0]["archive_path"].as_str().expect("where the file is in the archive");
    assert_eq!(entries.get(path).map(Vec::as_slice), Some(WEB_FILE), "{path}");
    assert!(attachments[0].get("path").is_none(), "where the server keeps the file is not said");

    let manifest: Value = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    assert_eq!(manifest["organization"]["id"], 1);
    assert_eq!(manifest["tables"]["issue"], 1);
    assert_eq!(manifest["files"]["attachments"], 1);
    assert!(manifest["leftOut"]["session"].is_string(), "{manifest}");

    // Nothing of the other company, anywhere in it.
    for needle in ["OTH", "Other things", "Confidential merger plan", "Secret notes", "Board minutes", "Nobody else may read this", "olga@other.example", "Olga Other"] {
        assert_eq!(holding(&entries, needle.as_bytes()), Vec::<String>::new(), "{needle} is in the archive");
    }
    assert_eq!(holding(&entries, OTHER_FILE), Vec::<String>::new());
}

#[tokio::test]
async fn no_secret_token_password_hash_or_session_is_anywhere_in_the_archive() {
    let Hub { app, mut admin, .. } = hub().await;

    // Secrets of every kind: an API token, a project's test secret, the organization's sealed
    // token, a person's own key, and the digests of links and trips under way.
    // Those an owner sets on the pages are written to the audit log, which goes into the archive.
    let token = admin.post("/api/me/tokens", json!({ "name": "laptop" })).await["token"].as_str().expect("a token").to_string();
    admin
        .put(
            "/api/m/e2e/projects/WEB/settings",
            json!({
                "repo": "acme/shop",
                // No GitHub App installation reaches it here: kept for people's own runners (TEAM-96).
                "ownRunnersOnly": true,
                "secrets": { "SHOP_PASSWORD": "e2e-secret-value-4711" },
                // A test account's password is sealed for the account (TEAM-89); its login is plain text.
                "accounts": [{ "name": "admin", "login": "ada@example.test", "password": "e2e-account-password-4711" }],
            }),
        )
        .await;
    admin.put("/api/m/jira/settings", json!({ "baseUrl": "https://acme.atlassian.net", "email": "bot@acme.dev", "token": "jira-api-token-value-4711" })).await;
    admin.post("/api/org/join-code", json!({})).await;
    app.db
        .write(|tx| {
            hub_app::secrets::set_org_secret(tx, &app.config.secret_key, 1, "jira.token", "org-jira-token-value-4711")?;
            hub_app::secrets::set_org_secret(tx, &app.config.secret_key, 1, "gitlab.token", "org-gitlab-token-value-4711")?;
            hub_app::secrets::set_org_secret(tx, &app.config.secret_key, 1, "sso.client_secret", "org-sso-secret-value-4711")?;
            hub_app::secrets::set_secret(tx, &app.config.secret_key, "user:1:anthropic_key", "personal-key-value-4711")?;
            Ok(())
        })
        .unwrap();
    exec(
        &app,
        "INSERT INTO invitation (org_id, user_id, token_hash, email, invited_by, sent_at, expires_at)
             SELECT 1, id, 'invitation-digest-4711', email, 1, '2026-01-01', '2099-01-01' FROM user WHERE email = 'admin@example.com';
         INSERT INTO password_link (user_id, token_hash, email, sent_by, org_id, sent_at, expires_at)
             VALUES (1, 'password-link-digest-4711', 'admin@example.com', 1, 1, '2026-01-01', '2099-01-01');
         INSERT INTO address_link (user_id, token_hash, email, sent_at, expires_at) VALUES (1, 'address-link-digest-4711', 'admin@example.com', '2026-01-01', '2099-01-01');
         INSERT INTO desktop_pairing (id, code, secret_hash, name, user_id, org_id, created_at, expires_at)
             VALUES ('pairing-id-4711', 'PAIR-4711', 'pairing-digest-4711', 'Laptop', 1, 1, '2026-01-01', '2099-01-01');
         INSERT INTO runner_credential (org_id, user_id, name, runner_id, token_hash, hint, created_at)
             VALUES (1, 1, 'Cloud', 'runner-4711', 'runner-credential-digest-4711', '…4711', '2026-01-01');
         INSERT INTO atlassian_oauth_state (state_hash, org_id, user_id, session_hash, created_at) VALUES ('atlassian-state-4711', 1, 1, 'atlassian-session-4711', '2026-01-01');
         INSERT INTO gh_oauth_state (state, user_id, kind, created_at) VALUES ('github-state-4711', 1, 'link', '2026-01-01');
         INSERT INTO org_sso (org_id, issuer, client_id, updated_at) VALUES (1, 'https://login.example', 'team-hub', '2026-01-01');
         INSERT INTO org_domain (org_id, domain, proof_token) VALUES (1, 'acme.example', 'domain-proof-4711');
         INSERT INTO sso_state (state_hash, org_id, user_id, session_hash, nonce, verifier, created_at)
             VALUES ('sso-state-4711', 1, 1, 'sso-session-4711', 'sso-nonce-4711', 'sso-verifier-4711', '2026-01-01');
         INSERT INTO sso_sign_in (state_hash, browser_hash, org_id, nonce, verifier, subject, email, name, created_at)
             VALUES ('sign-in-state-4711', 'sign-in-browser-4711', 1, 'sign-in-nonce-4711', 'sign-in-verifier-4711', 'sign-in-subject-4711', 'waiting-4711@acme.example', 'Waiting', '2026-01-01');
         INSERT INTO signup_join_code (user_id, code, created_at) VALUES (1, 'signup-join-code-4711', '2026-01-01');",
    );

    let export = export(&mut admin).await;
    let entries = download(&admin, &export).await;

    let mut secrets: Vec<Vec<u8>> = [
        token.as_str(),
        "e2e-secret-value-4711",
        "e2e-account-password-4711",
        "org-jira-token-value-4711",
        "org-gitlab-token-value-4711",
        "org-sso-secret-value-4711",
        "jira-api-token-value-4711",
        "signup-join-code-4711",
        "personal-key-value-4711",
        "invitation-digest-4711",
        "password-link-digest-4711",
        "address-link-digest-4711",
        "pairing-digest-4711",
        "runner-credential-digest-4711",
        "atlassian-state-4711",
        "atlassian-session-4711",
        "github-state-4711",
        "domain-proof-4711",
        "sso-state-4711",
        "sso-session-4711",
        "sso-nonce-4711",
        "sso-verifier-4711",
        "sign-in-state-4711",
        "sign-in-browser-4711",
        "sign-in-nonce-4711",
        "sign-in-verifier-4711",
        "sign-in-subject-4711",
        "waiting-4711@acme.example",
        "$argon2",
    ]
    .iter()
    .map(|secret| secret.as_bytes().to_vec())
    .collect();

    // What the database holds of them: hashes and digests, session ids and CSRF tokens, the
    // join code, and the sealed bytes, raw and as the archive would write a blob.
    for sql in [
        "SELECT password_hash FROM user WHERE password_hash IS NOT NULL",
        "SELECT id FROM session",
        "SELECT csrf FROM session",
        "SELECT token_hash FROM api_token",
        "SELECT join_code FROM organization WHERE id = 1",
    ] {
        let found = strings(&app, sql);
        assert!(!found.is_empty(), "{sql} finds something to look for");
        secrets.extend(found.into_iter().map(String::into_bytes));
    }

    let sealed: Vec<Vec<u8>> = app
        .read(|connection| {
            query_all(connection, "SELECT sealed FROM org_secret UNION ALL SELECT sealed FROM secret UNION ALL SELECT nonce FROM org_secret", [], |row| row.get(0))
        })
        .unwrap();
    assert!(sealed.len() >= 3);
    for bytes in sealed {
        secrets.push(base64::engine::general_purpose::STANDARD.encode(&bytes).into_bytes());
        secrets.push(hex::encode(&bytes).into_bytes());
        secrets.push(bytes);
    }

    for secret in &secrets {
        assert_eq!(holding(&entries, secret), Vec::<String>::new(), "{} is in the archive", String::from_utf8_lossy(secret));
    }

    // The tables that hold only such things are left out, and say why.
    let manifest: Value = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    for left in ["session", "api_token", "org_secret", "secret", "password_link", "address_link", "signup_join_code", "desktop_pairing", "atlassian_oauth_state", "gh_oauth_state", "sso_state", "sso_sign_in"] {
        assert!(manifest["leftOut"][left].is_string(), "{left} is left out: {manifest}");
        assert!(!entries.contains_key(&format!("data/{left}.json")), "{left}");
    }
    // An invitation goes, without its digest; the audit log goes whole, and it named the token,
    // the keys and the new join code, never what they are.
    assert_eq!(table(&entries, "invitation").len(), 1);
    // And the settings of single sign-on, which are the organization's own.
    assert_eq!([table(&entries, "org_sso").len(), table(&entries, "org_domain").len()], [1, 1]);
    let kinds: BTreeSet<String> = table(&entries, "org_audit").iter().map(|entry| entry["kind"].as_str().unwrap().to_string()).collect();
    for kind in ["api_token.created", "secret.set", "join_code.renewed"] {
        assert!(kinds.contains(kind), "{kind} is in the archived log: {kinds:?}");
    }
}

#[tokio::test]
async fn only_owners_ask_for_see_and_download_an_archive_of_their_own_organization() {
    let Hub { mut admin, mut olga, .. } = hub().await;
    let (mut member, _) = admin.member("Mia Member", "mia@example.com").await;

    assert_eq!(member.refused(Method::POST, "/api/org/export", Some(json!({}))).await, StatusCode::FORBIDDEN);

    let export = export(&mut admin).await;
    let url = export["downloadUrl"].as_str().unwrap().to_string();

    assert_eq!(member.refused(Method::GET, "/api/org/export", None).await, StatusCode::FORBIDDEN);
    assert_eq!(raw(&member, Method::GET, &url, Vec::new()).await.0, StatusCode::FORBIDDEN);
    // Another organization's owner does not find it.
    assert_eq!(raw(&olga, Method::GET, &url, Vec::new()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.get("/api/org/export").await, Value::Null, "organization 2 has asked for none");
}

#[tokio::test]
async fn the_link_works_for_seven_days_and_then_the_cleanup_deletes_the_archive() {
    let Hub { app, mut admin, .. } = hub().await;

    let export = export(&mut admin).await;
    let finished_at = chrono::DateTime::parse_from_rfc3339(export["finishedAt"].as_str().unwrap()).unwrap();
    let expires_at = chrono::DateTime::parse_from_rfc3339(export["expiresAt"].as_str().unwrap()).unwrap();
    assert_eq!(expires_at - finished_at, Duration::days(7));
    assert_eq!(export_files(&app), 1);

    // Six days on, the cleanup leaves it alone.
    retention::clean(&app, Utc::now() + Duration::days(6)).unwrap();
    assert_eq!(admin.get("/api/org/export").await["id"], export["id"]);
    download(&admin, &export).await;

    // Once it has expired the link no longer works, even before the cleanup has come by.
    exec(&app, "UPDATE org_export SET expires_at = '2020-01-01T00:00:00.000Z'");
    let (status, _) = raw(&admin, Method::GET, export["downloadUrl"].as_str().unwrap(), Vec::new()).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(admin.get("/api/org/export").await["downloadUrl"], Value::Null);

    // The cleanup deletes the row and the file.
    let report = retention::clean(&app, Utc::now()).unwrap();
    let removed = report.iter().find(|(org, _)| *org == Some(1)).map(|(_, removed)| removed.clone()).unwrap_or_default();
    assert!(removed.iter().any(|entry| entry.what == "exports" && entry.rows == 1 && entry.files == 1), "{removed:?}");
    assert_eq!(export_files(&app), 0);
    assert_eq!(admin.get("/api/org/export").await, Value::Null);
    let (status, _) = raw(&admin, Method::GET, export["downloadUrl"].as_str().unwrap(), Vec::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_archive_counts_against_no_storage_quota() {
    let Hub { app, mut admin, .. } = hub().await;
    let used = |app: &App| app.read(|connection| storage::used_bytes(connection, app, 1)).unwrap();
    let before = used(&app);
    assert_eq!(before, WEB_FILE.len() as i64);

    let export = export(&mut admin).await;
    assert!(export["sizeBytes"].as_i64().unwrap() > 0);

    assert_eq!(used(&app), before);
    assert_eq!(storage::recount(&app).unwrap(), Vec::<i64>::new(), "no total went wrong");
    assert_eq!(used(&app), before);
    assert_eq!(admin.get("/api/org/storage").await["usedBytes"], before);
}

#[tokio::test]
async fn a_second_archive_is_refused_while_one_is_being_made() {
    let Hub { app, mut admin, mut olga, .. } = hub().await;

    // One being made, as though its thread were still at work.
    exec(&app, "INSERT INTO org_export (org_id, state, requested_by, created_at, file) VALUES (1, 'running', 1, '2026-01-01T00:00:00.000Z', '1/unfinished.zip')");
    let part = app.config.data_dir.join("exports/1/unfinished.zip.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, b"half an archive").unwrap();
    let (status, answer) = admin.send(Method::POST, "/api/org/export", Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"]["message"], exports::already_running().message);
    assert_eq!(admin.get("/api/org/export").await["state"], "running");

    // Another organization is not held up by it.
    export(&mut olga).await;

    // When the server starts again, the one it was making has failed, and a new one may start.
    exports::recover(&app).unwrap();
    assert_eq!(admin.get("/api/org/export").await["state"], "failed");
    assert!(!part.exists(), "what it had written is gone");
    export(&mut admin).await;
}

#[tokio::test]
async fn asking_for_an_archive_is_in_the_audit_log_and_a_refused_ask_is_not() {
    let Hub { app, mut admin, mut olga, .. } = hub().await;
    let (mut member, _) = admin.member("Mia Member", "mia@example.com").await;
    let asked = "SELECT CAST(org_id AS TEXT) || ' ' || CAST(actor_id AS TEXT) || ' ' || target_type || ' ' || CAST(target_id AS TEXT) FROM org_audit WHERE kind = 'org.exported' ORDER BY id";

    // A member may not ask, and their refused ask writes nothing.
    assert_eq!(member.refused(Method::POST, "/api/org/export", Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(strings(&app, asked), Vec::<String>::new());

    // An owner's ask writes one entry, in their own organization's log, naming them and the archive.
    let first = export(&mut admin).await;
    assert_eq!(strings(&app, asked), [format!("1 1 export {}", first["id"])]);
    let page = admin.get("/api/org/audit?kind=org").await;
    let entry = page["entries"].as_array().unwrap().iter().find(|entry| entry["kind"] == "org.exported").unwrap_or_else(|| panic!("{page}"));
    assert_eq!((entry["actorId"].clone(), entry["actorName"].clone()), (json!(1), json!("Bartek Admin")), "{entry}");

    // An ask refused while another archive is being made writes nothing either.
    exec(&app, "INSERT INTO org_export (org_id, state, requested_by, created_at, file) VALUES (1, 'running', 1, '2026-01-01T00:00:00.000Z', '1/unfinished.zip')");
    let (status, answer) = admin.send(Method::POST, "/api/org/export", Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(strings(&app, asked).len(), 1);

    // Another organization's ask is in its own log alone.
    let olga_id = strings(&app, "SELECT CAST(id AS TEXT) FROM user WHERE email = 'olga@other.example'").remove(0);
    let theirs = export(&mut olga).await;
    assert_eq!(strings(&app, asked), [format!("1 1 export {}", first["id"]), format!("2 {olga_id} export {}", theirs["id"])]);
}

#[tokio::test]
async fn a_new_archive_replaces_the_older_one() {
    let Hub { app, mut admin, .. } = hub().await;

    let first = export(&mut admin).await;
    let second = export(&mut admin).await;

    assert_ne!(first["id"], second["id"]);
    assert_eq!(strings(&app, "SELECT CAST(id AS TEXT) FROM org_export"), [second["id"].to_string()]);
    // The older file is removed right after the transaction that marks the new archive ready
    // (`services::exports`), which the poll in `export` can see first: its thread has ended once
    // it is gone, however long that takes.
    exports::wait_until_made(&app, second["id"].as_i64().unwrap());
    assert_eq!(export_files(&app), 1);
    assert_eq!(raw(&admin, Method::GET, first["downloadUrl"].as_str().unwrap(), Vec::new()).await.0, StatusCode::NOT_FOUND);
    download(&admin, &second).await;
}

#[tokio::test]
async fn no_archive_is_started_while_the_disk_holds_no_more_than_the_room_kept_for_the_database() {
    let Hub { app, mut admin, free, .. } = hub().await;
    // The organization's attachment would leave less free than the 1000 bytes kept.
    free.store(1000 + WEB_FILE.len() as u64 - 1, Ordering::SeqCst);
    let (status, answer) = admin.send(Method::POST, "/api/org/export", Some(json!({}))).await;

    assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{answer}");
    assert_eq!(strings(&app, "SELECT state FROM org_export"), Vec::<String>::new());

    // With room for it, the archive is made.
    free.store(1000 + WEB_FILE.len() as u64, Ordering::SeqCst);
    export(&mut admin).await;
}

#[tokio::test]
async fn every_table_is_exported_or_left_out_once_and_no_exported_column_looks_like_a_secret() {
    let app = app_with(Arc::new(AtomicU64::new(UNKNOWN)));
    let tables = exports::tables(&app);

    // Every table of the database, but the internal ones of SQLite and of its search indexes.
    let virtual_tables = strings(&app, "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%'");
    let existing: BTreeSet<String> = strings(&app, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .into_iter()
        .filter(|name| !virtual_tables.iter().any(|index| name.starts_with(&format!("{index}_"))))
        .collect();

    let mut named = BTreeSet::new();
    for table in &tables {
        assert!(named.insert(table.table.to_string()), "{} is named twice", table.table);
    }
    assert_eq!(existing.difference(&named).collect::<Vec<_>>(), Vec::<&String>::new(), "tables neither exported nor left out");
    assert_eq!(named.difference(&existing).collect::<Vec<_>>(), Vec::<&String>::new(), "tables named that do not exist");

    for table in &tables {
        let Export::Rows(sql) = &table.export else { continue };
        let columns: Vec<String> = app
            .read(|connection| {
                let mut statement = connection.prepare(sql)?;
                let columns = statement.column_names().into_iter().map(String::from).collect();
                // The query runs, and takes the organization as its one parameter.
                assert_eq!(statement.parameter_count(), 1, "{}: {sql}", table.table);
                statement.query([1])?.next()?;

                Ok(columns)
            })
            .unwrap_or_else(|error| panic!("{}: {}", table.table, error.message));

        for column in columns {
            assert!(!exports::secret_looking(&column), "{}.{column} looks like a secret", table.table);
        }
    }

    for secret in ["password_hash", "token_hash", "secret_hash", "state_hash", "session_hash", "csrf", "nonce", "sealed", "join_code", "api_token", "client_secret"] {
        assert!(exports::secret_looking(secret), "{secret}");
    }
    for plain in ["input_tokens", "model_tokens", "hash", "body_digest", "session", "summary", "state"] {
        assert!(!exports::secret_looking(plain), "{plain}");
    }
}

#[tokio::test]
async fn an_archive_is_its_organizations_alone_when_both_ask() {
    let Hub { app, mut admin, mut olga, .. } = hub().await;

    let first = export(&mut admin).await;
    let second = export(&mut olga).await;
    let olgas = download(&olga, &second).await;

    assert_eq!(table(&olgas, "project").iter().map(|project| project["key"].as_str().unwrap()).collect::<Vec<_>>(), ["OTH"]);
    assert_eq!(holding(&olgas, b"Checkout fails"), Vec::<String>::new());
    assert_eq!(holding(&olgas, WEB_FILE), Vec::<String>::new());
    let path = table(&olgas, "attachment")[0]["archive_path"].as_str().unwrap().to_string();
    assert_eq!(olgas.get(&path).map(Vec::as_slice), Some(OTHER_FILE));
    // Each organization keeps its own newest archive.
    assert_eq!(strings(&app, "SELECT CAST(count(*) AS TEXT) FROM org_export"), ["2"]);
    assert_ne!(first["id"], second["id"]);
}

fn count(app: &App, sql: &str, org: Option<i64>) -> i64 {
    app.read(|connection| {
        Ok(match org {
            Some(org) => connection.query_row(sql, [org], |row| row.get(0))?,
            None => connection.query_row(sql, [], |row| row.get(0))?,
        })
    })
    .unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn id(app: &App, sql: &str) -> i64 {
    count(app, sql, None)
}

/// A row of the organization in every table that holds the organization's rows and that the
/// scene leaves empty, the modules' too: what `org`'s owner `user` has in project `project`, issue
/// `issue`, space `space` and page `page`. `tag` and `n` keep what must be unique apart.
fn fill(app: &App, org: i64, user: i64, tag: &str, n: i64) {
    let project = id(app, &format!("SELECT min(id) FROM project WHERE org_id = {org}"));
    let issue = id(app, &format!("SELECT min(id) FROM issue WHERE project_id = {project}"));
    let space = id(app, &format!("SELECT min(id) FROM wiki_space WHERE org_id = {org}"));
    let page = id(app, &format!("SELECT min(id) FROM wiki_page WHERE space_id = {space}"));
    let at = "'2026-01-01T00:00:00.000Z'";

    exec(
        app,
        &format!(
            "INSERT INTO org_former_member (org_id, user_id, left_at) VALUES ({org}, {user}, {at});
             INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES ({org}, {user}, 'https://login.example', 'subject-{tag}', {at});
             INSERT INTO org_join_request (org_id, user_id, created_at) VALUES ({org}, {user}, {at});
             INSERT INTO org_setting (org_id, key, value) VALUES ({org}, 'test:{tag}', '\"x\"');
             INSERT INTO invitation (org_id, user_id, token_hash, email, sent_at, expires_at) VALUES ({org}, {user}, 'digest-{tag}', 'x@{tag}.example', {at}, {at});
             INSERT INTO invitation_project (org_id, user_id, project_id, role) VALUES ({org}, {user}, {project}, 'member');
             INSERT INTO atlassian_connection (org_id, state, connected_at) VALUES ({org}, 'connected', {at});
             INSERT OR IGNORE INTO project_member (project_id, user_id, role) VALUES ({project}, {user}, 'admin');
             INSERT INTO project_module_off (project_id, module_id) VALUES ({project}, 'timeline');
             INSERT INTO project_example (project_id, kind, item_id) VALUES ({project}, 'issue', {issue});
             INSERT INTO transition (project_id, to_status_id, name) SELECT {project}, min(id), 'go' FROM status WHERE project_id = {project};
             INSERT INTO component (project_id, name) VALUES ({project}, 'Part {tag}');
             INSERT INTO version (project_id, name) VALUES ({project}, 'v-{tag}');
             INSERT INTO sprint (project_id, name) VALUES ({project}, 'Sprint {tag}');
             INSERT INTO scheduled_task (project_id, kind, name, slot, run_as, created_at) VALUES ({project}, 'k', 'n', 'morning', {user}, {at});
             INSERT INTO schedule_slot_run (project_id, slot, ran_for, ran_at) VALUES ({project}, 'morning', '2026-01-01', {at});
             INSERT INTO issue_label (issue_id, label) VALUES ({issue}, 'label-{tag}');
             INSERT INTO issue_component (issue_id, component_id) SELECT {issue}, id FROM component WHERE project_id = {project};
             INSERT INTO issue_link (source_id, target_id, type, created_at) VALUES ({issue}, {issue}, 'relates', {at});
             INSERT INTO comment (issue_id, author_id, body, created_at, updated_at) VALUES ({issue}, {user}, 'c', {at}, {at});
             INSERT OR IGNORE INTO watcher (issue_id, user_id) VALUES ({issue}, {user});
             INSERT INTO change (issue_id, actor_id, field, created_at) VALUES ({issue}, {user}, 'summary', {at});
             INSERT INTO issue_triage (issue_id, decision, decided_at, decided_by) VALUES ({issue}, 'accepted', {at}, {user});
             INSERT INTO customer_request (issue_id, customer, source, created_at) VALUES ({issue}, 'Example', 'ticket', {at});
             INSERT INTO response_pause (issue_id, started_at) VALUES ({issue}, {at});
             INSERT INTO project_plan (project_id, opens, closes, holidays) VALUES ({project}, 9, 17, '[]');
             INSERT INTO initiative_update (org_id, owner_id, name, projects, health, summary, created_at, next_at)
                VALUES ({org}, {user}, 'Launch', '[{project}]', 'green', 'On track', {at}, {at});
             INSERT INTO time_period (project_id,user_id,week,state,changed_at,changed_by) VALUES ({project},{user},'2027-01-04','submitted',{at},{user});
             INSERT INTO worklog (issue_id, user_id, minutes, started_at) VALUES ({issue}, {user}, 5, {at});
             INSERT INTO filter (owner_id, name, query, created_at, org_id, shared) VALUES ({user}, 'f', 'q', {at}, {org}, 1);
             INSERT INTO org_audit (org_id, at, kind) VALUES ({org}, {at}, 'test');
             INSERT INTO notification (user_id, kind, issue_id, text, created_at, org_id) VALUES ({user}, 'k', {issue}, 't', {at}, {org});
             INSERT INTO link (from_kind, from_id, to_kind, to_id, relation, created_at) VALUES ('thing', '{tag}', 'issue', '{issue}', 'r', {at});
             INSERT INTO link (from_kind, from_id, to_kind, to_id, relation, created_at) VALUES ('page', '{page}', 'page', '{page}', 'r', {at});

             INSERT INTO agent_run (issue_id, project_id, kind, requested_by, created_at) VALUES ({issue}, {project}, 'implement', {user}, {at});
             INSERT INTO agent_run_event (run_id, kind, text, at) SELECT id, 'k', 't', {at} FROM agent_run WHERE project_id = {project};
             INSERT INTO agent_proposal (run_id, kind, payload, created_at) SELECT id, 'k', '{{}}', {at} FROM agent_run WHERE project_id = {project};
             INSERT INTO agent_run_changes (run_id, body, updated_at) SELECT id, 'b', {at} FROM agent_run WHERE project_id = {project};
             INSERT INTO agent_runner (org_id, id, name, user_id, kinds, last_seen_at) VALUES ({org}, 'runner-{tag}', 'r', {user}, '[]', {at});

             INSERT INTO gh_repo (project_id, owner, name, created_at) VALUES ({project}, 'acme', 'repo-{tag}', {at});
             INSERT INTO gh_pr (repo_id, number, title, state, head_ref, base_ref, url, updated_at) SELECT id, 1, 't', 'open', 'h', 'main', 'u', {at} FROM gh_repo WHERE project_id = {project};
             INSERT INTO gh_branch (repo_id, name, url, updated_at) SELECT id, 'b', 'u', {at} FROM gh_repo WHERE project_id = {project};
             INSERT INTO gh_commit (repo_id, sha, message, url, committed_at) SELECT id, 'sha', 'm', 'u', {at} FROM gh_repo WHERE project_id = {project};
             INSERT INTO gh_ref (issue_id, kind, ref_id) VALUES ({issue}, 'pr', 1);
             INSERT INTO gh_drift (issue_id, kind) VALUES ({issue}, 'k');
             INSERT INTO gh_rule (project_id, trigger, status_id) SELECT {project}, 'merged', min(id) FROM status WHERE project_id = {project};
             INSERT INTO gh_delivery (delivery_id, event, received_at, outcome, org_id) VALUES ('d-{tag}', 'push', {at}, 'ok', {org});
             INSERT INTO gh_installation (id, account_login, account_type, claimed_by, created_at, updated_at, org_id) VALUES ({n}, 'acct-{tag}', 'Organization', {user}, {at}, {at}, {org});
             INSERT INTO gh_installation_repo (installation_id, github_id, owner, name) VALUES ({n}, {n}, 'acme', 'r');
             INSERT INTO gh_unfinished_installation (installation_id, org_id, started_at) VALUES ({n}, {org}, {at});
             INSERT INTO gl_connection (org_id, base_url, connected_at) VALUES ({org}, 'https://gitlab.example', {at});
             INSERT INTO gl_project (repo_id, org_id, remote_id) SELECT id, {org}, 7 FROM gh_repo WHERE project_id = {project};
             INSERT INTO gl_left (repo_id, kind, name) SELECT id, 'pr', '7' FROM gh_repo WHERE project_id = {project};

             INSERT INTO org_sso (org_id, issuer, client_id, updated_at) VALUES ({org}, 'https://login.example', 'c', {at});
             INSERT INTO org_domain (org_id, domain, proof_token) VALUES ({org}, 'acme.example', 'p');

             INSERT INTO jira_project (project_id, remote_key) VALUES ({project}, 'R{tag}');
             INSERT INTO jira_issue (issue_id, remote_id, remote_key, imported_at) VALUES ({issue}, '1', 'R-1', {at});
             INSERT INTO jira_item (issue_id, kind, remote_id, local_id) VALUES ({issue}, 'comment', '1', 0);
             INSERT INTO jira_sprint (project_id, remote_id, sprint_id) SELECT {project}, '1', min(id) FROM sprint WHERE project_id = {project};
             INSERT INTO jira_version (project_id, remote_id, version_id, snapshot) SELECT {project}, '1', min(id), '{{}}' FROM version WHERE project_id = {project};
             INSERT INTO jira_component (project_id, remote_id, component_id, snapshot) SELECT {project}, '1', min(id), '{{}}' FROM component WHERE project_id = {project};
             INSERT INTO jira_creation (reference, project_id, created_at) VALUES ('ref-{tag}', {project}, {at});
             INSERT INTO jira_problem (project_id, issue_id, subject, reason, since) VALUES ({project}, {issue}, 's', 'r', {at});
             INSERT INTO jira_deleted (project_id, remote_key) VALUES ({project}, 'R-9');
             INSERT INTO jira_pending (project_id, remote_key, reason, since) VALUES ({project}, 'R-2', 'r', {at});
             INSERT INTO jira_dirty (issue_id, since) VALUES ({issue}, {at});
             INSERT INTO jira_conflict (issue_id, field, local, remote, since) VALUES ({issue}, 'f', 'l', 'r', {at});
             INSERT INTO jira_pushed_change (issue_id, history_id) VALUES ({issue}, 1);
             INSERT INTO jira_link (source_id, target_id, type) VALUES ({issue}, {issue}, 't');
             INSERT INTO jira_local (kind, local_id) VALUES ('issue', {issue});
             INSERT INTO jira_local (kind, local_id) SELECT 'comment', id FROM comment WHERE issue_id = {issue};
             INSERT INTO jira_local (kind, local_id) SELECT 'worklog', id FROM worklog WHERE issue_id = {issue};
             INSERT INTO jira_local (kind, local_id) SELECT 'attachment', id FROM attachment WHERE issue_id = {issue};
             INSERT INTO jira_local (kind, local_id) SELECT 'link', id FROM issue_link WHERE source_id = {issue};
             INSERT INTO jira_local (kind, local_id) SELECT 'version', id FROM version WHERE project_id = {project};
             INSERT INTO jira_local (kind, local_id) SELECT 'component', id FROM component WHERE project_id = {project};
             INSERT INTO jira_local (kind, local_id) SELECT 'sprint', id FROM sprint WHERE project_id = {project};
             INSERT INTO jira_user (org_id, account, user_id) VALUES ({org}, 'acc-{tag}', {user});
             INSERT INTO jira_job (kind, project_key, created_at, org_id) VALUES ('import', 'K', {at}, {org});
             INSERT INTO jira_upload (filename, content, created_at, org_id) VALUES ('f.csv', 'c', {at}, {org});
             INSERT INTO jira_webhook (org_id, cloud_id, registered_by, registered_at) VALUES ({org}, 'cloud-{tag}', {user}, {at});

             INSERT INTO wiki_detached (space_id, source_id, page_id) VALUES ({space}, 'src-{tag}', {page});
             INSERT INTO wiki_deleted (space_id, source_id, title, deleted_at) VALUES ({space}, 'gone-{tag}', 'Gone', {at});
             INSERT INTO confluence_import (space_id, last_run_at, last_report) VALUES ({space}, {at}, '{{}}');
             INSERT INTO confluence_locked (page_id, hash, storage) VALUES ({page}, 'h', 's');
             INSERT INTO confluence_push (page_id, state, reason, base_version, local_body, since) VALUES ({page}, 'conflict', 'r', 1, 'b', {at});
             INSERT INTO confluence_create (page_id, since) VALUES ({page}, {at});
             INSERT INTO timeline_span (issue_id, start_date) VALUES ({issue}, '2026-01-01');
             INSERT INTO automation_rule (project_id, name, trigger, actions, run_as, seen_event, created_at, updated_at)
                 VALUES ({project}, 'Rule {tag}', 'issueCreated', '[{{\"kind\":\"unassign\"}}]', {user}, 0, {at}, {at});
             INSERT INTO automation_run (rule_id, issue_id, event_id, at, state) SELECT id, {issue}, 1, {at}, 'done' FROM automation_rule WHERE project_id = {project};

             INSERT INTO fields_field (project_id, key, name, type, position) VALUES ({project}, 'severity', 'Severity', 'select', 0);
             INSERT INTO fields_option (field_id, name, position) SELECT id, 'High', 0 FROM fields_field WHERE project_id = {project};
             INSERT INTO fields_value (issue_id, field_id, option_id) SELECT {issue}, o.field_id, o.id FROM fields_option o JOIN fields_field f ON f.id = o.field_id WHERE f.project_id = {project};

             INSERT INTO e2e_run (project_id, format, status, started_at, created_at) VALUES ({project}, 'json', 'passed', {at}, {at});
             INSERT INTO e2e_test (project_id, file, title, created_at) VALUES ({project}, 'a.spec', 't', {at});
             INSERT INTO e2e_result (run_id, test_id, status) SELECT r.id, t.id, 'passed' FROM e2e_run r, e2e_test t WHERE r.project_id = {project} AND t.project_id = {project};
             INSERT INTO e2e_unlinked (test_id, issue_id) SELECT id, {issue} FROM e2e_test WHERE project_id = {project};
             INSERT OR IGNORE INTO e2e_settings (project_id, git_ref, directory, install_command, run_args, video, trace, timeout_minutes, updated_at)
                 VALUES ({project}, 'main', '', '', '', 'on', 'on', 30, {at});
             INSERT INTO e2e_former_account_secret (project_id, name) VALUES ({project}, 'OLD_USER');
             INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at) VALUES ({project}, 'done', 'acme/r', 'main', 'on', 'on', {user}, {at});
             INSERT INTO e2e_job_log (job_id, seq, text) SELECT id, 1, 'log' FROM e2e_job WHERE project_id = {project};
             INSERT INTO e2e_scenario (job_id, position, kind, step, file, title, code) SELECT id, 0, 'regression', 1, 'tests/x.e2e.ts', 't', 'test' FROM e2e_job WHERE project_id = {project};
             INSERT INTO e2e_job_file (job_id, path, code) SELECT id, 'tests/scenario.e2e.ts', 'test' FROM e2e_job WHERE project_id = {project};
             INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) SELECT id, 'shot.png', 'screenshot', 3, 'x', {at} FROM e2e_run WHERE project_id = {project};
             INSERT INTO e2e_artifact_removed (run_id, path, removed_at) SELECT id, 'old.webm', {at} FROM e2e_run WHERE project_id = {project};
             INSERT INTO e2e_finding_issue (run_id, finding_key, issue_id, created_by, created_at) SELECT id, 'finding-1', {issue}, {user}, {at} FROM e2e_run WHERE project_id = {project};
             INSERT INTO e2e_catalog (project_id, commit_sha, directory, git_ref, tests, listed_at) VALUES ({project}, 'sha', '', 'main', '[]', {at});
             INSERT INTO e2e_library_step (project_id, kind, title, instruction, created_at, updated_at) VALUES ({project}, 'act', 't', 'i', {at}, {at});
             INSERT INTO e2e_library_step_revision (step_id, version, kind, title, instruction, created_at) SELECT id, 1, 'act', 't', 'i', {at} FROM e2e_library_step WHERE project_id = {project};
             INSERT INTO e2e_library_scenario (project_id, name, created_at, updated_at) VALUES ({project}, 's', {at}, {at});
             INSERT INTO e2e_library_scenario_step (scenario_id, position, step_id)
                 SELECT (SELECT min(id) FROM e2e_library_scenario WHERE project_id = {project}), 1, (SELECT min(id) FROM e2e_library_step WHERE project_id = {project});
             INSERT INTO e2e_library_scenario_run (job_id, scenario_id)
                 SELECT (SELECT min(id) FROM e2e_job WHERE project_id = {project}), (SELECT min(id) FROM e2e_library_scenario WHERE project_id = {project});
             INSERT INTO e2e_library_run_step (job_id, position, step_id, step_version, title)
                 SELECT (SELECT min(id) FROM e2e_job WHERE project_id = {project}), 1, (SELECT min(id) FROM e2e_library_step WHERE project_id = {project}), 1, 't';
             INSERT INTO e2e_test_file (project_id, name, mime, size, sha256, stored, created_at) VALUES ({project}, 'invoice.pdf', 'application/pdf', 3, 'abc', 'stored-{tag}', {at});
             INSERT INTO e2e_job_test_file (job_id, file_id, name, size, sha256)
                 SELECT (SELECT min(id) FROM e2e_job WHERE project_id = {project}), id, name, size, sha256 FROM e2e_test_file WHERE project_id = {project};
             INSERT INTO e2e_scenario_run_check (job_id, expected_file_id, expected_name, expected_sha256, expected_stored, download_position)
                 SELECT (SELECT min(id) FROM e2e_job WHERE project_id = {project}), id, name, sha256, stored, 1 FROM e2e_test_file WHERE project_id = {project};
             INSERT INTO e2e_project_limit (project_id, quota_bytes) VALUES ({project}, 1000);
             INSERT INTO e2e_runner (org_id, id, user_id, name, last_seen_at) VALUES ({org}, 'runner-{tag}', {user}, 'r', {at});"
        ),
    );
}

/// Rows of no organization, as an instance has them: a GitHub installation nobody has claimed,
/// a repository it reaches and a delivery of it, and a person in no organization. Answers how
/// many it added to each table.
fn fill_orgless(app: &App) -> BTreeMap<&'static str, i64> {
    let at = "'2026-01-01T00:00:00.000Z'";

    exec(
        app,
        &format!(
            "INSERT INTO gh_installation (id, account_login, account_type, created_at, updated_at) VALUES (9999, 'nobodys', 'Organization', {at}, {at});
             INSERT INTO gh_installation_repo (installation_id, github_id, owner, name) VALUES (9999, 9999, 'nobody', 'r');
             INSERT INTO gh_delivery (delivery_id, event, received_at, outcome, installation_id) VALUES ('d-nobody', 'push', {at}, 'ok', 9999);
             INSERT INTO user (email, name, color, created_at) VALUES ('nobody@nowhere.example', 'Nobody', '#000000', {at});"
        ),
    );

    BTreeMap::from([("gh_installation", 1), ("gh_installation_repo", 1), ("gh_delivery", 1), ("user", 1)])
}

#[tokio::test]
async fn every_query_selects_all_of_its_organizations_rows_and_none_of_another() {
    // Both organizations have a row in every table that holds an organization's rows.
    let Hub { app, mut admin, mut olga, .. } = hub().await;
    // An issue of organization 1 and a page of organization 2 with the same id: a link to that
    // page is organization 2's alone, which only the kind of its end tells.
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Second issue" })).await;
    olga.post("/api/m/wiki/spaces/SEC/pages", json!({ "title": "Second page", "body": "b" })).await;
    let issue = id(&app, "SELECT id FROM issue WHERE summary = 'Second issue'");
    let page = id(&app, "SELECT id FROM wiki_page WHERE title = 'Second page'");
    assert_eq!(issue, page, "the ids collide across the organizations");
    exec(&app, &format!("INSERT INTO link (from_kind, from_id, to_kind, to_id, relation, created_at) VALUES ('page', '{page}', 'page', '{page}', 'r', '2026-01-01T00:00:00.000Z')"));
    let olga = id(&app, "SELECT id FROM user WHERE email = 'olga@other.example'");
    fill(&app, 1, 1, "one", 9001);
    fill(&app, 2, olga, "two", 9002);
    // And rows of neither, which no organization's archive may take.
    let orgless = fill_orgless(&app);

    for table in exports::tables(&app) {
        let Export::Rows(sql) = &table.export else { continue };
        let name = table.table;
        let total = count(&app, &format!("SELECT count(*) FROM {name}"), None) - orgless.get(name).copied().unwrap_or(0);
        let selected = format!("SELECT count(*) FROM ({sql})");
        let (first, second) = (count(&app, &selected, Some(1)), count(&app, &selected, Some(2)));

        assert!(first > 0 && second > 0, "{name}: each organization has rows ({first}, {second})");
        assert_eq!(count(&app, &selected, Some(999)), 0, "{name} selects rows of an organization that has none");
        // Every row but those of no organization is one organization's: a query that took
        // another's or nobody's, or left out its own, would not add up.
        assert_eq!(first + second, total, "{name}: organization 1 has {first}, organization 2 {second}, of {total} that are an organization's");
    }
}

#[tokio::test]
async fn the_test_files_of_its_projects_are_in_the_archive_with_their_bytes() {
    let Hub { app, mut admin, .. } = hub().await;
    let web = id(&app, "SELECT id FROM project WHERE key = 'WEB'");
    let oth = id(&app, "SELECT id FROM project WHERE key = 'OTH'");

    for (project, name, stored, bytes) in [(web, "faktura łódź.pdf", "webstored0001", b"WEB-INVOICE-BYTES".as_slice()), (oth, "merger.pdf", "othstored0001", b"OTHER-COMPANY-FILE".as_slice())] {
        let folder = app.config.data_dir.join("e2e-test-files").join(project.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(stored), bytes).unwrap();
        app.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO e2e_test_file (project_id, name, mime, size, sha256, stored, created_at) VALUES (?1, ?2, 'application/pdf', ?3, 'x', ?4, '2026-01-01T00:00:00.000Z')",
                    (project, name, bytes.len() as i64, stored),
                )?;
                Ok(())
            })
            .unwrap();
    }

    // A scenario expects the file as its result, and a run of it was checked against it (TEAM-89).
    exec(
        &app,
        &format!(
            "INSERT INTO e2e_library_scenario (project_id, name, created_at, updated_at, expected_file_id) SELECT {web}, 'Invoice', '2026-01-01', '2026-01-01', id FROM e2e_test_file WHERE project_id = {web};
             INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind) SELECT {web}, 'succeeded', '', '', 'on', 'on', min(id), '2026-01-01', 'scenario-run' FROM user;
             INSERT INTO e2e_scenario_run_check (job_id, expected_file_id, expected_name, expected_sha256, expected_stored, download_position, outcome, differences)
                 SELECT (SELECT max(id) FROM e2e_job), id, name, sha256, stored, 2, 'differs', '[\"pages: 2 instead of 3\"]' FROM e2e_test_file WHERE project_id = {web};"
        ),
    );

    let export = export(&mut admin).await;
    let entries = download(&admin, &export).await;

    // The scenario names the file it expects, and the check of the run names it, by its row and its
    // name then: where the server keeps its bytes is not said there either.
    let expecting = table(&entries, "e2e_library_scenario");
    let file_id = table(&entries, "e2e_test_file")[0]["id"].clone();
    assert!(expecting.iter().any(|scenario| scenario["expected_file_id"] == file_id), "{expecting:?}");
    let checks = table(&entries, "e2e_scenario_run_check");
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!((checks[0]["expected_name"].as_str(), checks[0]["outcome"].as_str(), checks[0]["download_position"].as_i64()), (Some("faktura łódź.pdf"), Some("differs"), Some(2)));
    assert!(checks[0].get("expected_stored").is_none(), "{}", checks[0]);
    assert_eq!(holding(&entries, b"webstored0001"), Vec::<String>::new(), "the name the bytes are stored under is in no entry");

    // The file's bytes are there, where its row says; where the server keeps them is not said.
    let files = table(&entries, "e2e_test_file");
    assert_eq!(files.len(), 1);
    let path = files[0]["archive_path"].as_str().expect("where the file is in the archive");
    assert_eq!(path, format!("files/e2e-test-files/{}/faktura łódź.pdf", files[0]["id"]));
    assert_eq!(entries.get(path).map(Vec::as_slice), Some(b"WEB-INVOICE-BYTES".as_slice()));
    assert!(files[0].get("stored").is_none(), "{}", files[0]);
    let manifest: Value = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    assert_eq!((manifest["files"]["attachments"].clone(), manifest["files"]["moduleFiles"].clone()), (json!(1), json!(1)), "{manifest}");
    // Nothing of the other organization's.
    assert_eq!(holding(&entries, b"OTHER-COMPANY-FILE"), Vec::<String>::new());
    assert_eq!(holding(&entries, b"merger.pdf"), Vec::<String>::new());
}

#[tokio::test]
async fn no_archive_is_started_while_the_disk_has_no_room_for_its_test_files_too() {
    let Hub { app, mut admin, free, .. } = hub().await;
    let web = id(&app, "SELECT id FROM project WHERE key = 'WEB'");
    let bytes = vec![b'x'; 5000];
    let folder = app.config.data_dir.join("e2e-test-files").join(web.to_string());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("bigstored0001"), &bytes).unwrap();
    exec(&app, &format!("INSERT INTO e2e_test_file (project_id, name, mime, size, sha256, stored, created_at) VALUES ({web}, 'fixtures.bin', 'application/octet-stream', {}, 'x', 'bigstored0001', '2026-01-01T00:00:00.000Z')", bytes.len()));
    // Room for the attachment, but not for the test file the archive copies as well.
    let needed = 1000 + (WEB_FILE.len() + bytes.len()) as u64;
    free.store(needed - 1, Ordering::SeqCst);
    let (status, answer) = admin.send(Method::POST, "/api/org/export", Some(json!({}))).await;

    assert_eq!(status, StatusCode::INSUFFICIENT_STORAGE, "{answer}");
    assert_eq!(strings(&app, "SELECT state FROM org_export"), Vec::<String>::new());

    free.store(needed, Ordering::SeqCst);
    export(&mut admin).await;
}

#[tokio::test]
async fn an_attachment_with_an_odd_name_is_where_its_row_says() {
    let Hub { app, mut admin, .. } = hub().await;
    let directory = app.config.attachments_dir();

    for (index, name) in ["../escape\\name.txt", "..", "a/b/c.txt", " . "].iter().enumerate() {
        let stored = format!("odd-{index}");
        std::fs::write(directory.join(&stored), format!("odd file {index}")).unwrap();
        app.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO attachment (issue_id, filename, mime, size, path, uploader_id, created_at)
                     SELECT id, ?1, 'text/plain', 10, ?2, 1, '2026-01-01T00:00:00.000Z' FROM issue WHERE key = 'WEB-1'",
                    (name, &stored),
                )?;
                Ok(())
            })
            .unwrap();
    }

    let export = export(&mut admin).await;
    let entries = download(&admin, &export).await;
    let attachments = table(&entries, "attachment");
    assert_eq!(attachments.len(), 5);

    for attachment in attachments {
        let path = attachment["archive_path"].as_str().unwrap();
        assert!(entries.contains_key(path), "{path} is in the archive: {:?}", entries.keys().collect::<Vec<_>>());
        assert!(!path.trim_start_matches("files/attachments/").split('/').skip(1).any(|part| part.is_empty() || part.chars().all(|c| c == '.')), "{path}");
        assert_eq!(path.matches('/').count(), 3, "{path} has no folders of its own");
    }
}

#[tokio::test]
async fn an_archive_that_cannot_be_made_fails_and_the_next_one_is_made() {
    let Hub { app, mut admin, .. } = hub().await;
    // Where the archives go is taken by a file.
    let exports_dir = app.config.data_dir.join("exports");
    std::fs::write(&exports_dir, b"in the way").unwrap();

    admin.post("/api/org/export", json!({})).await;
    let failed = finished(&mut admin).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(failed["downloadUrl"], Value::Null);
    assert_eq!(strings(&app, "SELECT state FROM org_export"), ["failed"]);

    std::fs::remove_file(&exports_dir).unwrap();

    // It fails again after it has begun to write: an attachment cannot be read.
    let stored = strings(&app, "SELECT path FROM attachment WHERE issue_id = (SELECT id FROM issue WHERE key = 'WEB-1')")[0].clone();
    let attachment = app.config.attachments_dir().join(&stored);
    let kept = std::fs::read(&attachment).unwrap();
    std::fs::remove_file(&attachment).unwrap();
    std::fs::create_dir(&attachment).unwrap();
    admin.post("/api/org/export", json!({})).await;
    assert_eq!(finished(&mut admin).await["state"], "failed");
    assert_eq!(export_files(&app), 0, "nothing unfinished is left behind");

    std::fs::remove_dir(&attachment).unwrap();
    std::fs::write(&attachment, kept).unwrap();
    export(&mut admin).await;
    assert_eq!(export_files(&app), 1, "nothing unfinished is left beside the archive");
}

#[tokio::test]
async fn an_archive_whose_making_fails_after_it_was_written_is_failed_and_leaves_no_file() {
    let Hub { app, mut admin, .. } = hub().await;
    // Recording it as ready fails, as a write to a full disk would; recording that it failed works.
    exec(&app, "CREATE TRIGGER refuse_ready BEFORE UPDATE ON org_export WHEN NEW.state = 'ready' BEGIN SELECT RAISE(ABORT, 'disk full'); END;");

    admin.post("/api/org/export", json!({})).await;
    let failed = finished(&mut admin).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(export_files(&app), 0, "neither the archive nor its unfinished file is left");

    // Another may be asked for at once.
    exec(&app, "DROP TRIGGER refuse_ready");
    export(&mut admin).await;
}

#[tokio::test]
async fn the_cleanup_gives_up_an_archive_still_being_made_after_a_day() {
    let Hub { app, mut admin, .. } = hub().await;
    let day_ago = (Utc::now() - Duration::hours(25)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    exec(&app, &format!("INSERT INTO org_export (org_id, state, requested_by, created_at, file) VALUES (1, 'running', 1, '{day_ago}', '1/stuck.zip')"));
    assert_eq!(admin.send(Method::POST, "/api/org/export", Some(json!({}))).await.0, StatusCode::CONFLICT);

    retention::clean(&app, Utc::now()).unwrap();

    assert_eq!(admin.get("/api/org/export").await["state"], "failed");
    export(&mut admin).await;
}

#[tokio::test]
async fn the_cleanup_removes_stray_files_and_old_failed_archives_but_not_one_being_made() {
    let Hub { app, mut admin, .. } = hub().await;
    let ago = |days: i64| (Utc::now() - Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let folder = app.config.data_dir.join("exports/1");
    std::fs::create_dir_all(&folder).unwrap();
    exec(
        &app,
        &format!(
            "INSERT INTO org_export (org_id, state, created_at, file) VALUES (1, 'failed', '{}', '1/old-failed.zip');
             INSERT INTO org_export (org_id, state, created_at, file) VALUES (1, 'failed', '{}', '1/young-failed.zip');
             INSERT INTO org_export (org_id, state, created_at, file) VALUES (1, 'running', '{}', '1/making.zip');",
            ago(8),
            ago(6),
            ago(0),
        ),
    );
    std::fs::write(folder.join("making.zip.part"), b"being written").unwrap();
    std::fs::write(folder.join("orphan.zip"), b"what a crash left").unwrap();

    let report = retention::clean(&app, Utc::now()).unwrap();

    let removed = report.iter().find(|(org, _)| *org == Some(1)).map(|(_, removed)| removed.clone()).unwrap_or_default();
    assert!(removed.iter().any(|entry| entry.what == "exports" && entry.rows == 1 && entry.files == 1), "{removed:?}");
    assert!(!folder.join("orphan.zip").exists(), "a file no archive names goes");
    assert!(folder.join("making.zip.part").exists(), "the one being made keeps what it is writing");
    assert_eq!(strings(&app, "SELECT file FROM org_export ORDER BY id"), ["1/young-failed.zip", "1/making.zip"], "a failed archive goes after seven days");
    assert_eq!(admin.get("/api/org/export").await["state"], "running");
}

#[tokio::test]
async fn the_download_is_not_compressed_again_and_can_be_resumed() {
    let Hub { mut admin, .. } = hub().await;
    let export = export(&mut admin).await;
    let url = export["downloadUrl"].as_str().unwrap();
    let size = export["sizeBytes"].as_i64().unwrap();

    let (status, headers, body) = raw_with(&admin, Method::GET, url, Vec::new(), &[("accept-encoding", "gzip")]).await;

    assert_eq!(status, StatusCode::OK);
    let header = |name: &str| headers.get(name).map(|value| value.to_str().unwrap().to_string());
    assert_eq!(header("content-encoding"), None);
    assert_eq!(header("content-length"), Some(size.to_string()));
    assert_eq!(header("accept-ranges").as_deref(), Some("bytes"));
    assert_eq!(header("content-type").as_deref(), Some("application/zip"));
    assert_eq!(header("cache-control").as_deref(), Some("private, no-store"));
    assert_eq!(header("x-content-type-options").as_deref(), Some("nosniff"));
    assert!(header("content-disposition").unwrap().starts_with("attachment; filename=\"team-hub-organization-1-"), "{headers:?}");
    assert_eq!(body.len() as i64, size);

    // A broken download goes on from where it stopped.
    let (status, headers, rest) = raw_with(&admin, Method::GET, url, Vec::new(), &[("accept-encoding", "gzip"), ("range", "bytes=10-")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{headers:?}");
    assert_eq!(rest, body[10..]);
}

#[tokio::test]
async fn an_earlier_archive_stays_downloadable_while_a_newer_one_is_made_and_after_it_failed() {
    let Hub { app, mut admin, .. } = hub().await;
    let first = export(&mut admin).await;
    assert_eq!(first["earlier"], Value::Null);

    // Asking for a newer one answers it with the earlier one beside it.
    let started = admin.post("/api/org/export", json!({})).await;
    assert_eq!(started["state"], "running", "{started}");
    assert_eq!(started["earlier"]["id"], first["id"], "{started}");
    let second = finished(&mut admin).await;
    assert_eq!(second["state"], "ready");
    assert_eq!(second["earlier"], Value::Null, "a newer ready archive replaces it");
    let first = second;

    // A newer one being made, as though its thread were at work.
    exec(&app, "INSERT INTO org_export (org_id, state, requested_by, created_at, file) VALUES (1, 'running', 1, '2026-01-01T00:00:00.000Z', '1/newer.zip')");
    let latest = admin.get("/api/org/export").await;
    assert_eq!(latest["state"], "running");
    assert_eq!(latest["earlier"]["id"], first["id"], "{latest}");
    assert_eq!(latest["earlier"]["downloadUrl"], first["downloadUrl"]);

    exports::recover(&app).unwrap();
    let latest = admin.get("/api/org/export").await;
    assert_eq!(latest["state"], "failed");
    assert_eq!(latest["earlier"]["id"], first["id"], "{latest}");
    download(&admin, &latest["earlier"]).await;

    // Once it has expired it is offered no more.
    exec(&app, &format!("UPDATE org_export SET expires_at = '2020-01-01T00:00:00.000Z' WHERE id = {}", first["id"]));
    assert_eq!(admin.get("/api/org/export").await["earlier"], Value::Null);
}

#[tokio::test]
async fn the_earlier_archive_offered_is_never_another_organizations() {
    let Hub { app, mut admin, mut olga, .. } = hub().await;
    // Organization 1 has a ready archive; organization 2 none, only one being made after it.
    export(&mut admin).await;
    exec(&app, "INSERT INTO org_export (org_id, state, requested_by, created_at, file) SELECT 2, 'running', id, '2026-01-01T00:00:00.000Z', '2/unfinished.zip' FROM user WHERE email = 'olga@other.example'");

    let latest = olga.get("/api/org/export").await;
    assert_eq!(latest["state"], "running");
    assert_eq!(latest["earlier"], Value::Null, "{latest}");

    exports::recover(&app).unwrap();
    let latest = olga.get("/api/org/export").await;
    assert_eq!(latest["state"], "failed");
    assert_eq!(latest["earlier"], Value::Null, "{latest}");
}

#[tokio::test]
async fn a_former_members_address_a_private_filter_and_anybodys_notifications_stay_out_of_the_archive() {
    let Hub { app, mut admin, mut olga, .. } = hub().await;
    // Fred works in organization 2, joins organization 1 through an invitation, as most people
    // do, and then is removed from it.
    let (mut fred_client, fred) = other_org(&app, &mut admin, "Fred Former", "fred@former.dev").await;
    exec(&app, &format!("UPDATE user SET email_proven = 1 WHERE id = {fred}"));
    admin.put("/api/admin/mail", json!({ "apiKey": "re_test_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    admin.post("/api/invitations", json!({ "name": "Fred Former", "email": "fred@former.dev", "language": "en" })).await;
    fred_client.post("/api/me/invitations/1/accept", json!({})).await;
    assert_eq!(strings(&app, &format!("SELECT CAST(org_id AS TEXT) FROM org_member WHERE user_id = {fred} ORDER BY org_id")), ["1", "2"]);
    admin.delete(&format!("/api/users/{fred}/membership")).await;
    assert_eq!(strings(&app, &format!("SELECT CAST(org_id AS TEXT) FROM org_former_member WHERE user_id = {fred}")), ["1"]);
    // A filter only its owner sees, one everybody sees, and a notification.
    exec(
        &app,
        "INSERT INTO filter (owner_id, name, query, created_at, org_id, shared) VALUES (1, 'my private filter', 'q', '2026-01-01T00:00:00.000Z', 1, 0);
         INSERT INTO filter (owner_id, name, query, created_at, org_id, shared) VALUES (1, 'our shared filter', 'q', '2026-01-01T00:00:00.000Z', 1, 1);
         INSERT INTO notification (user_id, kind, issue_id, text, created_at, org_id) SELECT 1, 'k', id, 'a note for one person', '2026-01-01T00:00:00.000Z', 1 FROM issue WHERE key = 'WEB-1';",
    );

    let first = export(&mut admin).await;
    let ones = download(&admin, &first).await;

    let people = table(&ones, "user");
    let former = people.iter().find(|person| person["id"] == fred).unwrap_or_else(|| panic!("the former member is in the archive: {people:?}"));
    assert_eq!(former["name"], "Fred Former");
    assert_eq!(former["email"], Value::Null);
    // His address is only where the audit log, which owners read, named the invitation they sent.
    assert_eq!(holding(&ones, b"fred@former.dev"), ["data/org_audit.json"], "a former member's address is in no other table");
    let naming: Vec<Value> = table(&ones, "org_audit").into_iter().filter(|entry| entry.to_string().contains("fred@former.dev")).collect();
    assert!(!naming.is_empty() && naming.iter().all(|entry| entry["target_type"] == "invitation" && entry["target_label"] == "Fred Former <fred@former.dev>"), "{naming:?}");
    assert_eq!(table(&ones, "filter").iter().map(|filter| filter["name"].as_str().unwrap()).collect::<Vec<_>>(), ["our shared filter"]);
    assert_eq!(holding(&ones, b"my private filter"), Vec::<String>::new());
    assert!(!ones.contains_key("data/notification.json"));
    assert_eq!(holding(&ones, b"a note for one person"), Vec::<String>::new());

    // Organization 2, which he still works in, has him with his address.
    let second = export(&mut olga).await;
    let twos = download(&olga, &second).await;
    let member = table(&twos, "user").into_iter().find(|person| person["id"] == fred).expect("a member of organization 2");
    assert_eq!(member["email"], "fred@former.dev");
}
