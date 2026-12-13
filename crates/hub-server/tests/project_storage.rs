//! What each project's files take, and the limits the instance's operator sets on them
//! (docs/architecture.md → "Storage and quotas"): a quota of a project's own beside its
//! organization's, and what one file of a test run and one run may take, by default 200 MB and 2 GB.
//! A refusal names the limit that ran out; lowering a limit deletes nothing; only the operator sets
//! the limits and sees every organization's projects, and through them nothing more of a project.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{TimeZone, Utc};
use common::{other_org, Client};
use http_body_util::BodyExt;
use hub_app::db::{query_all, query_one};
use hub_app::services::storage;
use hub_app::{App, Config};
use hub_mod_e2e::artifacts;
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// The instance under test: organization 1 (the operator's, who owns it) with projects WEB and API,
/// and organization 2 with OTH, of Olga, its owner, who is no operator.
struct Hub {
    app: App,
    admin: Client,
    olga: Client,
    web_run: i64,
    api_run: i64,
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().unwrap()
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

/// What the running total says project `key` takes; `None` when it has no row.
fn project_used(app: &App, key: &str) -> Option<i64> {
    app.read(|connection| {
        query_one(connection, "SELECT s.used_bytes FROM e2e_project_storage s JOIN project p ON p.id = s.project_id WHERE p.key = ?1", [key], |row| row.get(0))
    })
    .unwrap()
}

fn org_used(app: &App, org: i64) -> i64 {
    app.read(|connection| storage::used_bytes(connection, app, org)).unwrap()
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
    let directory = std::env::temp_dir().join(format!("team-hub-project-storage-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { org_quota_bytes: quota, ..Config::for_tests(directory) };
    let app = App::new(config, modules()).expect("the test application starts");
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/projects", json!({ "key": "API", "name": "Public API" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;
    let web_run = test_run(&app, "WEB");
    let api_run = test_run(&app, "API");

    Hub { app, admin, olga, web_run, api_run }
}

/// A request with a raw body, as a runner or the browser sends a file.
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

/// A file of a test run, as a runner sends it; with `declared`, the body says how long it is.
async fn artifact(client: &Client, run: i64, path: &str, size: usize, declared: bool) -> (StatusCode, Value) {
    let mut headers = vec![("content-type", "application/octet-stream".to_string())];

    if declared {
        headers.push(("content-length", size.to_string()));
    }

    raw(client, Method::PUT, &format!("/api/m/e2e/runs/{run}/artifacts?path={path}"), &headers, vec![b'v'; size]).await
}

async fn test_file(client: &Client, key: &str, name: &str, size: usize) -> (StatusCode, Value) {
    let headers = [("content-type", "text/csv".to_string()), ("x-filename", name.to_string())];

    raw(client, Method::POST, &format!("/api/m/e2e/projects/{key}/test-files"), &headers, vec![b'f'; size]).await
}

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

/// Sets the limits of project `key` of organization `org` as the operator.
async fn set_limits(operator: &mut Client, org: i64, key: &str, limits: Value) -> Value {
    operator.put(&format!("/api/m/e2e/admin/orgs/{org}/projects/{key}/limits"), limits).await
}

fn audit_rows(app: &App, org: i64, kind: &str) -> Vec<(Option<String>, Option<String>, Value)> {
    app.read(|connection| {
        query_all(connection, "SELECT actor_label, project, detail FROM org_audit WHERE org_id = ?1 AND kind = ?2 ORDER BY id", (org, kind), |row| {
            Ok((row.get(0)?, row.get(1)?, serde_json::from_str(&row.get::<_, String>(2)?).unwrap()))
        })
    })
    .unwrap()
}

#[tokio::test]
async fn only_the_operator_lists_and_sets_project_limits_and_the_instances_defaults() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, olga, .. } = &hub;
    let (mut admin, mut olga) = (admin.clone(), olga.clone());
    let (mut member, _) = admin.member("Mia Member", "mia@example.com").await;

    // An owner who is no operator, and a member, are refused every route of the operator's: for their
    // own organization and for another.
    for client in [&mut olga, &mut member] {
        for org in [1, 2] {
            assert_eq!(client.refused(Method::GET, &format!("/api/m/e2e/admin/orgs/{org}/projects"), None).await, StatusCode::FORBIDDEN);
            assert_eq!(
                client.refused(Method::PUT, &format!("/api/m/e2e/admin/orgs/{org}/projects/OTH/limits"), Some(json!({ "quotaBytes": 1 }))).await,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(client.refused(Method::GET, "/api/m/e2e/admin/limits", None).await, StatusCode::FORBIDDEN);
        assert_eq!(client.refused(Method::PUT, "/api/m/e2e/admin/limits", Some(json!({ "maxFileBytes": 1, "maxRunBytes": 1 }))).await, StatusCode::FORBIDDEN);
    }
    // A member sees nothing of the projects' storage; an owner sees their own organization's below.
    assert_eq!(member.refused(Method::GET, "/api/m/e2e/org/storage", None).await, StatusCode::FORBIDDEN);
    assert_eq!(count(app, "SELECT count(*) FROM e2e_project_limit"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM setting WHERE key LIKE 'e2e:max_%'"), 0);

    // The defaults are today's fixed values until the operator sets others.
    let defaults = admin.get("/api/m/e2e/admin/limits").await;
    assert_eq!(defaults, json!({ "maxFileBytes": artifacts::MAX_ARTIFACT_BYTES, "maxRunBytes": artifacts::MAX_RUN_BYTES }));
    assert_eq!((artifacts::MAX_ARTIFACT_BYTES, artifacts::MAX_RUN_BYTES), (200 * 1024 * 1024, 2 * 1024 * 1024 * 1024));

    // The operator lists the projects of an organization they are no member of: key, name, usage and
    // limits, and nothing else of a project.
    test_file(&olga, "OTH", "orders.csv", 40).await;
    let listed = admin.get("/api/m/e2e/admin/orgs/2/projects").await;
    assert_eq!(listed["defaults"], defaults);
    let projects = listed["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    let mut fields: Vec<&String> = projects[0].as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["key", "maxFileBytes", "maxRunBytes", "name", "quotaBytes", "usedBytes"]);
    assert_eq!(projects[0], json!({ "key": "OTH", "name": "Other things", "usedBytes": 40, "quotaBytes": null, "maxFileBytes": null, "maxRunBytes": null }));
    assert_eq!(admin.refused(Method::GET, "/api/m/e2e/admin/orgs/99/projects", None).await, StatusCode::NOT_FOUND);

    // And sets its limits, by organization and key; another organization's key is not found.
    let set = set_limits(&mut admin, 2, "OTH", json!({ "quotaBytes": 500, "maxFileBytes": 100, "maxRunBytes": 300 })).await;
    assert_eq!(set, json!({ "key": "OTH", "name": "Other things", "usedBytes": 40, "quotaBytes": 500, "maxFileBytes": 100, "maxRunBytes": 300 }));
    assert_eq!(admin.refused(Method::PUT, "/api/m/e2e/admin/orgs/1/projects/OTH/limits", Some(json!({ "quotaBytes": 5 }))).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::PUT, "/api/m/e2e/admin/orgs/2/projects/OTH/limits", Some(json!({ "quotaBytes": -1 }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(admin.refused(Method::PUT, "/api/m/e2e/admin/limits", Some(json!({ "maxFileBytes": -1, "maxRunBytes": 5 }))).await, StatusCode::BAD_REQUEST);

    // The owner reads their projects' usage and limits, and changes none of them.
    let theirs = olga.get("/api/m/e2e/org/storage").await;
    assert_eq!(theirs["projects"], json!([set]));
    assert_eq!(olga.refused(Method::PUT, "/api/m/e2e/org/storage", Some(json!({}))).await, StatusCode::METHOD_NOT_ALLOWED);

    // The instance's defaults.
    let changed = admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 1000, "maxRunBytes": 5000 })).await;
    assert_eq!(changed, json!({ "maxFileBytes": 1000, "maxRunBytes": 5000 }));
    assert_eq!(admin.get("/api/m/e2e/admin/limits").await, changed);

    // Seeing an organization's projects gives the operator no way into them: not the project, its
    // issues, its tests or its test files, nor the organization's pages.
    olga.post("/api/m/wiki/spaces", json!({ "key": "NOTE", "name": "Notes" })).await;
    let page = olga.post("/api/m/wiki/spaces/NOTE/pages", json!({ "title": "Ideas", "body": "Private notes." })).await;
    let page = page["page"]["id"].as_i64().or_else(|| page["id"].as_i64()).expect("a page id");
    let page = format!("/api/m/wiki/pages/{page}");
    // Its owner reads it; the operator, who is no member, finds nothing there.
    olga.get(&page).await;
    for path in ["/api/projects/OTH", "/api/issues/OTH-1", "/api/m/e2e/projects/OTH", "/api/m/e2e/projects/OTH/test-files", page.as_str()] {
        assert_eq!(admin.refused(Method::GET, path, None).await, StatusCode::NOT_FOUND, "{path}");
    }
    let mine = admin.get("/api/projects").await;
    assert!(mine.as_array().unwrap().iter().all(|project| project["key"] != "OTH"), "{mine}");
}

#[tokio::test]
async fn a_project_total_follows_its_files_however_they_come_and_go() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, olga, web_run, api_run } = &hub;
    let mut admin = admin.clone();

    // A new project gets its total with its first file; until then it takes nothing.
    assert_eq!((project_used(app, "WEB"), project_used(app, "API"), project_used(app, "OTH")), (None, None, None));

    // An upload, and the same path again, which replaces it.
    assert_eq!(artifact(&admin, *web_run, "a/shot.png", 30, true).await.0, StatusCode::OK);
    assert_eq!(project_used(app, "WEB"), Some(30));
    assert_eq!(artifact(&admin, *web_run, "a/shot.png", 70, false).await.0, StatusCode::OK);
    assert_eq!(project_used(app, "WEB"), Some(70));
    assert_eq!(count(app, &format!("SELECT project_id FROM e2e_artifact WHERE run_id = {web_run}")), count(app, "SELECT id FROM project WHERE key = 'WEB'"));

    // Test files: added and deleted.
    let (status, file) = test_file(&admin, "WEB", "orders.csv", 25).await;
    assert_eq!(status, StatusCode::CREATED, "{file}");
    assert_eq!(project_used(app, "WEB"), Some(95));
    admin.delete(&format!("/api/m/e2e/test-files/{}", file["id"])).await;
    assert_eq!(project_used(app, "WEB"), Some(70));

    // Each project counts its own; the organization counts both.
    assert_eq!(artifact(&admin, *api_run, "a/video.webm", 200, true).await.0, StatusCode::OK);
    assert_eq!(artifact(&admin, *api_run, "a/shot.png", 5, true).await.0, StatusCode::OK);
    test_file(olga, "OTH", "other.csv", 9).await;
    assert_eq!((project_used(app, "WEB"), project_used(app, "API"), project_used(app, "OTH")), (Some(70), Some(205), Some(9)));
    assert_eq!((org_used(app, 1), org_used(app, 2)), (275, 9));

    // The cleanup of old recordings gives theirs back.
    let later = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap();
    assert_eq!(artifacts::expire(app, 1, later).unwrap(), (1, 1));
    assert_eq!(project_used(app, "API"), Some(5));

    // A run deleted takes its files' bytes with it, though the run is gone by the time they go.
    admin.delete(&format!("/api/m/e2e/runs/{web_run}")).await;
    assert_eq!(project_used(app, "WEB"), Some(0));
    assert_eq!(project_used(app, "API"), Some(5));
    assert_eq!(storage::recount(app).unwrap(), Vec::<i64>::new(), "the totals were right without counting again");

    // A total gone wrong is counted again from the rows, and its organization said.
    exec(app, "UPDATE e2e_project_storage SET used_bytes = 999 WHERE project_id = (SELECT id FROM project WHERE key = 'API')");
    exec(app, "DELETE FROM e2e_project_storage WHERE project_id = (SELECT id FROM project WHERE key = 'OTH')");
    assert_eq!(storage::recount(app).unwrap(), vec![1, 2]);
    assert_eq!((project_used(app, "API"), project_used(app, "OTH")), (Some(5), Some(9)));

    // A project deleted takes its row and its limits with it.
    set_limits(&mut admin, 1, "API", json!({ "quotaBytes": 100 })).await;
    admin.delete("/api/projects/API?confirm=API").await;
    assert_eq!(count(app, "SELECT count(*) FROM e2e_project_storage WHERE project_id NOT IN (SELECT id FROM project)"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM e2e_project_limit"), 0);
    assert_eq!((org_used(app, 1), project_used(app, "OTH")), (0, Some(9)));
}

#[tokio::test]
async fn a_refusal_names_the_limit_that_ran_out() {
    let hub = hub(1000).await;
    let Hub { app, admin, web_run, api_run, .. } = &hub;
    let mut admin = admin.clone();

    // The defaults: 200 MB a file, whether the body says it or not when it is said.
    let (status, answer) = artifact(&admin, *web_run, "a/huge.webm", 1, false).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let declared = [("content-type", "video/webm".to_string()), ("content-length", (artifacts::MAX_ARTIFACT_BYTES + 1).to_string())];
    let (status, answer) = raw(&admin, Method::PUT, &format!("/api/m/e2e/runs/{web_run}/artifacts?path=a/big.webm"), &declared, vec![b'v'; 4]).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "too_large"), "{answer}");
    assert_eq!(message(&answer), "An artifact can be at most 200 MB: the limit per file");

    // A project's own limits per file and per run, with the body's length said and not.
    set_limits(&mut admin, 1, "WEB", json!({ "maxFileBytes": 50, "maxRunBytes": 120 })).await;
    for declared in [true, false] {
        let (status, answer) = artifact(&admin, *web_run, "a/file.webm", 51, declared).await;
        assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "too_large"), "{answer}");
        assert_eq!(message(&answer), "An artifact can be at most 50 B: the limit per file");
    }
    assert_eq!(artifact(&admin, *web_run, "a/one.webm", 50, true).await.0, StatusCode::OK);
    assert_eq!(artifact(&admin, *web_run, "a/two.webm", 50, true).await.0, StatusCode::OK);
    for declared in [true, false] {
        let (status, answer) = artifact(&admin, *web_run, "a/three.webm", 30, declared).await;
        assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "too_large"), "{answer}");
        assert_eq!(message(&answer), "The artifacts of one run can take at most 120 B together: the limit per run");
    }
    // Another project keeps the defaults.
    assert_eq!(artifact(&admin, *api_run, "a/file.webm", 51, true).await.0, StatusCode::OK);

