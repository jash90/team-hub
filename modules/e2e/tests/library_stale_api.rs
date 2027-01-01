//! Known paths that may no longer work (TEAM-29, `docs/e2e-jobs.md` → "Known paths that may no
//! longer work"): a step of the library whose last use, in a scenario's run or an exploration,
//! failed is marked in the library and in the brief of the next exploration, until a later use
//! passes. A use that ended without a verdict on the path (blocked, not run) changes nothing, nor
//! does a report of an older use that arrives late. The mark is no change of the step.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{connect_repo, person, project, test_app_also, with_suite, Client};
use hub_app::{ApiResult, App, ModelPrices, Module, ModuleMeta, OrgModel};
use hub_core::{Id, Role};
use hub_mod_e2e::brief::STALE_NOTE;
use rusqlite::Connection;
use serde_json::{json, Value};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const KEY: &str = "sk-org-model-key-0123456789";
/// An exploration of five steps: "Cart quantities" passed, "Discount code" failed, "Saved account"
/// blocked, "Checkout" passed, "Order history" exhausted.
const EXPLORATION: &str = include_str!("fixtures/report-explore-findings.json");
/// A runner of today: it runs scenarios composed in team-hub and hands an exploration its brief.
const TODAY: [&str; 9] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "explore-brief"];

/// The organization's model as the agents module keeps it, with a key.
#[derive(Default)]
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
            api_key: Some(KEY.to_string()),
            cap_reached: false,
        }))
    }

    fn model_prices(&self, _app: &App, _connection: &Connection, _org_id: Id, _provider: &str, _model: &str) -> ApiResult<Option<ModelPrices>> {
        Ok(Some(ModelPrices { input: 3.0, cached_input: 0.3, cache_write: 3.75, output: 15.0 }))
    }
}

struct Hub {
    app: App,
    dev: Client,
    runner: Client,
}

/// Projects WEB and APP with an app, a test account `admin` in WEB; a member and a runner's person.
async fn hub() -> Hub {
    let app = test_app_also(Arc::new(ModelKeeper));
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);

    for key in ["WEB", "APP"] {
        project(&app, &admin, key, false);
    }
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": APP_URL, "accounts": [{ "name": "admin", "login": "ada@example.test", "password": "correct horse battery" }] })).await;
    connect_repo(&app, "APP", "acme/app");
    admin.put_json("/projects/APP/settings", json!({ "repo": "acme/app", "appUrl": APP_URL })).await;
    with_suite(&app, "APP");

    Hub { app, dev, runner }
}

async fn new_step(who: &Client, key: &str, title: &str, instruction: &str) -> Id {
    who.post(&format!("/projects/{key}/library/steps"), json!({ "title": title, "instruction": instruction })).await["step"]["id"].as_i64().expect("a step")
}

/// Step `id` of the library of project `key`, as the library lists it.
async fn step(who: &Client, key: &str, id: Id) -> Value {
    who.get(&format!("/projects/{key}/library/steps")).await["steps"].as_array().unwrap().iter().find(|step| step["id"] == json!(id)).expect("the step").clone()
}

/// The mark of step `id`: when its failed use was and in which run.
async fn mark(who: &Client, key: &str, id: Id) -> (Option<String>, Option<i64>) {
    let step = step(who, key, id).await;

    (step["staleAt"].as_str().map(str::to_string), step["staleRunId"].as_i64())
}

fn claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": TODAY })
}

/// The report of the fixture `report-scenario-run.json` as run `id`, with its step "2. Pay" ended
/// as `pay` at `at`. Its step "1. Zaloguj jako admin" passed; the scenario's third step has no step
/// in it: it did not run.
fn scenario_report(id: &str, pay: &str, at: &str) -> Value {
    let mut report: Value = serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/report-scenario-run.json")).expect("the fixture")).unwrap();
    report["run"]["id"] = json!(id);
    let steps = report["run"]["results"][0]["attempts"][0]["steps"].as_array_mut().unwrap();
    let paid = steps.iter_mut().find(|step| step["label"] == "2. Pay").expect("the step of Pay");
    paid["status"] = json!(pay);
    paid["startedAt"] = json!(at);

    report
}

/// Runs scenario `scenario` on the runner, which posts `report` for it; the run's id.
async fn run_scenario(hub: &Hub, scenario: Id, report: &Value) -> i64 {
    let (status, started) = hub.dev.send(Method::POST, &format!("/library/scenarios/{scenario}/runs"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let job = started["jobId"].as_i64().expect("a job");
    let claimed = hub.runner.post("/jobs/claim", claim("cloud")).await;
    assert_eq!(claimed["job"]["id"], json!(job), "{claimed}");
    hub.runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "step": "running" })).await;
    let (status, posted) = hub.runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={job}"), Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    hub.runner.post(&format!("/jobs/{job}/finish"), json!({})).await;

    posted["run"]["id"].as_i64().expect("a run")
}

