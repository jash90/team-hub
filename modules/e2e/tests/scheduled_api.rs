//! Explorations and scenario runs on the schedule (TEAM-26, `docs/e2e-jobs.md` → "On the
//! schedule"): the kinds `e2e.explore` and `e2e.scenario`, the project's choices their forms
//! offer (`choice` fields), and how a task hears that its job ended. The schedule is driven
//! through its services, as its routes call them; the "runner" is this test posting what it
//! would, and the organization's model is the stand-in `ModelKeeper`.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{member, person, person_in, project, test_app_also, Client};
use hub_app::access::project_access;
use hub_app::services::schedule::{self, NewTask};
use hub_app::{ApiError, ApiResult, App, KnownModel, ModelPrices, Module, ModuleMeta, OrgModel};
use hub_core::schedule::{ScheduledTask, TaskFieldType, TaskOption, TaskSlot, TaskState};
use hub_core::{Id, ProjectRole, Role};
use hub_mod_e2e::file_chooser::FILE_CHOOSER_HINT;
use rusqlite::Connection;
use serde_json::{json, Value};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const KEY: &str = "sk-org-model-key-0123456789";
/// A runner of today: it explores, makes a suite of its own and runs scenarios composed in team-hub.
const TODAY: [&str; 9] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "explore-brief"];
/// An exploration of six findings: four issues and two warnings.
const FINDINGS_REPORT: &str = include_str!("fixtures/report-explore-findings.json");

/// The organization's model as the agents module keeps it: a key unless `no_key`, its month's
/// budget spent when `cap_reached`, and two models to pick from.
#[derive(Default)]
struct ModelKeeper {
    no_key: Mutex<bool>,
    cap_reached: Mutex<bool>,
}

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
            models: vec![
                KnownModel { id: "claude-sonnet-5-5".into(), name: "Claude Sonnet 5.5".into() },
                KnownModel { id: "claude-opus-5-5".into(), name: "Claude Opus 5.5".into() },
            ],
            catalog: false,
            api_key: (!*self.no_key.lock().unwrap()).then(|| KEY.to_string()),
            cap_reached: *self.cap_reached.lock().unwrap(),
        }))
    }

    fn model_prices(&self, _app: &App, _connection: &Connection, _org_id: Id, _provider: &str, _model: &str) -> ApiResult<Option<ModelPrices>> {
        Ok(Some(ModelPrices { input: 3.0, cached_input: 0.3, cache_write: 3.75, output: 15.0 }))
    }
}

struct Hub {
    app: App,
    keeper: Arc<ModelKeeper>,
    admin: Client,
    dev: Client,
    viewer: Client,
    runner: Client,
    web: Id,
    /// Scenario "Checkout" of WEB: sign in as admin, pay, open the receipt (`report-scenario-run.json`).
    checkout: Id,
    /// Scenario "Address" of WEB, and "Login" of project API.
    address: Id,
    login: Id,
}

async fn new_step(who: &Client, key: &str, title: &str, instruction: &str) -> Id {
    who.post(&format!("/projects/{key}/library/steps"), json!({ "title": title, "instruction": instruction })).await["step"]["id"].as_i64().expect("a step")
}

async fn sign_in_step(who: &Client, key: &str) -> Id {
    let library = who.get(&format!("/projects/{key}/library/steps")).await;

    library["steps"].as_array().unwrap().iter().find(|step| step["kind"] == "sign_in").expect("the login step")["id"].as_i64().unwrap()
}

