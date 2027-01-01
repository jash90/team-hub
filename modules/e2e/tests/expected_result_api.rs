//! The expected result of a scenario (TEAM-89, `docs/e2e-jobs.md` → "Expected result"): a scenario
//! names one of the project's test files and the step that downloads the result; that step's agent
//! action waits for the download, and once the run's job has ended the file the app offered is
//! compared with the expected one, the outcome shown with the scenario's runs. The "runner" is this
//! test posting what it would: the report, then the downloaded file as an artifact, then the finish.
//! The organization's model is the stand-in `ModelKeeper`, playing the part of the agents module.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::{let_in, person, project, provider_gone, test_app_also, Client};
use hub_app::{ApiResult, App, Module, ModuleMeta, OrgModel};
use hub_core::{Id, Role};
use hub_mod_e2e::compare_process::Gate;
use hub_mod_e2e::file_chooser::FILE_CHOOSER_HINT;
use rusqlite::Connection;
use serde_json::{json, Value};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const ORDERS: &[u8] = b"id;total\n1;120.00\n2;80.00\n";
const TODAY: [&str; 9] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "scenario-files"];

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
    runner: Client,
    /// The expected file, `orders.csv`.
    expected: Id,
    /// The library steps: open the orders, export them.
    open: Id,
    export: Id,
}

#[global_allocator]
static ALLOCATOR: hub_mod_e2e::compare_process::WatchedAllocator = hub_mod_e2e::compare_process::WatchedAllocator;

/// The child process the files are compared in (`compare_process`): this test binary, running only
/// this test.
#[test]
fn compare_child() {
    hub_mod_e2e::compare_process::serve_in_test();
}

/// Project WEB with an app, the test file `orders.csv`, and two steps in its library.
async fn hub() -> Hub {
    hub_mod_e2e::compare_process::use_child(hub_mod_e2e::compare_process::Child::test_harness("compare_child").unwrap());
    let app = test_app_also(Arc::new(ModelKeeper));
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    project(&app, &admin, "WEB", false);
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": APP_URL })).await;
    let expected = upload(&dev, "WEB", "orders.csv", ORDERS).await;
    let step = |title: &str, instruction: &str| json!({ "title": title, "instruction": instruction });
    let open = dev.post("/projects/WEB/library/steps", step("Orders", "Open the list of orders")).await["step"]["id"].as_i64().unwrap();
    let export = dev.post("/projects/WEB/library/steps", step("Export", "Export the orders as CSV")).await["step"]["id"].as_i64().unwrap();

    Hub { app, admin, dev, runner, expected, open, export }
}

async fn upload(who: &Client, key: &str, name: &str, bytes: &[u8]) -> Id {
    let (status, _, body) = who.request(Method::POST, &format!("/projects/{key}/test-files"), &[("x-filename", name), ("content-type", "text/csv")], bytes.to_vec()).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));

    serde_json::from_slice::<Value>(&body).unwrap()["id"].as_i64().unwrap()
}

fn claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": TODAY })
}

/// Scenario "Orders export" of the two steps, expecting `expected` (none: no expected result), its
/// result downloaded by step `download` (none: the last).
async fn scenario(hub: &Hub, expected: Option<Id>, download: Option<i64>) -> Value {
    hub.dev
        .post(
            "/projects/WEB/library/scenarios",
            json!({ "name": "Orders export", "steps": [{ "stepId": hub.open }, { "stepId": hub.export }], "expectedFileId": expected, "downloadPosition": download }),
        )
        .await
}

/// The report of a scenario's run (the fixture of `scenario_run_api`), its run named `run`, whose
/// last attempt downloaded each of `downloads` (paths, as e2e names them).
fn report(run: &str, downloads: &[&str]) -> Vec<u8> {
    let mut report: Value = serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/report-scenario-run.json")).unwrap()).unwrap();
    report["run"]["id"] = json!(run);
    // As e2e 0.26.1 lists a download among the artifacts of the attempt (`browser.waitForDownload`).
    report["run"]["results"][0]["attempts"][0]["artifacts"] = downloads
        .iter()
        .enumerate()
        .map(|(index, path)| {
            json!({ "id": format!("attempt:artifact:{index}"), "kind": "download", "mediaType": "application/octet-stream", "redaction": "incomplete", "producer": { "kind": "step", "stepId": "attempt:2" }, "path": path })
        })
        .collect();

    serde_json::to_vec(&report).unwrap()
}

