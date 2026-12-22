//! Each organization's files count against its storage quota, and the disk keeps room for the
//! database (TEAM-63). An upload past the quota is refused with 413 and leaves nothing behind;
//! nothing is deleted to make room. The operator raises or lowers a quota, and the default one of
//! every organization without its own, without a restart. With less free disk than the reserve,
//! every upload is refused with 507 while other writes go on. Deletions, including those that go
//! with an issue, a project, a run or the cleanup of old data, give the bytes back.

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{header, Method, Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use common::{other_org, Client};
use http_body_util::channel::Sender;
use http_body_util::{BodyExt, Channel};
use hub_app::config::FreeSpace;
use hub_app::db::query_one;
use hub_app::services::storage;
use hub_app::{App, Config};
use hub_mod_e2e::artifacts;
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);
/// What the stand-in disk answers when it cannot tell.
const UNKNOWN: u64 = u64::MAX;
const RESERVE: i64 = 1000;

/// The instance under test: every organization may keep `quota` bytes, the disk keeps `RESERVE`
/// bytes for the database, and `free` says how much the disk has free. Once asked, the disk has
/// `then` free, unless that is `UNKNOWN`: so a test makes the disk fill up while a file arrives.
struct Hub {
    app: App,
    admin: Client,
    olga: Client,
    free: Arc<AtomicU64>,
    then: Arc<AtomicU64>,
    web_run: i64,
    oth_run: i64,
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().unwrap()
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

/// What the running totals say organization `org` uses: its attachments and its test run files.
fn used(app: &App, org: i64) -> i64 {
    app.read(|connection| storage::used_bytes(connection, app, org)).unwrap()
}

fn files_in(directory: PathBuf) -> usize {
    std::fs::read_dir(directory).map(|files| files.flatten().count()).unwrap_or(0)
}

fn attachment_files(app: &App) -> usize {
    files_in(app.config.attachments_dir())
}

fn run_files(app: &App, run: i64) -> usize {
    files_in(app.config.data_dir.join("e2e-artifacts").join(run.to_string()))
}

fn test_run(app: &App, project_key: &str) -> i64 {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_run (project_id, format, status, started_at, created_at)
                 SELECT id, 'json', 'passed', '2027-01-01T00:00:00.000Z', '2027-01-01T00:00:00.000Z' FROM project WHERE key = ?1",
                [project_key],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .unwrap()
}

async fn hub(quota: i64) -> Hub {
    let directory = std::env::temp_dir().join(format!("team-hub-storage-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let free = Arc::new(AtomicU64::new(UNKNOWN));
    let then = Arc::new(AtomicU64::new(UNKNOWN));
    let (now, next) = (free.clone(), then.clone());
    let config = Config {
        org_quota_bytes: quota,
        disk_reserve_bytes: RESERVE,
        free_space: FreeSpace::new(move |_| {
            let answer = now.load(Ordering::SeqCst);

            if next.load(Ordering::SeqCst) != UNKNOWN {
                now.store(next.load(Ordering::SeqCst), Ordering::SeqCst);
            }

            Some(answer).filter(|free| *free != UNKNOWN)
        }),
        ..Config::for_tests(directory)
    };
    let app = App::new(config, modules()).expect("the test application starts");
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Search is slow" })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;
    let web_run = test_run(&app, "WEB");
    let oth_run = test_run(&app, "OTH");

    Hub { app, admin, olga, free, then, web_run, oth_run }
}

/// A request with a raw body, as the browser or a runner sends a file.
async fn raw(client: &Client, method: Method, path: &str, headers: &[(&str, String)], body: impl Into<Body>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);

    if let Some(cookie) = &client.cookie {
        request = request.header(header::COOKIE, cookie);
    }

    if let Some(csrf) = &client.csrf {
        request = request.header("x-csrf-token", csrf);
    }

    for (name, value) in headers {
        request = request.header(*name, value);
    }

    let response = client.router.clone().oneshot(request.body(body.into()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();

    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn attach(client: &Client, key: &str, size: usize) -> (StatusCode, Value) {
    let headers = [("content-type", "text/plain".to_string()), ("x-filename", "notes.txt".to_string())];

    raw(client, Method::POST, &format!("/api/issues/{key}/attachments"), &headers, vec![b'a'; size]).await
}

/// A file of a test run, as a runner sends it; with `declared`, the body says how long it is.
async fn artifact(client: &Client, run: i64, path: &str, size: usize, declared: bool) -> (StatusCode, Value) {
    let mut headers = vec![("content-type", "application/octet-stream".to_string())];

    if declared {
        headers.push(("content-length", size.to_string()));
    }

    raw(client, Method::PUT, &format!("/api/m/e2e/runs/{run}/artifacts?path={path}"), &headers, vec![b'v'; size]).await
}

/// A file of a test run whose body arrives while the test sends it: the server reads a chunk only
/// once it is sent, and the body ends when the sender is dropped. With `declared`, the request
/// says how long the body is.
fn streamed(client: &Client, run: i64, path: &str, declared: Option<usize>) -> (Sender<Bytes>, JoinHandle<(StatusCode, Value)>) {
    let (sender, body) = Channel::<Bytes>::new(1);
    let mut headers = vec![("content-type", "application/octet-stream".to_string())];

    if let Some(size) = declared {
        headers.push(("content-length", size.to_string()));
    }

    let (client, path) = (client.clone(), format!("/api/m/e2e/runs/{run}/artifacts?path={path}"));
    let answer = tokio::spawn(async move { raw(&client, Method::PUT, &path, &headers, Body::new(body)).await });

    (sender, answer)
}

/// The server's answer, which must come within a few seconds: the test would otherwise wait for a
/// body the server should not be waiting for.
async fn answered(answer: JoinHandle<(StatusCode, Value)>) -> (StatusCode, Value) {
    timeout(std::time::Duration::from_secs(10), answer).await.expect("the server answers without waiting for the rest of the body").unwrap()
}

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

#[tokio::test]
async fn an_upload_within_the_quota_is_taken_and_one_past_it_is_refused_leaving_nothing() {
    let hub = hub(100).await;
    let Hub { app, admin, .. } = &hub;

    let (status, answer) = attach(admin, "WEB-1", 60).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(used(app, 1), 60);
    assert_eq!(attachment_files(app), 1);

    // 60 + 50 is past 100: refused before a byte is written, and the total stays.
    let (status, answer) = attach(admin, "WEB-1", 50).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{answer}");
    assert_eq!(code(&answer), "storage_quota");
    assert!(answer["error"]["message"].as_str().unwrap().contains("storage quota"), "{answer}");
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 1);
    assert_eq!(attachment_files(app), 1);
    assert_eq!(used(app, 1), 60);

    // Up to the quota exactly still fits.
    assert_eq!(attach(admin, "WEB-2", 40).await.0, StatusCode::OK);
    assert_eq!(used(app, 1), 100);

    // A test run's file counts against the same quota: past it, refused before the body is read
    // when the runner says how long it is, and as soon as it is too long when it does not.
    let run = hub.web_run;
    let (status, answer) = artifact(admin, run, "a/video.webm", 10, true).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    let (status, answer) = artifact(admin, run, "a/video.webm", 10, false).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 0);
    assert_eq!(run_files(app, run), 0);
    assert_eq!(used(app, 1), 100);

    // The owner sees it on the organization's page.
    let mut owner = admin.clone();
    let mine = owner.get("/api/org/storage").await;
    assert_eq!((mine["usedBytes"].as_i64(), mine["quotaBytes"].as_i64(), mine["customQuota"].as_bool()), (Some(100), Some(100), Some(false)));
}

#[tokio::test]
async fn a_test_run_file_is_counted_and_one_past_the_quota_leaves_nothing_on_disk() {
    let hub = hub(100).await;
    let Hub { app, admin, web_run, .. } = &hub;

    let (status, answer) = artifact(admin, *web_run, "a/shot.png", 30, false).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(used(app, 1), 30);

    // The same path again replaces the file: only the new one counts, and it may use what the
    // old one gives back.
    let (status, answer) = artifact(admin, *web_run, "a/shot.png", 90, true).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(used(app, 1), 90);
    assert_eq!(run_files(app, *web_run), 1);

    // 90 + 20 is past 100, whether the body says its length or not; nothing stays on disk.
    for declared in [true, false] {
        let (status, answer) = artifact(admin, *web_run, "a/more.png", 20, declared).await;
        assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "declared {declared}: {answer}");
        assert_eq!(run_files(app, *web_run), 1);
        assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 1);
        assert_eq!(used(app, 1), 90);
    }
}

#[tokio::test]
async fn a_test_run_file_is_refused_before_more_of_it_is_read_than_the_quota_has_room_for() {
    let hub = hub(100).await;
    let Hub { app, admin, web_run, .. } = &hub;
    assert_eq!(attach(admin, "WEB-1", 90).await.0, StatusCode::OK);

    // Said to be longer than the room left: refused before a byte of the body is read.
    let (_sender, answer) = streamed(admin, *web_run, "a/declared.png", Some(11));
    let (status, answer) = answered(answer).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");

    // Not said: refused as soon as more has arrived than there is room for, though the body goes on.
    let (mut sender, answer) = streamed(admin, *web_run, "a/undeclared.png", None);
    sender.send_data(Bytes::from(vec![b'v'; 11])).await.unwrap();
    let (status, answer) = answered(answer).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    drop(sender);

    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 0);
    assert_eq!(run_files(app, *web_run), 0);
    assert_eq!(used(app, 1), 90);
}