/// Projects WEB and API with an app and a test account `admin` each; WEB with the scenarios
/// "Checkout" and "Address", API with "Login". A member, a viewer of WEB and a runner's person.
async fn hub() -> Hub {
    let keeper = Arc::new(ModelKeeper::default());
    let app = test_app_also(keeper.clone());
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    let web = project(&app, &admin, "WEB", false);
    project(&app, &admin, "API", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);

    for key in ["WEB", "API"] {
        admin
            .put_json(
                &format!("/projects/{key}/settings"),
                json!({
                    "appUrl": APP_URL,
                    "secrets": { "CARD": "4242-4242-4242-4242" },
                    "accounts": [{ "name": "admin", "login": "ada@example.test", "password": "correct horse battery" }],
                }),
            )
            .await;
    }

    let pay = new_step(&dev, "WEB", "Pay", "Pay with the card {{CARD}} and check that {{CARD}} is masked").await;
    let receipt = new_step(&dev, "WEB", "Receipt", "Open the receipt").await;
    let sign_in = sign_in_step(&dev, "WEB").await;
    let checkout = dev
        .post(
            "/projects/WEB/library/scenarios",
            json!({ "name": "Checkout", "steps": [{ "stepId": sign_in, "account": "admin" }, { "stepId": pay }, { "stepId": receipt }] }),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let address = dev.post("/projects/WEB/library/scenarios", json!({ "name": "address", "steps": [{ "stepId": receipt }] })).await["id"].as_i64().unwrap();
    let api_sign_in = sign_in_step(&dev, "API").await;
    let login = dev.post("/projects/API/library/scenarios", json!({ "name": "Login", "steps": [{ "stepId": api_sign_in, "account": "admin" }] })).await["id"].as_i64().unwrap();

    Hub { app, keeper, admin, dev, viewer, runner, web, checkout, address, login }
}

fn new_task(hub: &Hub, who: &Client, kind: &str, config: Value, slot: TaskSlot, enabled: bool) -> ApiResult<ScheduledTask> {
    hub.app.write(who.user.actor(), |tx| {
        let access = project_access(tx, &who.user, "WEB")?;
        let new = NewTask { kind: kind.to_string(), name: format!("Scheduled {kind}"), config: config.as_object().unwrap().clone(), slot, enabled: Some(enabled) };

        schedule::create(&hub.app, tx, &who.user, &access, &new)
    })
}

fn made(hub: &Hub, kind: &str, config: Value) -> Id {
    new_task(hub, &hub.admin, kind, config, TaskSlot::OnDemand, true).expect("a task").id
}

fn refusal(result: ApiResult<ScheduledTask>) -> (StatusCode, String) {
    let error: ApiError = result.expect_err("a refusal");

    (error.status, error.message)
}

fn task(hub: &Hub, id: Id) -> ScheduledTask {
    hub.app.read(|connection| schedule::list(&hub.app, connection, hub.web)).unwrap().into_iter().find(|task| task.id == id).expect("the task")
}

fn options(hub: &Hub, who: &Client, key: &str, kind: &str, field: &str) -> ApiResult<Vec<TaskOption>> {
    hub.app.read(|connection| schedule::field_options(&hub.app, connection, &who.user, key, kind, field))
}

fn values(options: &[TaskOption]) -> Vec<(&str, &str)> {
    options.iter().map(|option| (option.value.as_str(), option.label.as_str())).collect()
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

/// Presses the task's button and waits until the job it queues is there to be claimed.
async fn claimed(hub: &Hub, id: Id) -> Value {
    assert_eq!(schedule::run_task(&hub.app, &hub.admin.user, id).expect("the task runs").state, TaskState::Running);

    for _ in 0..200 {
        let claim = hub.runner.post("/jobs/claim", json!({ "runnerId": "cloud", "runnerName": "Cloud runner", "interactive": false, "kinds": TODAY })).await;

        if !claim.is_null() {
            return claim;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the task queued no job");
}

/// Presses the task's button and waits until its attempt is over.
async fn settled(hub: &Hub, id: Id) -> ScheduledTask {
    schedule::run_task(&hub.app, &hub.admin.user, id).expect("the task runs");

    for _ in 0..200 {
        let seen = task(hub, id);

        if seen.state != TaskState::Running {
            return seen;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the task never settled");
}

/// Reports the run of job `id` with `report` and finishes it, as a runner does.
async fn report(hub: &Hub, id: i64, report: Vec<u8>) -> Value {
    hub.runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "running" })).await;
    let (status, posted) = hub.runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), report).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(hub.runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    posted
}

/// The exploration of six findings as run `run_id`, changed by `change`.
fn exploration_report(run_id: &str, change: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut report: Value = serde_json::from_str(FINDINGS_REPORT).expect("the fixture");
    report["run"]["id"] = json!(run_id);
    change(&mut report);

    report.to_string().into_bytes()
}

/// Presses the task's button, cancels the job it queued once a runner has it, and lets the runner
/// stop: the task's attempt is over.
async fn cancelled(hub: &Hub, id: Id) -> ScheduledTask {
    let job_id = claimed(hub, id).await["job"]["id"].as_i64().unwrap();
    assert_eq!(hub.dev.post(&format!("/jobs/{job_id}/cancel"), json!({})).await["cancelRequested"], true);
    assert_eq!(hub.runner.post(&format!("/jobs/{job_id}/finish"), json!({})).await["state"], "cancelled");

    task(hub, id)
}

fn scenario_report() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/report-scenario-run.json")).expect("the fixture")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_and_a_scenario_run_are_kinds_whose_choices_are_the_projects() {
    let hub = hub().await;
    let kinds = hub_mod_e2e::scheduled::kinds();
    let fields = |id: &str| -> Vec<(String, TaskFieldType, bool)> {
        kinds.iter().find(|kind| kind.id == id).expect("the kind").fields.iter().map(|field| (field.name.clone(), field.kind, field.required)).collect()
    };
    assert_eq!(
        fields("e2e.explore"),
        [
            ("goal".to_string(), TaskFieldType::Textarea, true),
            ("session".to_string(), TaskFieldType::Choice, false),
            ("model".to_string(), TaskFieldType::Choice, false),
            ("withoutBrief".to_string(), TaskFieldType::Boolean, false),
            ("onRunner".to_string(), TaskFieldType::Text, false),
        ]
    );
    assert_eq!(fields("e2e.scenario"), [("scenario".to_string(), TaskFieldType::Choice, true), ("onRunner".to_string(), TaskFieldType::Text, false)]);

    // A project with no accounts or no scenarios is told where they are made.
    let empty_hint = |id: &str, name: &str| -> Option<String> {
        kinds.iter().find(|kind| kind.id == id).expect("the kind").fields.iter().find(|field| field.name == name).expect("the field").empty_hint.clone()
    };
    assert_eq!(
        empty_hint("e2e.explore", "session").as_deref(),
        Some("The project has no test accounts: a project administrator adds them in Project settings → Tests.")
    );
    assert_eq!(empty_hint("e2e.scenario", "scenario").as_deref(), Some("The project has no scenarios yet: add one in Tests → Scenarios from steps."));

    // The project's test accounts, the models of the organization's provider (by name, their ids
    // as the values, as the explore dialog shows them), and only the project's own scenarios, by name.
    assert_eq!(values(&options(&hub, &hub.dev, "WEB", "e2e.explore", "session").unwrap()), [("admin", "admin")]);
    assert_eq!(values(&options(&hub, &hub.dev, "WEB", "e2e.explore", "model").unwrap()), [("claude-sonnet-5-5", "Claude Sonnet 5.5"), ("claude-opus-5-5", "Claude Opus 5.5")]);
    let address = hub.address.to_string();
    let checkout = hub.checkout.to_string();
    assert_eq!(values(&options(&hub, &hub.dev, "WEB", "e2e.scenario", "scenario").unwrap()), [(address.as_str(), "address"), (checkout.as_str(), "Checkout")]);
    let login = hub.login.to_string();
    assert_eq!(values(&options(&hub, &hub.dev, "API", "e2e.scenario", "scenario").unwrap()), [(login.as_str(), "Login")]);

    // Without a key runners may have, an exploration takes the provider's default: no model to pick.
    *hub.keeper.no_key.lock().unwrap() = true;
    assert!(options(&hub, &hub.dev, "WEB", "e2e.explore", "model").unwrap().is_empty());
    *hub.keeper.no_key.lock().unwrap() = false;

    // Whoever reads the project reads its choices; another organization does not see the project.
    assert_eq!(options(&hub, &hub.viewer, "WEB", "e2e.scenario", "scenario").unwrap().len(), 2);
    hub.app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = person_in(&hub.app, 2, "Olga Other", Role::Admin);
    assert_eq!(options(&hub, &olga, "WEB", "e2e.scenario", "scenario").unwrap_err().status, StatusCode::NOT_FOUND);

    // A private project is not there for somebody who is not in it.
    project(&hub.app, &hub.admin, "SEC", true);
    assert_eq!(options(&hub, &hub.dev, "SEC", "e2e.scenario", "scenario").unwrap_err().status, StatusCode::NOT_FOUND);

    // Only a choice has options.
    assert_eq!(options(&hub, &hub.dev, "WEB", "e2e.explore", "goal").unwrap_err().status, StatusCode::BAD_REQUEST);
    assert_eq!(options(&hub, &hub.dev, "WEB", "e2e.job", "ref").unwrap_err().status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_task_saves_is_one_of_the_choices_the_project_offers() {
    let hub = hub().await;
    let save = |kind: &str, config: Value| new_task(&hub, &hub.admin, kind, config, TaskSlot::OnDemand, true);

    let login = hub.login.to_string();
    for wrong in [login.as_str(), "abc", "999999"] {
        assert_eq!(
            refusal(save("e2e.scenario", json!({ "scenario": wrong }))),
            (StatusCode::BAD_REQUEST, "\"Scenario to run\" has to be one of its options".to_string()),
            "{wrong}"
        );
    }

    assert_eq!(refusal(save("e2e.scenario", json!({}))), (StatusCode::BAD_REQUEST, "\"Scenario to run\" is required".to_string()));
    assert_eq!(
        refusal(save("e2e.explore", json!({ "goal": "Explore the cart", "session": "nobody" }))),
        (StatusCode::BAD_REQUEST, "\"Start signed in as\" has to be one of its options".to_string())
    );
    assert_eq!(
        refusal(save("e2e.explore", json!({ "goal": "Explore the cart", "model": "gpt-9" }))),
        (StatusCode::BAD_REQUEST, "\"Model\" has to be one of its options".to_string())
    );
    assert_eq!(refusal(save("e2e.explore", json!({ "goal": "  " }))), (StatusCode::BAD_REQUEST, "\"Goal\" is required".to_string()));
    assert_eq!(
        refusal(save("e2e.explore", json!({ "goal": "x".repeat(2001) }))),
        (StatusCode::BAD_REQUEST, "\"Goal\" is longer than 2000 characters".to_string())
    );

    // Empty is no sign-in and the provider's default; a goal of 2000 characters fits.
    let saved = save("e2e.explore", json!({ "goal": "x".repeat(2000), "session": "", "model": "" })).expect("a task");
    assert_eq!((saved.config["session"].as_str(), saved.config["model"].as_str()), (Some(""), Some("")));
    let checkout = hub.checkout.to_string();
    assert_eq!(save("e2e.scenario", json!({ "scenario": checkout })).expect("a task").config["scenario"], json!(checkout));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_exploration_is_an_exploration_and_its_task_ends_with_the_findings_and_a_link_to_the_report() {
    let hub = hub().await;
    let id = made(&hub, "e2e.explore", json!({ "goal": "Explore the cart like a first-time buyer", "session": "admin", "model": "claude-opus-5-5" }));

    let claim = claimed(&hub, id).await;
    let job = claim["job"].clone();
    let job_id = job["id"].as_i64().unwrap();
    assert_eq!(
        (job["kind"].as_str(), job["goal"].as_str(), job["session"].as_str(), job["model"].as_str(), job["appUrl"].as_str()),
        // The runner gets the goal with the file chooser hint after it (TEAM-88).
        (Some("explore"), Some(format!("Explore the cart like a first-time buyer\n\n{FILE_CHOOSER_HINT}").as_str()), Some("admin"), Some("claude-opus-5-5"), Some(APP_URL))
    );
    // The job keeps the goal as typed: only the claim adds the hint about the file chooser (TEAM-88).
    assert_eq!(hub.dev.get(&format!("/jobs/{}", job["id"])).await["job"]["goal"], "Explore the cart like a first-time buyer");
    // Asked for by the person the task runs as, and remembered as the task's.
    assert_eq!(job["requestedBy"], json!(hub.admin.user.id));
    assert_eq!(count(&hub.app, &format!("SELECT task_id FROM e2e_job WHERE id = {job_id}")), id);
    let waiting = task(&hub, id);
    assert_eq!((waiting.state, waiting.progress.as_deref()), (TaskState::Running, Some("Exploration queued for a runner")));

    let posted = report(&hub, job_id, FINDINGS_REPORT.as_bytes().to_vec()).await;
    let run_id = posted["run"]["id"].as_i64().unwrap();
    let done = task(&hub, id);
    assert_eq!(done.state, TaskState::Ok, "{:?}", done.last_error);
    let result = done.result.expect("a result");
    assert_eq!((result.summary.as_str(), result.link), ("6 findings: 4 issues, 2 warnings", Some(format!("/p/WEB/tests?run={run_id}"))));
    assert_eq!(done.progress, None);
    // The same exploration as one started by hand: the project's explorations list it.
    assert_eq!(hub.dev.get("/projects/WEB/explorations").await["explorations"][0]["id"], json!(run_id));

    // An exploration that could not run is the task's failure; the older result stays.
    let claim = claimed(&hub, id).await;
    let job_id = claim["job"]["id"].as_i64().unwrap();
    hub.runner.post(&format!("/jobs/{job_id}/finish"), json!({ "error": "The browser crashed" })).await;
    let failed = task(&hub, id);
    assert_eq!(
        (failed.state, failed.last_error.as_deref(), failed.result.map(|result| result.summary)),
        (TaskState::Failed, Some("The browser crashed"), Some("6 findings: 4 issues, 2 warnings".to_string()))
    );

    // So is one that was cancelled, in words of its own.
    let failed = cancelled(&hub, id).await;
    assert_eq!((failed.state, failed.last_error.as_deref()), (TaskState::Failed, Some("The exploration was cancelled")));

    // A report of no findings, of findings some of which were not kept, and of no exploration.
    let reports: [(&str, fn(&mut Value), &str); 3] = [
        ("scheduled-nothing", |report| report["run"]["explore"]["findings"] = json!([]), "The exploration found nothing to report"),
        (
            "scheduled-trimmed",
            |report| report["run"]["explore"]["trimmed"] = json!({ "steps": 0, "findings": 3 }),
            "9 findings: 4 issues, 2 warnings, 3 more not kept",
        ),
        (
            "scheduled-no-record",
            |report| {
                report["run"].as_object_mut().unwrap().remove("explore");
            },
            "The exploration ended without a report",
        ),
    ];

    for (run, change, summary) in reports {
        let job_id = claimed(&hub, id).await["job"]["id"].as_i64().unwrap();
        let run_id = report(&hub, job_id, exploration_report(run, change)).await["run"]["id"].as_i64().unwrap();
        let done = task(&hub, id);
        assert_eq!(done.state, TaskState::Ok, "{run}: {:?}", done.last_error);
        let result = done.result.expect("a result");
        assert_eq!((result.summary.as_str(), result.link), (summary, Some(format!("/p/WEB/tests?run={run_id}"))), "{run}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_exploration_starts_with_the_knowledge_of_earlier_runs_unless_its_task_says_without() {
    let hub = hub().await;
    let with = made(&hub, "e2e.explore", json!({ "goal": "Explore the cart" }));
    let without = made(&hub, "e2e.explore", json!({ "goal": "Explore the cart", "withoutBrief": true }));

    // Left out, the box is not ticked: the agent starts with the project's library steps.
    assert_eq!(task(&hub, with).config["withoutBrief"], json!(false));
    let claim = claimed(&hub, with).await;
    let brief = claim["brief"].as_str().expect("a brief");
    assert!(brief.lines().any(|line| line == "- Pay") && brief.lines().any(|line| line == "- Receipt"), "{brief}");
    report(&hub, claim["job"]["id"].as_i64().unwrap(), FINDINGS_REPORT.as_bytes().to_vec()).await;

    // Ticked: none, though there is more to know by now.
    let claim = claimed(&hub, without).await;
    assert!(claim.get("brief").is_none(), "{claim}");
    let job_id = claim["job"]["id"].as_i64().unwrap();
    assert_eq!(count(&hub.app, &format!("SELECT without_brief FROM e2e_job WHERE id = {job_id}")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_scenario_runs_the_picked_scenario_and_its_task_ends_with_how_many_steps_passed() {
    let hub = hub().await;
    let id = made(&hub, "e2e.scenario", json!({ "scenario": hub.checkout.to_string() }));

    let claim = claimed(&hub, id).await;
    let job_id = claim["job"]["id"].as_i64().unwrap();
    assert_eq!(claim["job"]["kind"].as_str(), Some("scenario-run"));
    assert_eq!(count(&hub.app, &format!("SELECT task_id FROM e2e_job WHERE id = {job_id}")), id);
    // A run of the scenario as any other: its history shows it, with a copy of its steps.
    let runs = hub.dev.get(&format!("/library/scenarios/{}/runs", hub.checkout)).await;
    assert_eq!((runs[0]["jobId"].as_i64(), runs[0]["steps"].as_array().map(Vec::len)), (Some(job_id), Some(3)));
    assert_eq!(task(&hub, id).progress.as_deref(), Some("Run of Checkout queued for a runner"));

    // The sign-in passed, the payment failed, the receipt was never reached.
    let posted = report(&hub, job_id, scenario_report()).await;
    let done = task(&hub, id);
    assert_eq!(done.state, TaskState::Ok, "{:?}", done.last_error);
    let result_id = hub.dev.get(&format!("/library/scenarios/{}/runs", hub.checkout)).await[0]["resultId"].as_i64().expect("the result of its test");
    assert!(posted["run"]["id"].as_i64().is_some());
    let result = done.result.expect("a result");
    assert_eq!((result.summary.as_str(), result.link), ("1 of 3 steps passed", Some(format!("/p/WEB/tests/results/{result_id}"))));

    // A run the runner could not carry out fails the task with why; a cancelled one in words of its own.
    let job_id = claimed(&hub, id).await["job"]["id"].as_i64().unwrap();
    hub.runner.post(&format!("/jobs/{job_id}/finish"), json!({ "error": "The runner lost the browser" })).await;
    let failed = task(&hub, id);
    assert_eq!((failed.state, failed.last_error.as_deref()), (TaskState::Failed, Some("The runner lost the browser")));
    let failed = cancelled(&hub, id).await;
    assert_eq!(
        (failed.state, failed.last_error.as_deref(), failed.result.map(|result| result.summary)),
        (TaskState::Failed, Some("The scenario's run was cancelled"), Some("1 of 3 steps passed".to_string()))
    );

    // A scenario deleted since fails the task, with why.
    hub.dev.delete(&format!("/library/scenarios/{}", hub.checkout)).await;
    let failed = settled(&hub, id).await;
    assert_eq!((failed.state, failed.last_error.as_deref()), (TaskState::Failed, Some("Scenario not found")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_runs_only_a_scenario_of_its_own_project_and_an_account_the_project_still_has() {
    let hub = hub().await;
    let scenario = made(&hub, "e2e.scenario", json!({ "scenario": hub.checkout.to_string() }));
    let exploration = made(&hub, "e2e.explore", json!({ "goal": "Explore the cart", "session": "admin" }));

    // Settings written behind the form's back: another project's scenario, an account that is gone.
    hub.app
        .db
        .write(|tx| {
            tx.execute("UPDATE scheduled_task SET config = ?1 WHERE id = ?2", (json!({ "scenario": hub.login.to_string() }).to_string(), scenario))?;
            tx.execute("UPDATE scheduled_task SET config = ?1 WHERE id = ?2", (json!({ "goal": "Explore the cart", "session": "ghost" }).to_string(), exploration))?;
            Ok(())
        })
        .unwrap();

    let failed = settled(&hub, scenario).await;
    assert_eq!((failed.state, failed.last_error.as_deref()), (TaskState::Failed, Some("Scenario not found")));
    let failed = settled(&hub, exploration).await;
    assert_eq!(
        (failed.state, failed.last_error.as_deref()),
        (TaskState::Failed, Some("ghost is no longer one of the project's test accounts: edit the task and pick another, or no sign-in"))
    );
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_organizations_monthly_cap_stops_scheduled_runs_as_it_stops_manual_ones() {
    let hub = hub().await;
    let exploration = made(&hub, "e2e.explore", json!({ "goal": "Explore the cart" }));
    let scenario = made(&hub, "e2e.scenario", json!({ "scenario": hub.checkout.to_string() }));
    *hub.keeper.cap_reached.lock().unwrap() = true;

    let failed = settled(&hub, exploration).await;
    assert_eq!(
        (failed.state, failed.last_error.as_deref()),
        (
            TaskState::Failed,
            Some("The organization has spent this month's budget for the model, so an exploration cannot use its key: an owner raises the monthly cap in Settings → AI agents")
        )
    );
    let failed = settled(&hub, scenario).await;
    assert_eq!(
        (failed.state, failed.last_error.as_deref()),
        (
            TaskState::Failed,
            Some("The organization has spent this month's budget for the model, so a scenario cannot run: an owner raises the monthly cap in Settings → AI agents")
        )
    );
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switched_off_task_is_left_out_when_its_group_runs() {
    let hub = hub().await;
    let on = new_task(&hub, &hub.admin, "e2e.explore", json!({ "goal": "Explore the cart" }), TaskSlot::Morning, true).unwrap().id;
    let off = new_task(&hub, &hub.admin, "e2e.scenario", json!({ "scenario": hub.checkout.to_string() }), TaskSlot::Morning, false).unwrap().id;

    let started = schedule::run_slot(&hub.app, &hub.admin.user, "WEB", TaskSlot::Morning).unwrap();
    assert_eq!(started.iter().map(|task| task.id).collect::<Vec<_>>(), [on]);

    let mut kinds = Vec::new();

    for _ in 0..200 {
        kinds = hub.app.read(|connection| hub_app::db::query_all(connection, "SELECT kind FROM e2e_job ORDER BY id", [], |row| row.get::<_, String>(0))).unwrap();

        if !kinds.is_empty() {
            break;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    assert_eq!(kinds, ["explore"]);
    assert_eq!((task(&hub, off).state, task(&hub, off).last_started_at), (TaskState::Idle, None));
}