const DOWNLOAD: &str = "scenario-orders-export-1/attempt-1/downloads/001-orders.csv";

/// A run of scenario `id` as a runner carries it out: claimed, its report posted (naming each of
/// `downloads`), each file of `uploads` (path and bytes) uploaded as an artifact, and finished.
/// Answers the job.
async fn run(hub: &Hub, id: Id, name: &str, downloads: &[&str], uploads: &[(&str, &[u8])]) -> Id {
    let (status, started) = hub.dev.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let job = started["jobId"].as_i64().unwrap();
    assert_eq!(hub.runner.post("/jobs/claim", claim("cloud")).await["job"]["id"], json!(job));
    hub.runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "step": "running" })).await;
    let (status, posted) = hub.runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={job}"), Some("application/json"), report(name, downloads)).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let run_id = posted["run"]["id"].as_i64().unwrap();

    for (path, bytes) in uploads {
        let (status, uploaded) = hub.runner.send_raw(Method::PUT, &format!("/runs/{run_id}/artifacts?path={path}"), Some("application/octet-stream"), bytes.to_vec()).await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
    }

    // The check waits for the end of the job: the runner uploads every artifact before it finishes.
    assert_eq!(hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"]["outcome"], Value::Null);
    hub.runner.post(&format!("/jobs/{job}/finish"), json!({})).await;

    job
}

/// The background thread's pass (`compare_pending`), through a gate of this test's own (the server's
/// is shared by the tests that run at the same time), waited for.
fn pending(hub: &Hub) {
    let gate = Gate::new(4);

    for started in hub_mod_e2e::result_check::compare_pending_through(&hub.app, &gate).unwrap() {
        started.join().unwrap();
    }
}