#[tokio::test]
async fn a_test_run_file_is_refused_when_the_quota_filled_up_while_it_arrived() {
    let hub = hub(100).await;
    let Hub { app, admin, web_run, .. } = &hub;

    // The upload starts with the whole quota free, and its first chunk is read.
    let (mut sender, answer) = streamed(admin, *web_run, "a/race.png", None);
    sender.send_data(Bytes::from(vec![b'v'; 10])).await.unwrap();
    sender.send_data(Bytes::from(vec![b'v'; 10])).await.unwrap();

    // Meanwhile another upload takes most of it. The file, 20 bytes, fits the room the upload
    // started with, but no longer what is left: it is looked at again before it is recorded.
    assert_eq!(attach(admin, "WEB-1", 90).await.0, StatusCode::OK);
    drop(sender);
    let (status, answer) = answered(answer).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 0);
    assert_eq!(run_files(app, *web_run), 0);
    assert_eq!(used(app, 1), 90);
}

#[tokio::test]
async fn the_operator_raises_a_quota_and_the_upload_then_goes_through() {
    let hub = hub(100).await;
    let Hub { app, admin, olga, .. } = &hub;
    let (mut admin, mut olga) = (admin.clone(), olga.clone());

    assert_eq!(attach(&admin, "WEB-1", 80).await.0, StatusCode::OK);
    assert_eq!(attach(&admin, "WEB-1", 50).await.0, StatusCode::PAYLOAD_TOO_LARGE);

    // Only the operator sees every organization and sets a quota; an owner of another
    // organization does neither, nor for their own.
    assert_eq!(olga.refused(Method::GET, "/api/admin/orgs", None).await, StatusCode::FORBIDDEN);
    assert_eq!(olga.refused(Method::PUT, "/api/admin/orgs/2/quota", Some(json!({ "quotaBytes": 1_000_000 }))).await, StatusCode::FORBIDDEN);
    assert_eq!(olga.refused(Method::PUT, "/api/admin/orgs/1/quota", Some(json!({ "quotaBytes": 0 }))).await, StatusCode::FORBIDDEN);
    assert_eq!(admin.refused(Method::PUT, "/api/admin/orgs/1/quota", Some(json!({ "quotaBytes": -1 }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(admin.refused(Method::PUT, "/api/admin/orgs/99/quota", Some(json!({ "quotaBytes": 10 }))).await, StatusCode::NOT_FOUND);

    let raised = admin.put("/api/admin/orgs/1/quota", json!({ "quotaBytes": 200 })).await;
    assert_eq!((raised["quotaBytes"].as_i64(), raised["customQuota"].as_bool()), (Some(200), Some(true)));
    assert_eq!(attach(&admin, "WEB-1", 50).await.0, StatusCode::OK);
    assert_eq!(used(app, 1), 130);

    let instance = admin.get("/api/admin/orgs").await;
    assert_eq!(instance["defaultQuotaBytes"].as_i64(), Some(100));
    assert_eq!(instance["diskReserveBytes"].as_i64(), Some(RESERVE));
    let organizations = instance["organizations"].as_array().unwrap();
    let first = organizations.iter().find(|org| org["orgId"] == 1).unwrap();
    let second = organizations.iter().find(|org| org["orgId"] == 2).unwrap();
    assert_eq!((first["usedBytes"].as_i64(), first["quotaBytes"].as_i64(), first["customQuota"].as_bool()), (Some(130), Some(200), Some(true)));
    assert_eq!((second["usedBytes"].as_i64(), second["quotaBytes"].as_i64(), second["customQuota"].as_bool()), (Some(0), Some(100), Some(false)));

    // Seeing every organization gives the operator no way into one they are no member of.
    assert_eq!(admin.refused(Method::GET, "/api/projects/OTH", None).await, StatusCode::NOT_FOUND);

    // The default's own value, set, becomes the organization's own quota: a new default leaves it.
    let pinned = admin.put("/api/admin/orgs/2/quota", json!({ "quotaBytes": 100 })).await;
    assert_eq!((pinned["quotaBytes"].as_i64(), pinned["customQuota"].as_bool()), (Some(100), Some(true)));

    // Lowered below what it uses, it deletes nothing; uploads wait until enough is gone. Back to
    // the default with none.
    admin.put("/api/admin/orgs/1/quota", json!({ "quotaBytes": 10 })).await;
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 2);
    assert_eq!(attach(&admin, "WEB-2", 1).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    let reset = admin.put("/api/admin/orgs/1/quota", json!({ "quotaBytes": null })).await;
    assert_eq!((reset["quotaBytes"].as_i64(), reset["customQuota"].as_bool()), (Some(100), Some(false)));
}

#[tokio::test]
async fn a_new_default_quota_holds_from_the_next_upload_and_leaves_an_organizations_own_alone() {
    const MB: i64 = 1 << 20;
    let hub = hub(100).await;
    let Hub { app, admin, olga, web_run, .. } = &hub;
    let mut operator = admin.clone();
    operator.put("/api/admin/orgs/2/quota", json!({ "quotaBytes": 50 })).await;

    // Full under the environment's 100 bytes; raised, the same uploads go through.
    assert_eq!(attach(admin, "WEB-1", 101).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    operator.put("/api/admin/limits", json!({ "orgQuotaBytes": 200 * MB })).await;
    assert_eq!(attach(admin, "WEB-1", 101).await.0, StatusCode::OK);
    assert_eq!(artifact(admin, *web_run, "a/shot.png", 101, false).await.0, StatusCode::OK);
    assert_eq!(operator.get("/api/org/storage").await["quotaBytes"], 200 * MB);

    // The organization with a quota of its own keeps that one.
    assert_eq!(attach(olga, "OTH-1", 51).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    let instance = operator.get("/api/admin/orgs").await;
    assert_eq!(instance["defaultQuotaBytes"], 200 * MB);
    let quotas: Vec<_> = instance["organizations"].as_array().unwrap().iter().map(|org| (org["orgId"].clone(), org["quotaBytes"].clone(), org["customQuota"].clone())).collect();
    assert!(quotas.contains(&(json!(1), json!(200 * MB), json!(false))) && quotas.contains(&(json!(2), json!(50), json!(true))), "{instance}");

    // Lowered below what the organization uses, it deletes nothing: only new files are refused.
    exec(app, &format!("UPDATE org_storage SET attachment_bytes = {} WHERE org_id = 1", 150 * MB));
    assert_eq!(attach(admin, "WEB-1", 1).await.0, StatusCode::OK, "still within the default");
    operator.put("/api/admin/limits", json!({ "orgQuotaBytes": 100 * MB })).await;
    let (status, answer) = attach(admin, "WEB-1", 1).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    let (status, answer) = artifact(admin, *web_run, "a/more.png", 1, true).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    assert_eq!((count(app, "SELECT count(*) FROM attachment"), attachment_files(app), run_files(app, *web_run)), (2, 2, 1));

    // Given back, the default is the environment's again.
    operator.put("/api/admin/limits", json!({ "orgQuotaBytes": null })).await;
    assert_eq!(operator.get("/api/org/storage").await["quotaBytes"], 100);
}

#[tokio::test]
async fn another_organizations_usage_and_quota_are_its_own() {
    let hub = hub(100).await;
    let Hub { app, admin, olga, oth_run, .. } = &hub;

    assert_eq!(attach(admin, "WEB-1", 90).await.0, StatusCode::OK);

    // Organization 1 is nearly full; organization 2 still has all of its quota.
    assert_eq!(attach(olga, "OTH-1", 70).await.0, StatusCode::OK);
    assert_eq!(artifact(olga, *oth_run, "a/shot.png", 30, true).await.0, StatusCode::OK);
    assert_eq!((used(app, 1), used(app, 2)), (90, 100));
    assert_eq!(attach(olga, "OTH-1", 1).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(attach(admin, "WEB-1", 10).await.0, StatusCode::OK);

    // A quota of one organization's leaves the other's alone.
    let mut operator = admin.clone();
    operator.put("/api/admin/orgs/2/quota", json!({ "quotaBytes": 500 })).await;
    assert_eq!(attach(olga, "OTH-1", 1).await.0, StatusCode::OK);
    assert_eq!(attach(admin, "WEB-1", 1).await.0, StatusCode::PAYLOAD_TOO_LARGE);

    // Each owner sees their own organization's.
    let mut olga = olga.clone();
    let theirs = olga.get("/api/org/storage").await;
    assert_eq!((theirs["orgId"].as_i64(), theirs["usedBytes"].as_i64(), theirs["quotaBytes"].as_i64()), (Some(2), Some(101), Some(500)));
}

#[tokio::test]
async fn a_member_who_is_no_owner_does_not_see_the_usage() {
    let hub = hub(100).await;
    let mut admin = hub.admin.clone();
    let (mut member, _) = admin.member("Mia Member", "mia@example.com").await;

    assert_eq!(member.refused(Method::GET, "/api/org/storage", None).await, StatusCode::FORBIDDEN);
    assert_eq!(member.refused(Method::GET, "/api/admin/orgs", None).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn with_less_free_disk_than_the_reserve_every_upload_is_refused_and_other_writes_go_on() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, free, web_run, .. } = &hub;

    // Plenty free: taken.
    free.store(1_000_000, Ordering::SeqCst);
    assert_eq!(attach(admin, "WEB-1", 10).await.0, StatusCode::OK);

    // A file that would leave less than the reserve is refused, though the quota has room.
    free.store(RESERVE as u64 + 5, Ordering::SeqCst);
    let (status, answer) = attach(admin, "WEB-1", 10).await;
    assert_eq!((status, code(&answer)), (StatusCode::INSUFFICIENT_STORAGE, "disk_reserve"), "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("short of disk space"), "{answer}");
    assert_eq!(attach(admin, "WEB-1", 5).await.0, StatusCode::OK, "what still leaves the reserve free is taken");

    // Below the reserve, nothing is taken at all: attachments, test run files, a Jira export.
    free.store(RESERVE as u64 - 1, Ordering::SeqCst);
    for size in [1, 0] {
        let (status, answer) = artifact(admin, *web_run, "a/shot.png", size, size > 0).await;
        assert_eq!((status, code(&answer)), (StatusCode::INSUFFICIENT_STORAGE, "disk_reserve"), "{answer}");
    }
    assert_eq!(attach(admin, "WEB-1", 1).await.0, StatusCode::INSUFFICIENT_STORAGE);
    let csv = [("content-type", "text/csv".to_string()), ("x-filename", "export.csv".to_string())];
    let (status, answer) = raw(admin, Method::POST, "/api/m/jira/csv", &csv, b"Summary,Issue key\nA,X-1\n".to_vec()).await;
    assert_eq!((status, code(&answer)), (StatusCode::INSUFFICIENT_STORAGE, "disk_reserve"), "{answer}");
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 2);
    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 0);
    assert_eq!(run_files(app, *web_run), 0);

    // The database still writes: an issue, a comment.
    let mut writer = admin.clone();
    writer.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Written on a full disk" })).await;
    writer.post("/api/issues/WEB-1/comments", json!({ "body": "Still here" })).await;

    // Once the disk has room again, so do uploads.
    free.store(1_000_000, Ordering::SeqCst);
    assert_eq!(artifact(admin, *web_run, "a/shot.png", 3, true).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_file_that_took_the_disk_below_the_reserve_while_it_arrived_is_not_kept() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, free, then, web_run, .. } = &hub;

    // Room when the upload starts; none once the file is on disk (another upload, the database
    // growing). The upload looks again before it records the file, and drops it.
    free.store(1_000_000, Ordering::SeqCst);
    then.store(RESERVE as u64 - 1, Ordering::SeqCst);
    let (status, answer) = artifact(admin, *web_run, "a/clip.webm", 50, true).await;
    assert_eq!((status, code(&answer)), (StatusCode::INSUFFICIENT_STORAGE, "disk_reserve"), "{answer}");
    assert_eq!(run_files(app, *web_run), 0);
    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 0);
    assert_eq!(used(app, 1), 0);
}

#[tokio::test]
async fn deleting_files_gives_their_bytes_back() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, olga, web_run, oth_run, .. } = &hub;
    let mut admin = admin.clone();

    let first = attach(&admin, "WEB-1", 100).await.1;
    attach(&admin, "WEB-1", 20).await;
    attach(&admin, "WEB-2", 7).await;
    artifact(&admin, *web_run, "a/shot.png", 40, true).await;
    attach(olga, "OTH-1", 9).await;
    artifact(olga, *oth_run, "a/shot.png", 11, true).await;
    assert_eq!((used(app, 1), used(app, 2)), (167, 20));

    // An attachment deleted.
    admin.delete(&format!("/api/attachments/{}", first["id"])).await;
    assert_eq!(used(app, 1), 67);

    // An issue deleted with its attachments.
    admin.delete("/api/issues/WEB-1").await;
    assert_eq!(used(app, 1), 47);

    // A project deleted with its issues and runs: their rows go by cascade, and so do their bytes.
    admin.delete("/api/projects/WEB?confirm=WEB").await;
    assert_eq!(used(app, 1), 0);
    assert_eq!(count(app, "SELECT count(*) FROM attachment WHERE org_id = 1"), 0);

    // The other organization's stay.
    assert_eq!(used(app, 2), 20);
}

#[tokio::test]
async fn the_cleanup_of_old_recordings_gives_their_bytes_back() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, olga, web_run, oth_run, .. } = &hub;

    artifact(admin, *web_run, "a/video.webm", 300, true).await;
    artifact(admin, *web_run, "a/shot.png", 30, true).await;
    artifact(olga, *oth_run, "a/video.webm", 200, true).await;
    assert_eq!((used(app, 1), used(app, 2)), (330, 200));

    // Long after: organization 1's recording goes, its screenshot stays.
    let later = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap() + Duration::days(1);
    let (rows, files) = artifacts::expire(app, 1, later).unwrap();
    assert_eq!((rows, files), (1, 1));
    assert_eq!((used(app, 1), used(app, 2)), (30, 200));

    let (rows, files) = artifacts::expire(app, 2, later).unwrap();
    assert_eq!((rows, files), (1, 1));
    assert_eq!((used(app, 1), used(app, 2)), (30, 0));
    assert_eq!(storage::recount(app).unwrap(), Vec::<i64>::new(), "the totals were right without counting again");

    // The whole round, every organization, ends by counting again: a total gone wrong is right
    // again after it, and one that was right stays.
    exec(app, "UPDATE org_storage SET attachment_bytes = 999 WHERE org_id = 1");
    exec(app, "DELETE FROM e2e_storage WHERE org_id = 1");
    hub_app::services::retention::clean(app, later).unwrap();
    assert_eq!((used(app, 1), used(app, 2)), (30, 0));
}

#[tokio::test]
async fn usage_is_counted_again_from_the_rows() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, olga, web_run, oth_run, .. } = &hub;

    attach(admin, "WEB-1", 12).await;
    artifact(admin, *web_run, "a/shot.png", 8, true).await;
    attach(olga, "OTH-1", 5).await;
    artifact(olga, *oth_run, "a/shot.png", 6, true).await;

    // A row written straight into the table, as an older version or a fixture would: it gets its
    // organization and counts.
    exec(
        app,
        &format!("INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) VALUES ({web_run}, 'b/old.png', 'screenshot', 5, 'old', '2027-01-01T00:00:00.000Z')"),
    );
    assert_eq!(count(app, "SELECT org_id FROM e2e_artifact WHERE path = 'b/old.png'"), 1);
    assert_eq!((used(app, 1), used(app, 2)), (25, 11));
    assert_eq!(storage::recount(app).unwrap(), Vec::<i64>::new());

    // A total gone wrong is put right, and said: the core's for organization 1's attachments,
    // the e2e module's for organization 2's test run files.
    exec(app, "UPDATE org_storage SET attachment_bytes = 999 WHERE org_id = 1");
    exec(app, "DELETE FROM e2e_storage WHERE org_id = 2");
    assert_eq!((used(app, 1), used(app, 2)), (1012, 5));
    assert_eq!(storage::recount(app).unwrap(), vec![1, 2]);
    assert_eq!((used(app, 1), used(app, 2)), (25, 11));
    assert_eq!(count(app, "SELECT attachment_bytes FROM org_storage WHERE org_id = 1"), 12);
    assert_eq!(count(app, "SELECT used_bytes FROM e2e_storage WHERE org_id = 1"), 13);
    assert_eq!(count(app, "SELECT attachment_bytes FROM org_storage WHERE org_id = 2"), 5);
    assert_eq!(count(app, "SELECT used_bytes FROM e2e_storage WHERE org_id = 2"), 6);
}
