//! Test files of a project and the upload step of a scenario (TEAM-89, `docs/e2e-jobs.md` → "Test
//! files"): a file is uploaded, listed, downloaded and deleted; its bytes count toward the
//! organization's storage quota; an upload step of a scenario names one, and the run hands it to a
//! runner that downloads it. The "runner" is this test posting what it would; the organization's
//! model is the stand-in `ModelKeeper`, playing the part of the agents module.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{member, person, project, test_app_also, Client};
use hub_app::access::project_access;
use hub_app::services::projects::delete_project;
use hub_app::{ApiResult, App, Module, ModuleMeta, OrgModel};
use hub_core::{Id, ProjectRole, Role};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const INVOICE: &[u8] = b"%PDF-1.4 an invoice to upload";
/// A runner of today: it downloads the test files of a scenario's run.
const TODAY: [&str; 9] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "scenario-files"];
/// A runner from before TEAM-89: it runs scenarios, but would run one without its test files.
const BEFORE: [&str; 8] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run"];

/// The organization's model with a key, so that a scenario can run.
struct ModelKeeper;

impl Module for ModelKeeper {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "model-keeper", name: "Model keeper", description: "", version: "1", depends_on: &[], default_enabled: true }
    }

    fn ai_models(&self) -> &dyn hub_app::module::AiModels {
        self
    }
}

impl hub_app::module::AiModels for ModelKeeper {
    fn org_model(&self, _app: &App, _connection: &Connection, _org_id: Id) -> Option<ApiResult<OrgModel>> {
        Some(Ok(OrgModel {
            provider: "anthropic".into(),
            provider_name: "Anthropic".into(),
            wire: "messages",
            system_role: None,
            max_tokens_field: None,
            api_url: "https://api.anthropic.com".into(),
            default_model: "claude-sonnet-5-5".into(),
            models: Vec::new(),
            catalog: false,
            api_key: Some("sk-org-model-key-0123456789".into()),
            cap_reached: false,
        }))
    }
}

struct Hub {
    app: App,
    admin: Client,
    dev: Client,
    viewer: Client,
    runner: Client,
    project_id: Id,
}