/// `EXPLORATION` as run `id` of project `key`, each step starting `minutes` minutes into the hour
/// at `hour`, with its step "Discount code" ended as `discount`.
async fn explored(who: &Client, key: &str, id: &str, hour: u32, discount: &str) -> i64 {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!(id);
    report["run"]["startedAt"] = json!(format!("2026-12-08T{hour:02}:00:00.000Z"));
    for (minute, step) in report["run"]["explore"]["steps"].as_array_mut().unwrap().iter_mut().enumerate() {
        step["startedAt"] = json!(format!("2026-12-08T{hour:02}:{minute:02}:00.000Z"));
        if step["title"] == "Discount code" {
            step["status"] = json!(discount);
        }
    }
    let (status, posted) = who.send_raw(Method::POST, &format!("/projects/{key}/runs"), Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    posted["run"]["id"].as_i64().expect("a run")
}

/// The brief a runner is handed for a new exploration of project `key`.
async fn brief(hub: &Hub, key: &str) -> String {
    let job = hub.dev.post(&format!("/projects/{key}/jobs"), json!({ "kind": "explore", "goal": "Explore the cart" })).await["id"].as_i64().expect("a job");
    let claimed = hub.runner.post("/jobs/claim", claim("explorer")).await;
    assert_eq!(claimed["job"]["id"], json!(job), "{claimed}");
    let brief = claimed["brief"].as_str().unwrap_or_default().to_string();
    // Stopped before it explored anything, so the runner is free for the next job.
    hub.dev.post(&format!("/jobs/{job}/cancel"), json!({})).await;
    assert_eq!(hub.runner.post(&format!("/jobs/{job}/finish"), json!({})).await["state"], "cancelled");

    brief
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_whose_last_use_in_a_scenarios_run_failed_is_marked_until_a_later_use_passes() {
    let hub = hub().await;
    let pay = new_step(&hub.dev, "WEB", "Pay", "Pay with the card").await;
    let receipt = new_step(&hub.dev, "WEB", "Receipt", "Open the receipt").await;
    let library = hub.dev.get("/projects/WEB/library/steps").await;
    let sign_in = library["steps"].as_array().unwrap().iter().find(|step| step["kind"] == "sign_in").unwrap()["id"].as_i64().unwrap();
    let scenario = hub
        .dev
        .post(
            "/projects/WEB/library/scenarios",
            json!({ "name": "Checkout", "description": "", "steps": [{ "stepId": sign_in, "account": "admin" }, { "stepId": pay }, { "stepId": receipt }] }),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let before = step(&hub.dev, "WEB", pay).await;

    // Paying failed: the path may no longer work. Signing in passed, and the receipt did not run.
    let failed = run_scenario(&hub, scenario, &scenario_report("scenario-1", "failed", "2026-12-09T10:00:22.700Z")).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (Some("2026-12-09T10:00:22.700Z".to_string()), Some(failed)));
    assert_eq!(mark(&hub.dev, "WEB", sign_in).await, (None, None));
    assert_eq!(mark(&hub.dev, "WEB", receipt).await, (None, None));
    // The mark is no change of the step.
    let after = step(&hub.dev, "WEB", pay).await;
    assert_eq!((&after["version"], &after["updatedAt"], &after["title"]), (&before["version"], &before["updatedAt"], &before["title"]));
    // The next exploration is told so.
    let told = brief(&hub, "WEB").await;
    assert!(told.contains(&format!("- Pay{STALE_NOTE}\n")) || told.ends_with(&format!("- Pay{STALE_NOTE}")), "{told}");
    assert!(told.contains("- Receipt") && !told.contains(&format!("- Receipt{STALE_NOTE}")), "{told}");

    // Blocked before a verdict on the path: no change.
    run_scenario(&hub, scenario, &scenario_report("scenario-2", "blocked", "2026-12-09T11:00:00.000Z")).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (Some("2026-12-09T10:00:22.700Z".to_string()), Some(failed)));

    // A later use passed: the mark is cleared.
    run_scenario(&hub, scenario, &scenario_report("scenario-3", "passed", "2026-12-09T12:00:00.000Z")).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (None, None));
    assert!(!brief(&hub, "WEB").await.contains(STALE_NOTE));

    // The report of an older use that failed, arriving late, does not undo it.
    run_scenario(&hub, scenario, &scenario_report("scenario-4", "failed", "2026-12-09T09:00:00.000Z")).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (None, None));

    // A newer one that failed marks it again.
    let again = run_scenario(&hub, scenario, &scenario_report("scenario-5", "failed", "2026-12-09T13:00:00+01:00")).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (Some("2026-12-09T12:00:00.000Z".to_string()), Some(again)));

    // Changing the step keeps the mark: only a use that passes clears it.
    hub.dev.put_json(&format!("/library/steps/{pay}"), json!({ "title": "Pay", "instruction": "Pay with the card, then wait for the receipt" })).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await.1, Some(again));

    // The run deleted, the mark stays, without its run.
    hub.app.db.write(|tx| Ok(tx.execute("DELETE FROM e2e_run WHERE id = ?1", [again])?)).unwrap();
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (Some("2026-12-09T12:00:00.000Z".to_string()), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scenarios_runs_from_before_the_marks_were_kept_leave_theirs() {
    let hub = hub().await;
    let pay = new_step(&hub.dev, "WEB", "Pay", "Pay with the card").await;
    let receipt = new_step(&hub.dev, "WEB", "Receipt", "Open the receipt").await;
    let library = hub.dev.get("/projects/WEB/library/steps").await;
    let sign_in = library["steps"].as_array().unwrap().iter().find(|step| step["kind"] == "sign_in").unwrap()["id"].as_i64().unwrap();
    let scenario = hub
        .dev
        .post(
            "/projects/WEB/library/scenarios",
            json!({ "name": "Checkout", "description": "", "steps": [{ "stepId": sign_in, "account": "admin" }, { "stepId": pay }, { "stepId": receipt }] }),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    // The newest use failed, at 10:00 UTC written with an offset; one that passed, run later but
    // used earlier, is older.
    let failed = run_scenario(&hub, scenario, &scenario_report("scenario-1", "failed", "2026-12-09T11:00:00+01:00")).await;
    run_scenario(&hub, scenario, &scenario_report("scenario-2", "passed", "2026-12-09T09:30:00.000Z")).await;

    // As a database from before: no marks, then the migration's backfill.
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE e2e_library_step SET verdict_at = NULL, stale_at = NULL, stale_run_id = NULL", [])?)).unwrap();
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (None, None));
    hub.app.db.write(|tx| Ok(tx.execute_batch(hub_mod_e2e::stale::BACKFILL)?)).unwrap();

    assert_eq!(mark(&hub.dev, "WEB", pay).await, (Some("2026-12-09T10:00:00.000Z".to_string()), Some(failed)));
    assert_eq!(mark(&hub.dev, "WEB", sign_in).await, (None, None));
    let verdicts: Vec<(i64, Option<String>)> = hub
        .app
        .read(|connection| hub_app::db::query_all(connection, "SELECT id, verdict_at FROM e2e_library_step WHERE id IN (?1, ?2) ORDER BY id", [sign_in, receipt], |row| Ok((row.get(0)?, row.get(1)?))))
        .unwrap();
    // Signing in passed in both, the receipt never ran.
    assert_eq!(verdicts, vec![(sign_in, Some("2026-12-09T10:00:01.600Z".to_string())), (receipt, None)]);

    // A use after it passes, as with marks kept all along.
    run_scenario(&hub, scenario, &scenario_report("scenario-3", "passed", "2026-12-09T12:00:00.000Z")).await;
    assert_eq!(mark(&hub.dev, "WEB", pay).await, (None, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_step_named_as_a_step_of_the_library_is_a_use_of_it() {
    let hub = hub().await;
    // Named in another case and with punctuation: folded, the title of the step that failed.
    let discount = new_step(&hub.dev, "WEB", "discount CODE!", "Apply the code SAVE10").await;
    let checkout = new_step(&hub.dev, "WEB", "Checkout", "Go through the checkout").await;
    let account = new_step(&hub.dev, "WEB", "Saved account", "Open the saved account").await;
    let unused = new_step(&hub.dev, "WEB", "Apply a discount code", "Like the failed one, but not it").await;
    // Another project's step of the same title is none of WEB's.
    let elsewhere = new_step(&hub.dev, "APP", "Discount code", "Apply the code SAVE10").await;
    let before = step(&hub.dev, "WEB", discount).await;

    // "Discount code" failed, "Checkout" passed, "Saved account" was blocked; a step only like a
    // library step is no use of it.
    let first = explored(&hub.dev, "WEB", "explore-1", 10, "failed").await;
    assert_eq!(mark(&hub.dev, "WEB", discount).await, (Some("2026-12-08T10:01:00.000Z".to_string()), Some(first)));
    for id in [checkout, account, unused] {
        assert_eq!(mark(&hub.dev, "WEB", id).await, (None, None), "{id}");
    }
    assert_eq!(mark(&hub.dev, "APP", elsewhere).await, (None, None));
    let after = step(&hub.dev, "WEB", discount).await;
    assert_eq!((&after["version"], &after["updatedAt"]), (&before["version"], &before["updatedAt"]));
    let told = brief(&hub, "WEB").await;
    assert!(told.contains(&format!("- discount CODE!{STALE_NOTE}")), "{told}");
    assert!(!told.contains(&format!("- Apply a discount code{STALE_NOTE}")), "{told}");

    // An exploration that started earlier, posted late, changes nothing.
    explored(&hub.dev, "WEB", "explore-0", 8, "passed").await;
    assert_eq!(mark(&hub.dev, "WEB", discount).await.1, Some(first));

    // A later exploration in which it passed clears the mark.
    explored(&hub.dev, "WEB", "explore-2", 11, "passed").await;
    assert_eq!(mark(&hub.dev, "WEB", discount).await, (None, None));
    assert!(!brief(&hub, "WEB").await.contains(STALE_NOTE));
}