/// The check of the newest run of scenario `id`, once it has an outcome (it is compared after the
/// finish is answered).
async fn checked(hub: &Hub, id: Id) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);

    loop {
        let check = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"].clone();

        if !check["outcome"].is_null() || Instant::now() > deadline {
            return check;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_saves_its_expected_file_and_the_step_that_downloads_it_and_refuses_what_is_not_one() {
    let hub = hub().await;
    project(&hub.app, &hub.admin, "APP", false);
    let elsewhere = upload(&hub.admin, "APP", "orders.csv", b"another project's").await;

    let saved = scenario(&hub, Some(hub.expected), Some(1)).await;
    assert_eq!((saved["expectedFileId"].as_i64(), saved["expectedFile"].as_str(), saved["downloadPosition"].as_i64()), (Some(hub.expected), Some("orders.csv"), Some(1)));
    let id = saved["id"].as_i64().unwrap();
    // The list of test files counts the scenarios that expect one.
    let files = hub.dev.get("/projects/WEB/test-files").await;
    assert_eq!((files["files"][0]["expectedBy"].clone(), files["files"][0]["usedBy"].clone()), (json!(1), json!(0)));

    // The step that downloads is one of the steps; another project's file is none of this one's.
    let input = |expected: Option<Id>, download: Option<i64>| {
        json!({ "name": "Orders export", "steps": [{ "stepId": hub.open }, { "stepId": hub.export }], "expectedFileId": expected, "downloadPosition": download })
    };
    for (body, said) in [
        (input(Some(hub.expected), Some(3)), "The step that downloads the result is step 3, but the scenario has 2 steps: pick one of them, or leave it to the last step"),
        (input(Some(hub.expected), Some(0)), "The step that downloads the result is step 0, but the scenario has 2 steps: pick one of them, or leave it to the last step"),
        (input(Some(elsewhere), None), "The expected file of a scenario is one of the project's test files: pick one of them, or none"),
    ] {
        let (status, message) = hub.dev.refused(Method::PUT, &format!("/library/scenarios/{id}"), Some(body)).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, said));
    }

    // Without an expected file there is no step that downloads: a position sent with none is dropped.
    let cleared = hub.dev.put_json(&format!("/library/scenarios/{id}"), input(None, Some(2))).await;
    assert_eq!((cleared["expectedFileId"].clone(), cleared["expectedFile"].clone(), cleared["downloadPosition"].clone()), (Value::Null, Value::Null, Value::Null));
    let last = hub.dev.put_json(&format!("/library/scenarios/{id}"), input(Some(hub.expected), None)).await;
    assert_eq!((last["expectedFileId"].as_i64(), last["downloadPosition"].clone()), (Some(hub.expected), Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_step_that_downloads_the_result_waits_for_the_download() {
    let hub = hub().await;
    let first = scenario(&hub, Some(hub.expected), Some(1)).await["id"].as_i64().unwrap();
    let code = hub.dev.get(&format!("/library/scenarios/{first}/code")).await["code"].as_str().unwrap().to_string();

    // The hint about the file chooser (TEAM-88) is neither part of a step nor the test's agentContext,
    // which reaches the judges too: the config of the run's suite gives it to the acting agent (TEAM-29).
    assert!(code.contains("test(\"Orders export\", async ({ app, agent, browser }) => {"), "{code}");
    assert!(!code.contains(FILE_CHOOSER_HINT) && !code.contains("agentContext"), "{code}");
    assert!(code.contains("  await test.step(\"1. Orders\", async () => {\n    await browser.waitForDownload(() => agent.act(\"Open the list of orders\"), { timeout: 0 });\n  });\n"), "{code}");
    assert!(code.contains("  await test.step(\"2. Export\", async () => {\n    await agent.act(\"Export the orders as CSV\");\n  });\n"), "{code}");
    assert_eq!(code.matches("waitForDownload").count(), 1, "{code}");

    // By default the last step downloads it.
    let last = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let code = hub.dev.get(&format!("/library/scenarios/{last}/code")).await["code"].as_str().unwrap().to_string();
    assert!(code.contains("    await agent.act(\"Open the list of orders\");\n") && code.contains("    await browser.waitForDownload(() => agent.act(\"Export the orders as CSV\"), { timeout: 0 });\n"), "{code}");

    // A scenario without an expected result reads as before TEAM-89.
    let plain = scenario(&hub, None, None).await["id"].as_i64().unwrap();
    let code = hub.dev.get(&format!("/library/scenarios/{plain}/code")).await["code"].as_str().unwrap().to_string();
    assert!(code.contains("async ({ app, agent }) => {") && !code.contains("waitForDownload"), "{code}");

    // The run is queued with that test, and its check notes the expected file as it is now.
    let (_, started) = hub.dev.send(Method::POST, &format!("/library/scenarios/{first}/runs"), Some(json!({}))).await;
    let job = started["jobId"].as_i64().unwrap();
    let queued: String = hub.app.read(|connection| Ok(connection.query_row("SELECT code FROM e2e_job_file WHERE job_id = ?1 AND path = 'tests/scenario.e2e.ts'", [job], |row| row.get(0))?)).unwrap();
    assert!(queued.contains("await browser.waitForDownload(() => agent.act(\"Open the list of orders\"), { timeout: 0 });"), "{queued}");
    let runs = hub.dev.get(&format!("/library/scenarios/{first}/runs")).await;
    assert_eq!(
        runs[0]["resultCheck"],
        json!({ "outcome": null, "differences": [], "expectedName": "orders.csv", "expectedFileId": hub.expected, "downloadArtifactId": null, "downloadPosition": 1 })
    );
    // The expected file is not handed to the runner (no test files at all): the model never sees it.
    assert_eq!(hub.runner.post("/jobs/claim", claim("cloud")).await["testFiles"], Value::Null);
    // A run of a scenario without an expected result has no check.
    hub.dev.send(Method::POST, &format!("/library/scenarios/{plain}/runs"), Some(json!({}))).await;
    assert_eq!(hub.dev.get(&format!("/library/scenarios/{plain}/runs")).await[0]["resultCheck"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_downloaded_file_is_compared_with_the_expected_one_once_the_job_has_ended() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();

    // The same file: it matches, and the check names the artifact compared.
    run(&hub, id, "run-matches", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    let check = checked(&hub, id).await;
    assert_eq!((check["outcome"].as_str(), check["differences"].clone()), (Some("matches"), json!([])), "{check}");
    let artifact = check["downloadArtifactId"].as_i64().expect("the artifact compared");
    assert_eq!(hub.dev.request(Method::GET, &format!("/artifacts/{artifact}"), &[], Vec::new()).await.2, ORDERS);

    // Another file: it differs, and says how; the last download of the attempt is the one compared.
    let earlier = "scenario-orders-export-1/attempt-1/downloads/000-draft.csv";
    let other = b"id;total\n1;120.00\n2;81.00\n";
    run(&hub, id, "run-differs", &[earlier, DOWNLOAD], &[(earlier, ORDERS), (DOWNLOAD, other)]).await;
    let check = checked(&hub, id).await;
    assert_eq!((check["outcome"].as_str(), check["differences"].clone()), (Some("differs"), json!(["the content differs (26 bytes instead of 26)"])), "{check}");

    // A report that names no download: the app downloaded nothing.
    run(&hub, id, "run-nothing", &[], &[]).await;
    let check = checked(&hub, id).await;
    assert_eq!((check["outcome"].as_str(), check["differences"].clone()), (Some("missing"), json!(["The app downloaded no file in the run"])), "{check}");

    // One whose file never reached team-hub (past a runner's limit, an upload that failed).
    run(&hub, id, "run-not-uploaded", &[DOWNLOAD], &[]).await;
    let check = checked(&hub, id).await;
    assert_eq!(check["differences"], json!(["The file the app downloaded did not reach team-hub, so it was not compared"]), "{check}");

    // A job that ends without a report is missing its file at once, in the write that ends it.
    let (_, started) = hub.dev.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({}))).await;
    let job = started["jobId"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim("cloud")).await;
    hub.runner.post(&format!("/jobs/{job}/finish"), json!({ "error": "The browser crashed" })).await;
    let runs = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await;
    assert_eq!(runs[0]["jobId"], json!(job));
    assert_eq!(
        (runs[0]["resultCheck"]["outcome"].as_str(), runs[0]["resultCheck"]["differences"].clone()),
        (Some("missing"), json!(["The run ended without a report, so there is no downloaded file to compare"]))
    );
    // So does one cancelled while it waits for a runner.
    let (_, started) = hub.dev.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({}))).await;
    let job = started["jobId"].as_i64().unwrap();
    hub.dev.post(&format!("/jobs/{job}/cancel"), json!({})).await;
    assert_eq!(hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"]["outcome"], json!("missing"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_left_behind_is_compared_by_the_background_work_and_written_once() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let job = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    let check = checked(&hub, id).await;
    assert_eq!(check["outcome"], json!("matches"));

    // Comparing again leaves a decided check as it is.
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET differences = '[\"kept\"]' WHERE job_id = ?1", [job])?)).unwrap();
    pending(&hub);
    hub_mod_e2e::result_check::compare_job(&hub.app, job).unwrap();
    assert_eq!(checked(&hub, id).await["differences"], json!(["kept"]));

    // A job that ended with a report and was never compared (the server stopped in between) is, but
    // not while its organization is suspended (TEAM-178).
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, differences = '[]', download_artifact_id = NULL, compare_started_at = NULL WHERE job_id = ?1", [job])?)).unwrap();
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE organization SET suspended_at = '2026-01-01T00:00:00.000Z' WHERE id = 1", [])?)).unwrap();
    pending(&hub);
    hub_mod_e2e::result_check::compare_job(&hub.app, job).unwrap();
    assert_eq!(hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"]["outcome"], Value::Null);
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE organization SET suspended_at = NULL WHERE id = 1", [])?)).unwrap();
    pending(&hub);
    let runs = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await;
    assert_eq!(runs[0]["resultCheck"]["outcome"], json!("matches"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_background_pass_starts_no_more_comparisons_than_free_slots_and_never_waits_for_one() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let first = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    let second = run(&hub, id, "run-2", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    let undecided = |job: Id| {
        hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, differences = '[]', download_artifact_id = NULL, compare_started_at = NULL WHERE job_id = ?1", [job])?)).unwrap();
    };
    let outcomes = || {
        hub.app
            .db
            .read(|connection| hub_app::db::query_all(connection, "SELECT outcome FROM e2e_scenario_run_check WHERE job_id IN (?1, ?2) ORDER BY job_id", [first, second], |row| row.get::<_, Option<String>>(0)))
            .unwrap()
    };
    // The first run's own comparison may still be on its way.
    let deadline = Instant::now() + Duration::from_secs(20);
    while outcomes().contains(&None) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }

    // Both await a comparison, as after a restart; the server's comparisons hold every slot but one.
    undecided(first);
    undecided(second);
    let gate = Gate::new(2);
    let busy = gate.try_take().unwrap();

    // One is started, the other left for the next pass: nothing waits for a slot.
    let started = hub_mod_e2e::result_check::compare_pending_through(&hub.app, &gate).unwrap();
    assert_eq!(started.len(), 1);
    started.into_iter().for_each(|thread| thread.join().unwrap());
    assert_eq!(outcomes(), vec![Some("matches".to_string()), None]);

    // With no slot free the pass starts none and returns at once; the check is not counted as started.
    let other = gate.try_take().unwrap();
    let begun = Instant::now();
    assert!(hub_mod_e2e::result_check::compare_pending_through(&hub.app, &gate).unwrap().is_empty());
    assert!(begun.elapsed() < Duration::from_secs(5));
    let started_at: Option<String> =
        hub.app.db.read(|connection| hub_app::db::query_one(connection, "SELECT compare_started_at FROM e2e_scenario_run_check WHERE job_id = ?1", [second], |row| row.get(0))).unwrap().flatten();
    assert_eq!(started_at, None);

    // Once one is given back, the next pass compares the rest.
    drop((busy, other));
    let started = hub_mod_e2e::result_check::compare_pending_through(&hub.app, &gate).unwrap();
    assert_eq!(started.len(), 1);
    started.into_iter().for_each(|thread| thread.join().unwrap());
    assert_eq!(outcomes(), vec![Some("matches".to_string()), Some("matches".to_string())]);
    assert_eq!(gate.free(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comparison_at_the_end_of_a_job_waits_for_a_free_slot_before_it_counts_as_started() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let job = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    checked(&hub, id).await;
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, differences = '[]', download_artifact_id = NULL, compare_started_at = NULL WHERE job_id = ?1", [job])?)).unwrap();
    let state = || {
        hub.app
            .db
            .read(|connection| {
                hub_app::db::query_one(connection, "SELECT outcome, compare_started_at FROM e2e_scenario_run_check WHERE job_id = ?1", [job], |row| {
                    Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?))
                })
            })
            .unwrap()
            .unwrap()
    };
    // Every slot is held by other comparisons.
    let gate = Gate::new(1);
    let busy = gate.try_take().unwrap();
    let comparing = {
        let (app, gate) = (hub.app.clone(), gate.clone());
        std::thread::spawn(move || hub_mod_e2e::result_check::compare_job_through(&app, job, &gate).unwrap())
    };

    std::thread::sleep(Duration::from_millis(400));
    assert!(!comparing.is_finished(), "it compared past a full gate");
    // Waiting is not comparing: a restart now would compare it, not call it stopped mid-comparison.
    assert_eq!(state(), (None, None));

    drop(busy);
    comparing.join().unwrap();
    assert_eq!(state().0.as_deref(), Some("matches"));
    assert_eq!(gate.free(), 1);

    // A job with nothing left to compare takes no slot, however full the gate.
    let _busy = gate.try_take().unwrap();
    hub_mod_e2e::result_check::compare_job_through(&hub.app, job, &gate).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expected_file_in_use_is_not_deleted_and_a_check_keeps_its_name() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();

    // A scenario expects it.
    let (status, refused) = hub.dev.send(Method::DELETE, &format!("/test-files/{}", hub.expected), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        (refused["error"]["code"].as_str(), refused["error"]["message"].as_str()),
        (Some("test_file_in_use"), Some("This test file is the expected result of scenarios (1): take it out of each of them before deleting it"))
    );

    // A run that has not been compared yet needs it, though the scenario no longer does.
    let (_, started) = hub.dev.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({}))).await;
    let job = started["jobId"].as_i64().unwrap();
    hub.dev.put_json(&format!("/library/scenarios/{id}"), json!({ "name": "Orders export", "steps": [{ "stepId": hub.open }, { "stepId": hub.export }] })).await;
    let (status, message) = hub.dev.refused(Method::DELETE, &format!("/test-files/{}", hub.expected), None).await;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::CONFLICT, "A scenario's run that has not ended yet needs this test file: wait until it ends, or cancel it, before deleting the file")
    );

    // Once its run is decided the file goes, and the check keeps its name.
    hub.dev.post(&format!("/jobs/{job}/cancel"), json!({})).await;
    hub.dev.delete(&format!("/test-files/{}", hub.expected)).await;
    let check = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"].clone();
    assert_eq!((check["expectedName"].as_str(), check["expectedFileId"].clone(), check["outcome"].as_str()), (Some("orders.csv"), Value::Null, Some("missing")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_whose_expected_file_is_gone_by_its_comparison_says_so() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let job = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    checked(&hub, id).await;

    // As if the file had gone before the comparison (a project's files deleted with it from disk).
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, expected_file_id = NULL, compare_started_at = NULL WHERE job_id = ?1", [job])?)).unwrap();
    hub_mod_e2e::result_check::compare_job(&hub.app, job).unwrap();
    let check = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"].clone();
    assert_eq!((check["outcome"].as_str(), check["differences"].clone()), (Some("unreadable"), json!(["The expected file was deleted, so nothing was compared"])));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comparison_the_server_stopped_in_is_not_started_again_and_is_unreadable_once_it_starts() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let job = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    checked(&hub, id).await;

    // As if the server had stopped while it compared the files, perhaps taken down by them.
    hub.app
        .db
        .write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, differences = '[]', download_artifact_id = NULL, compare_started_at = '2026-12-09T10:00:00Z' WHERE job_id = ?1", [job])?))
        .unwrap();
    pending(&hub);
    hub_mod_e2e::result_check::compare_job(&hub.app, job).unwrap();
    assert_eq!(hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"]["outcome"], Value::Null);

    // When the server starts again, it is decided without comparing the files again.
    hub_mod_e2e::result_check::abandon_unfinished(&hub.app).unwrap();
    let check = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"].clone();
    assert_eq!(
        (check["outcome"].as_str(), check["differences"].clone()),
        (Some("unreadable"), json!(["The comparison of the files did not finish: the server stopped while it compared them"]))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloaded_file_larger_than_is_compared_is_unreadable() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let job = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    checked(&hub, id).await;

    // As if the artifact were one byte past what is compared.
    hub.app
        .db
        .write(|tx| {
            tx.execute("UPDATE e2e_artifact SET size = ?2 WHERE id = (SELECT download_artifact_id FROM e2e_scenario_run_check WHERE job_id = ?1)", rusqlite::params![job, 100 * 1024 * 1024 + 1])?;
            Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, differences = '[]', compare_started_at = NULL WHERE job_id = ?1", [job])?)
        })
        .unwrap();
    hub_mod_e2e::result_check::compare_job(&hub.app, job).unwrap();
    let check = hub.dev.get(&format!("/library/scenarios/{id}/runs")).await[0]["resultCheck"].clone();
    assert_eq!((check["outcome"].as_str(), check["differences"].clone()), (Some("unreadable"), json!(["The downloaded file is larger than 100 MB, too large to compare"])));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expected_file_a_run_that_ended_is_still_compared_with_is_not_deleted_and_says_so() {
    let hub = hub().await;
    let id = scenario(&hub, Some(hub.expected), None).await["id"].as_i64().unwrap();
    let job = run(&hub, id, "run-1", &[DOWNLOAD], &[(DOWNLOAD, ORDERS)]).await;
    checked(&hub, id).await;
    hub.dev.put_json(&format!("/library/scenarios/{id}"), json!({ "name": "Orders export", "steps": [{ "stepId": hub.open }, { "stepId": hub.export }] })).await;

    // The job has ended, and its result is not compared yet.
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_scenario_run_check SET outcome = NULL, differences = '[]', compare_started_at = NULL WHERE job_id = ?1", [job])?)).unwrap();
    let (status, message) = hub.dev.refused(Method::DELETE, &format!("/test-files/{}", hub.expected), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "A scenario run's result is still being compared with this test file: try again in a moment"));

    // Once it is compared, the file goes.
    hub_mod_e2e::result_check::compare_job(&hub.app, job).unwrap();
    hub.dev.delete(&format!("/test-files/{}", hub.expected)).await;
}

/// A scenario's run asked for in a session of the organization's identity provider (TEAM-220) waits once
/// that provider is gone, as every job of such a session does.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_a_confined_session_started_is_offered_to_no_runner_once_the_identity_provider_is_gone() {
    let hub = hub().await;
    let id = scenario(&hub, None, None).await["id"].clone();
    let start = async |who: &Client| who.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({}))).await.1["jobId"].clone();
    let inside = let_in(&hub.app, &hub.dev);
    let (_waiting, with_password) = (start(&inside).await, start(&hub.dev).await);

    provider_gone(&hub.app);
    assert_eq!(hub.runner.post("/jobs/claim", claim("cloud")).await["job"]["id"], with_password);
    assert_eq!(hub.runner.post("/jobs/claim", claim("cloud")).await, Value::Null);
}