    // A project's quota: its artifacts and test files together.
    set_limits(&mut admin, 1, "WEB", json!({ "quotaBytes": 150 })).await;
    assert_eq!(project_used(app, "WEB"), Some(101));
    let (status, answer) = test_file(&admin, "WEB", "big.csv", 60).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "project_quota"), "{answer}");
    assert_eq!(message(&answer), "Project WEB has used up its storage limit of 150 B (101 B used). Delete files it no longer needs, or ask the instance's operator for more room");
    let (status, answer) = artifact(&admin, *web_run, "a/more.webm", 60, false).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "project_quota"), "{answer}");
    assert_eq!(artifact(&admin, *web_run, "a/fits.webm", 49, true).await.0, StatusCode::OK);
    assert_eq!(project_used(app, "WEB"), Some(150));

    // The organization's quota, for a project without one of its own: only that limits it.
    assert_eq!(org_used(app, 1), 201);
    let (status, answer) = artifact(&admin, *api_run, "a/video.webm", 800, true).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    assert_eq!(message(&answer), "This organization's files have used up its storage quota of 1000 B (201 B used). Delete files it no longer needs, or ask the instance's operator for more room");
    assert_eq!(artifact(&admin, *api_run, "a/video.webm", 799, true).await.0, StatusCode::OK);
    assert_eq!(org_used(app, 1), 1000);

    // A project with room in its own quota is still held to the organization's.
    set_limits(&mut admin, 1, "WEB", json!({ "quotaBytes": 100_000 })).await;
    let (status, answer) = test_file(&admin, "WEB", "one-more.csv", 1).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "storage_quota"), "{answer}");
    // Nothing refused stayed behind.
    assert_eq!(count(app, "SELECT count(*) FROM e2e_test_file"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact"), 6);
}

#[tokio::test]
async fn lowering_a_limit_deletes_nothing_and_raising_it_lets_uploads_through() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, web_run, .. } = &hub;
    let mut admin = admin.clone();

    assert_eq!(artifact(&admin, *web_run, "a/shot.png", 80, true).await.0, StatusCode::OK);
    test_file(&admin, "WEB", "orders.csv", 20).await;

    // Below what the project takes, and per file and per run below its files: everything stays.
    set_limits(&mut admin, 1, "WEB", json!({ "quotaBytes": 10, "maxFileBytes": 5, "maxRunBytes": 5 })).await;
    admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 1, "maxRunBytes": 1 })).await;
    assert_eq!((count(app, "SELECT count(*) FROM e2e_artifact"), count(app, "SELECT count(*) FROM e2e_test_file")), (1, 1));
    assert_eq!(project_used(app, "WEB"), Some(100));
    assert_eq!(count(app, &format!("SELECT count(*) FROM e2e_artifact WHERE run_id = {web_run} AND size = 80")), 1);
    let (status, answer) = test_file(&admin, "WEB", "more.csv", 1).await;
    assert_eq!((status, code(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "project_quota"), "{answer}");

    // Back to none of its own: the instance's defaults apply again, and the organization's quota.
    let cleared = set_limits(&mut admin, 1, "WEB", json!({ "quotaBytes": null, "maxFileBytes": null, "maxRunBytes": null })).await;
    assert_eq!((cleared["quotaBytes"].clone(), cleared["maxFileBytes"].clone()), (Value::Null, Value::Null));
    assert_eq!(count(app, "SELECT count(*) FROM e2e_project_limit"), 0);
    let (status, answer) = artifact(&admin, *web_run, "a/two.png", 2, true).await;
    assert_eq!((status, message(&answer)), (StatusCode::PAYLOAD_TOO_LARGE, "An artifact can be at most 1 B: the limit per file"), "{answer}");
    admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 1000, "maxRunBytes": 1000 })).await;
    assert_eq!(artifact(&admin, *web_run, "a/two.png", 2, true).await.0, StatusCode::OK);
    assert_eq!(test_file(&admin, "WEB", "more.csv", 1).await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn every_change_of_a_projects_limits_is_in_its_organizations_audit_log() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, .. } = &hub;
    let mut admin = admin.clone();

    // In an organization the operator is no member of, the log says the instance did it.
    set_limits(&mut admin, 2, "OTH", json!({ "quotaBytes": 500 })).await;
    set_limits(&mut admin, 2, "OTH", json!({ "quotaBytes": 500, "maxRunBytes": 300 })).await;
    // Saved as it was: no entry.
    set_limits(&mut admin, 2, "OTH", json!({ "quotaBytes": 500, "maxRunBytes": 300 })).await;
    set_limits(&mut admin, 2, "OTH", json!({})).await;
    let entries = audit_rows(app, 2, "project.storage_limits_changed");
    assert_eq!(
        entries,
        vec![
            (Some("instance".to_string()), Some("OTH".to_string()), json!({ "quota": { "from": null, "to": 500 } })),
            (Some("instance".to_string()), Some("OTH".to_string()), json!({ "maxRun": { "from": null, "to": 300 } })),
            (Some("instance".to_string()), Some("OTH".to_string()), json!({ "quota": { "from": 500, "to": null }, "maxRun": { "from": 300, "to": null } })),
        ]
    );
    assert!(audit_rows(app, 1, "project.storage_limits_changed").is_empty());

    // In their own, as themselves.
    set_limits(&mut admin, 1, "WEB", json!({ "maxFileBytes": 10 })).await;
    let log = admin.get("/api/org/audit").await;
    let entry = log["entries"].as_array().unwrap().iter().find(|entry| entry["kind"] == "project.storage_limits_changed").unwrap().clone();
    assert_eq!((entry["actorName"].as_str(), entry["project"].as_str(), entry["targetLabel"].as_str()), (Some("Bartek Admin"), Some("WEB"), Some("WEB")));
    assert_eq!(entry["detail"], json!({ "maxFile": { "from": null, "to": 10 } }));

    // The instance's defaults are every organization's, as a module switched for the instance is.
    admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 1000, "maxRunBytes": artifacts::MAX_RUN_BYTES })).await;
    admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 1000, "maxRunBytes": artifacts::MAX_RUN_BYTES })).await;
    for org in [1, 2] {
        let entries = audit_rows(app, org, "storage.defaults_changed");
        assert_eq!(entries.len(), 1, "org {org}: {entries:?}");
        assert_eq!(entries[0].2, json!({ "maxFile": { "from": artifacts::MAX_ARTIFACT_BYTES, "to": 1000 } }));
    }
    assert_eq!(audit_rows(app, 2, "storage.defaults_changed")[0].0.as_deref(), Some("instance"));
}