/// Project WEB with an app; a member, a viewer and a runner's person.
async fn hub() -> Hub {
    let app = test_app_also(Arc::new(ModelKeeper));
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    let project_id = project(&app, &admin, "WEB", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": APP_URL })).await;

    Hub { app, admin, dev, viewer, runner, project_id }
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap();
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The files on disk of project `project_id`'s test files.
fn on_disk(app: &App, project_id: Id) -> Vec<PathBuf> {
    let folder = app.config.data_dir.join("e2e-test-files").join(project_id.to_string());

    std::fs::read_dir(folder).map(|files| files.flatten().map(|file| file.path()).collect()).unwrap_or_default()
}

fn used_bytes(app: &App) -> i64 {
    count(app, "SELECT coalesce((SELECT used_bytes FROM e2e_storage WHERE org_id = 1), 0)")
}

/// Uploads `bytes` as `name` (sent percent-encoded) into project `key`, as the web interface does.
async fn upload(who: &Client, key: &str, name: &str, bytes: &[u8]) -> (StatusCode, Value) {
    let encoded: String = name
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect();
    let (status, _, body) = who.request(Method::POST, &format!("/projects/{key}/test-files"), &[("x-filename", encoded.as_str()), ("content-type", "application/pdf")], bytes.to_vec()).await;

    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn uploaded(who: &Client, key: &str, name: &str, bytes: &[u8]) -> Value {
    let (status, body) = upload(who, key, name, bytes).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    body
}

/// The id of project `key`'s built-in upload step.
async fn upload_step(who: &Client, key: &str) -> Id {
    let library = who.get(&format!("/projects/{key}/library/steps")).await;

    library["steps"].as_array().unwrap().iter().find(|step| step["kind"] == "upload").expect("the upload step")["id"].as_i64().unwrap()
}

fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": kinds })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_file_is_uploaded_listed_downloaded_and_deleted_and_counts_toward_the_quota() {
    let Hub { app, dev, viewer, project_id, .. } = hub().await;

    let file = uploaded(&dev, "WEB", "faktura łódź.pdf", INVOICE).await;
    assert_eq!((file["name"].as_str(), file["mime"].as_str(), file["size"].as_i64()), (Some("faktura łódź.pdf"), Some("application/pdf"), Some(INVOICE.len() as i64)));
    assert_eq!((file["sha256"].as_str(), file["uploadedBy"].as_str(), file["usedBy"].as_i64()), (Some(sha256(INVOICE).as_str()), Some("Daria Dev"), Some(0)));
    let id = file["id"].as_i64().unwrap();

    // Its bytes on disk under a name made here, counted toward the organization's quota.
    let stored = on_disk(&app, project_id);
    assert_eq!(stored.len(), 1);
    assert_eq!(std::fs::read(&stored[0]).unwrap(), INVOICE);
    assert!(!stored[0].to_string_lossy().contains("faktura"), "the name on disk is made by the server");
    assert_eq!(used_bytes(&app), INVOICE.len() as i64);
    // A recount from the rows finds the same total; one that went wrong is put right.
    assert_eq!(hub_app::services::storage::recount(&app).unwrap(), Vec::<Id>::new());
    exec(&app, "UPDATE e2e_storage SET used_bytes = 5 WHERE org_id = 1");
    assert_eq!(hub_app::services::storage::recount(&app).unwrap(), vec![1]);
    assert_eq!(used_bytes(&app), INVOICE.len() as i64);

    // Anyone who sees the project lists and downloads it; only who edits it may change it.
    let listed = viewer.get("/projects/WEB/test-files").await;
    assert_eq!((listed["canEdit"].clone(), listed["maxBytes"].clone()), (json!(false), json!(25 * 1024 * 1024)));
    assert_eq!(listed["files"], json!([file]));
    assert_eq!(dev.get("/projects/WEB/test-files").await["canEdit"], json!(true));
    let (status, headers, bytes) = viewer.request(Method::GET, &format!("/test-files/{id}"), &[], Vec::new()).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, INVOICE));
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(headers["content-disposition"], "attachment; filename=\"faktura d.pdf\"; filename*=UTF-8''faktura%20%C5%82%C3%B3d%C5%BA.pdf");
    assert_eq!((headers["x-content-type-options"].to_str().unwrap(), headers["content-security-policy"].to_str().unwrap()), ("nosniff", "sandbox; default-src 'none'"));
    assert_eq!(upload(&viewer, "WEB", "other.pdf", INVOICE).await.0, StatusCode::FORBIDDEN);
    assert_eq!(viewer.refused(Method::DELETE, &format!("/test-files/{id}"), None).await.0, StatusCode::FORBIDDEN);

    // The organization's audit log names it, as a change of the project's test settings.
    let audit = |app: &App| app.read(|connection| hub_app::db::query_all(connection, "SELECT detail FROM org_audit WHERE detail LIKE '%testFiles%' ORDER BY id", [], |row| row.get::<_, String>(0))).unwrap();
    assert_eq!(audit(&app).len(), 1);
    assert!(audit(&app)[0].contains("\"added\":[\"faktura łódź.pdf\"]"), "{:?}", audit(&app));

    dev.delete(&format!("/test-files/{id}")).await;
    assert_eq!(dev.get("/projects/WEB/test-files").await["files"], json!([]));
    assert_eq!(dev.refused(Method::GET, &format!("/test-files/{id}"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(on_disk(&app, project_id), Vec::<PathBuf>::new(), "its bytes go from disk");
    assert_eq!(used_bytes(&app), 0);
    assert!(audit(&app)[1].contains("\"removed\":[\"faktura łódź.pdf\"]"), "{:?}", audit(&app));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_file_of_a_project_somebody_does_not_see_is_not_found() {
    let Hub { app, admin, dev, .. } = hub().await;
    project(&app, &admin, "SEC", true);
    let id = uploaded(&admin, "SEC", "secret.pdf", INVOICE).await["id"].as_i64().unwrap();

    for (method, path) in [(Method::GET, "/projects/SEC/test-files".to_string()), (Method::GET, format!("/test-files/{id}")), (Method::DELETE, format!("/test-files/{id}"))] {
        assert_eq!(dev.refused(method.clone(), &path, None).await.0, StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert_eq!(upload(&dev, "SEC", "mine.pdf", INVOICE).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_is_a_plain_visible_file_name_the_project_has_no_file_of_in_any_case() {
    let Hub { app, dev, project_id, .. } = hub().await;
    uploaded(&dev, "WEB", "faktura.pdf", INVOICE).await;

    for (name, status, said) in [
        (".env", StatusCode::BAD_REQUEST, "The name of a test file cannot start with a dot: the runner refuses hidden files"),
        ("a/b.pdf", StatusCode::BAD_REQUEST, "The name of a test file is a plain file name: no /, \\, .. or control characters"),
        ("a\\b.pdf", StatusCode::BAD_REQUEST, "The name of a test file is a plain file name: no /, \\, .. or control characters"),
        ("x..pdf", StatusCode::BAD_REQUEST, "The name of a test file is a plain file name: no /, \\, .. or control characters"),
        ("", StatusCode::BAD_REQUEST, "A test file needs a name: send it percent-encoded in the x-filename header"),
        ("FAKTURA.PDF", StatusCode::CONFLICT, "The project has a test file named faktura.pdf already: delete it first, or upload this one under another name"),
    ] {
        let (got, body) = upload(&dev, "WEB", name, INVOICE).await;
        assert_eq!((got, body["error"]["message"].as_str().unwrap_or("")), (status, said), "{name:?}");
    }

    assert_eq!(count(&app, "SELECT count(*) FROM e2e_test_file"), 1);
    assert_eq!(on_disk(&app, project_id).len(), 1, "nothing refused is left on disk");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_larger_than_25_mb_or_than_the_room_left_in_the_quota_is_refused_and_leaves_nothing_on_disk() {
    let Hub { app, dev, project_id, .. } = hub().await;
    let too_large = vec![b'x'; 25 * 1024 * 1024 + 1];

    // Said by its length before a byte is taken, and found while it streams when nothing says it.
    let length = too_large.len().to_string();
    let (status, _, body) = dev.request(Method::POST, "/projects/WEB/test-files", &[("x-filename", "big.bin"), ("content-length", length.as_str())], too_large.clone()).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{}", String::from_utf8_lossy(&body));
    let (status, body) = upload(&dev, "WEB", "big.bin", &too_large).await;
    assert_eq!((status, body["error"]["code"].as_str(), body["error"]["message"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("too_large"), Some("A test file can be at most 25 MB")));
    // 25 MB exactly is taken.
    assert_eq!(upload(&dev, "WEB", "just.bin", &too_large[1..]).await.0, StatusCode::CREATED);
    dev.delete(&format!("/test-files/{}", count(&app, "SELECT id FROM e2e_test_file"))).await;

    // The organization's quota leaves room for 10 bytes.
    exec(&app, "INSERT INTO org_storage (org_id, quota_bytes) VALUES (1, 10) ON CONFLICT (org_id) DO UPDATE SET quota_bytes = 10");
    let (status, body) = upload(&dev, "WEB", "faktura.pdf", INVOICE).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("storage_quota")), "{body}");
    assert_eq!(upload(&dev, "WEB", "small.txt", b"0123456789").await.0, StatusCode::CREATED);
    assert_eq!(used_bytes(&app), 10);
    assert_eq!(upload(&dev, "WEB", "one-more.txt", b"x").await.0, StatusCode::PAYLOAD_TOO_LARGE);

    assert_eq!(count(&app, "SELECT count(*) FROM e2e_test_file"), 1);
    assert_eq!(on_disk(&app, project_id).len(), 1, "nothing refused is left on disk");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_step_needs_one_of_the_projects_files_and_a_run_hands_it_to_a_runner_that_downloads_it() {
    let Hub { app, admin, dev, runner, .. } = hub().await;
    let file = uploaded(&dev, "WEB", "faktura.pdf", INVOICE).await;
    let file_id = file["id"].as_i64().unwrap();
    let step = upload_step(&dev, "WEB").await;
    project(&app, &admin, "APP", false);
    let elsewhere = uploaded(&admin, "APP", "faktura.pdf", b"another project's").await["id"].as_i64().unwrap();
    let act = dev.post("/projects/WEB/library/steps", json!({ "title": "Send", "instruction": "Send the form" })).await["step"]["id"].as_i64().unwrap();

    // An upload step without a file, with another project's, and a file on a step that uploads nothing.
    for (steps, said) in [
        (json!([{ "stepId": step }]), "Step 1 uploads a file: pick the test file it uploads"),
        (json!([{ "stepId": step, "testFileId": elsewhere }]), "Step 1 uploads a file that is not one of the project's test files"),
        (json!([{ "stepId": step, "testFileId": file_id }, { "stepId": act, "testFileId": file_id }]), "Step 2 takes no test file: only the upload step uploads one"),
        (json!([{ "stepId": step, "testFileId": file_id, "account": "admin" }]), "Step 1 takes no test account: only the login step signs in as one"),
    ] {
        let (status, message) = dev.refused(Method::POST, "/projects/WEB/library/scenarios", Some(json!({ "name": "Invoice", "steps": steps }))).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, said));
    }

    let scenario = dev.post("/projects/WEB/library/scenarios", json!({ "name": "Invoice", "steps": [{ "stepId": step, "testFileId": file_id }, { "stepId": act }] })).await;
    let id = scenario["id"].as_i64().unwrap();
    assert_eq!((scenario["steps"][0]["testFileId"].as_i64(), scenario["steps"][0]["testFile"].as_str()), (Some(file_id), Some("faktura.pdf")));
    let list = dev.get("/projects/WEB/library/scenarios").await;
    assert_eq!(list["testFiles"], json!([{ "id": file_id, "name": "faktura.pdf" }]));
    assert_eq!(dev.get("/projects/WEB/test-files").await["files"][0]["usedBy"], json!(1));

    // The test asks the model to upload the file from the fixtures folder of the suite.
    let code = dev.get(&format!("/library/scenarios/{id}/code")).await;
    let test = code["code"].as_str().unwrap_or_else(|| panic!("{code}"));
    assert!(test.contains("await test.step(\"1. Wczytaj plik faktura.pdf\", async () => {"), "{test}");
    assert!(test.contains("await agent.act(\"Upload the given file into the page's file input The file is fixtures/faktura.pdf.\");"), "{test}");

    // A runner named that would run it without its file is refused; one that downloads files is not.
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    let (status, message) = dev.refused(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({ "runner": "older" }))).await;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::BAD_REQUEST, "That runner is from an older desktop app or runner: it cannot hand a scenario the test files its upload steps use. Update it, or leave the job to any runner that fits")
    );
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_job"), 0);

    let (status, started) = dev.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let job = started["jobId"].as_i64().unwrap();
    // What the run hands over is kept as the file was when it started, and so is its name on the step.
    let handed = app
        .read(|connection| Ok(connection.query_row("SELECT file_id, name, size, sha256 FROM e2e_job_test_file WHERE job_id = ?1", [job], |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, String>(3)?)))?))
        .unwrap();
    assert_eq!(handed, (file_id, "faktura.pdf".to_string(), INVOICE.len() as i64, sha256(INVOICE)));
    let runs = dev.get(&format!("/library/scenarios/{id}/runs")).await;
    assert_eq!((runs[0]["steps"][0]["title"].as_str(), runs[0]["steps"][0]["testFile"].as_str()), (Some("Wczytaj plik faktura.pdf"), Some("faktura.pdf")));
    assert_eq!(runs[0]["steps"][1]["testFile"], Value::Null);

    // Only a runner that downloads test files is handed it, with the file to download.
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(job));
    // The list of runners says which hand a scenario its test files, which the Run dialog offers by.
    let known = app.read(|connection| hub_mod_e2e::runners::known(connection, &runner.user, chrono::Utc::now())).unwrap();
    let takes_files = |id: &str| known.iter().find(|known| known.id == id).unwrap().work[0].what.contains(&"scenario files".to_string());
    assert!(takes_files("cloud"));
    assert!(!takes_files("older"), "a runner from before TEAM-89 never hands a scenario its files");
    assert_eq!(claimed["testFiles"], json!([{ "id": file_id, "name": "faktura.pdf", "size": INVOICE.len(), "sha256": sha256(INVOICE) }]));

    // The runner that holds it downloads the file; nobody else, and no file the job does not hand over.
    let path = format!("/jobs/{job}/test-files/{file_id}");
    let (status, headers, bytes) = runner.request(Method::GET, &path, &[], Vec::new()).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, INVOICE));
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(dev.refused(Method::GET, &path, None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(runner.refused(Method::GET, &format!("/jobs/{job}/test-files/{elsewhere}"), None).await.0, StatusCode::NOT_FOUND);

    // A file a scenario step uploads, or a run that has not ended needs, is not deleted.
    let (status, message) = dev.refused(Method::DELETE, &format!("/test-files/{file_id}"), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "This test file is uploaded by steps of scenarios (1): take it out of each of them before deleting it"));
    let (_, refused) = dev.send(Method::DELETE, &format!("/test-files/{file_id}"), None).await;
    assert_eq!(refused["error"]["code"], "test_file_in_use");
    dev.put_json(&format!("/library/scenarios/{id}"), json!({ "name": "Invoice", "steps": [{ "stepId": act }] })).await;
    let (status, message) = dev.refused(Method::DELETE, &format!("/test-files/{file_id}"), None).await;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::CONFLICT, "A scenario's run that has not ended yet needs this test file: wait until it ends, or cancel it, before deleting the file")
    );

    // Once the run has ended its runner gets the file no more, and the file can go; the run keeps its name.
    runner.post(&format!("/jobs/{job}/finish"), json!({ "error": "The browser crashed" })).await;
    assert_eq!(runner.refused(Method::GET, &path, None).await.0, StatusCode::CONFLICT);
    dev.delete(&format!("/test-files/{file_id}")).await;
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_job_test_file"), 0);
    assert_eq!(dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["steps"][0]["testFile"], json!("faktura.pdf"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_started_with_a_file_its_project_no_longer_has_is_refused() {
    let Hub { app, dev, project_id, .. } = hub().await;
    uploaded(&dev, "WEB", "faktura.pdf", INVOICE).await;

    // As the library holds them when the run starts: the step names a file the project does not have.
    let steps = [hub_mod_e2e::library_test::ResolvedStep {
        position: 1,
        kind: hub_mod_e2e::library_test::StepKind::Upload,
        title: "Wczytaj plik gone.pdf".into(),
        instruction: hub_mod_e2e::library_test::UPLOAD_INSTRUCTION.into(),
        account: None,
        file: Some("gone.pdf".into()),
    }];
    let refused = app.write(dev.user.actor(), |tx| hub_mod_e2e::library_test::start_scenario_run(tx, project_id, "Invoice", &steps, dev.user.id, None)).unwrap_err();
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (StatusCode::BAD_REQUEST, "The test file gone.pdf is not among the project's test files: upload it in Project settings → Tests, or pick another")
    );
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_job"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_project_takes_its_test_files_from_disk() {
    let Hub { app, admin, dev, project_id, .. } = hub().await;
    let file_id = uploaded(&dev, "WEB", "faktura.pdf", INVOICE).await["id"].as_i64().unwrap();
    let step = upload_step(&dev, "WEB").await;
    dev.post("/projects/WEB/library/scenarios", json!({ "name": "Invoice", "steps": [{ "stepId": step, "testFileId": file_id }] })).await;
    assert_eq!(on_disk(&app, project_id).len(), 1);

    app.write(admin.user.actor(), |tx| {
        let access = project_access(tx, &admin.user, "WEB")?;

        delete_project(tx.app(), tx, &access, "WEB").map(|_| ())
    })
    .unwrap();

    assert_eq!(count(&app, "SELECT count(*) FROM e2e_test_file"), 0);
    assert!(!app.config.data_dir.join("e2e-test-files").join(project_id.to_string()).exists(), "the folder of its files goes");
    assert_eq!(used_bytes(&app), 0);
}