/// A recording the mover takes to a storage node keeps its row, so its project's total and its
/// organization's stay as they were; when the row goes, both give its bytes back and its file on
/// the node is queued for removal there.
#[tokio::test]
async fn a_recording_moved_to_a_storage_node_stays_in_the_totals_until_its_row_goes() {
    let hub = hub(1_000_000).await;
    let Hub { app, admin, web_run, .. } = &hub;

    assert_eq!(artifact(admin, *web_run, "a/video.webm", 120, true).await.0, StatusCode::OK);
    assert_eq!(artifact(admin, *web_run, "a/shot.png", 30, true).await.0, StatusCode::OK);
    assert_eq!((project_used(app, "WEB"), org_used(app, 1)), (Some(150), 150));

    // As the mover marks a recording once its bytes are on the node (`node_transfer`).
    exec(
        app,
        "INSERT INTO e2e_storage_node (id, name, host, username, root_path, host_key_sha256, created_at)
         VALUES (1, 'archive', 'node.example', 'team-hub', '/srv/recordings', 'SHA256:test', '2027-01-01T00:00:00.000Z')",
    );
    exec(app, &format!("UPDATE e2e_artifact SET node_id = 1 WHERE run_id = {web_run} AND kind = 'video' AND node_id IS NULL"));
    assert_eq!(count(app, "SELECT count(*) FROM e2e_artifact WHERE node_id = 1"), 1);
    assert_eq!((project_used(app, "WEB"), org_used(app, 1)), (Some(150), 150));
    assert_eq!(storage::recount(app).unwrap(), Vec::<i64>::new(), "moving changed no total");

    // The run deleted: both totals give the bytes back, and the node's file waits to be removed.
    admin.clone().delete(&format!("/api/m/e2e/runs/{web_run}")).await;
    assert_eq!((project_used(app, "WEB"), org_used(app, 1)), (Some(0), 0));
    assert_eq!(count(app, &format!("SELECT count(*) FROM e2e_storage_node_removal WHERE node_id = 1 AND run_id = {web_run}")), 1);
    assert_eq!(storage::recount(app).unwrap(), Vec::<i64>::new());
}
