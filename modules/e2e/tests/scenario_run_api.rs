//! A scenario composed in team-hub of the steps of the project's library, run on a runner in
//! team-hub's own suite (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario"). The scenarios page
//! starts one through `library_scenarios` (`tests/library_scenarios_api.rs`); these tests call
//! `library_test::start_scenario_run` directly. The "runner" is this test posting what it would;
//! the organization's model is the stand-in `ModelKeeper`, playing the part of the agents module.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{issue, person, project, test_app_also, Client};
use hub_app::{ApiResult, App, Module, ModuleMeta, ModelPrices, OrgModel};
use hub_core::{Id, Role};
use hub_mod_e2e::library_test::{start_scenario_run, step_results, ResolvedStep, StepKind, StepStatus, SECRET_NAMES, SIGN_IN_INSTRUCTION, TEST_FILE};
use hub_mod_e2e::E2eModule;
use rusqlite::Connection;
use serde_json::{json, Value};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const KEY: &str = "sk-org-model-key-0123456789";
const ADMIN_EMAIL: &str = "ada@example.test";
const ADMIN_PASSWORD: &str = "correct horse battery";
const CARD: &str = "4242-4242-4242-4242";
/// A runner of today: it runs scenarios composed in team-hub.
const TODAY: [&str; 8] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run"];
/// A runner from before TEAM-84: it would take a scenario's run for a run of a suite.
const BEFORE: [&str; 7] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite"];

/// The organization's model as the agents module keeps it: a key unless `no_key`, its month's
/// budget spent when `cap_reached`, and prices for every model.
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
            models: Vec::new(),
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
    runner: Client,
    project_id: Id,
}

/// Project WEB with an app, a test account `admin` and two more secrets: `CARD`, long enough to be
/// hidden, and `PIN`, too short.
async fn hub() -> Hub {
    let keeper = Arc::new(ModelKeeper::default());
    let app = test_app_also(keeper.clone());
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    let project_id = project(&app, &admin, "WEB", false);
    admin
        .put_json(
            "/projects/WEB/settings",
            json!({
                "appUrl": APP_URL,
                "secrets": { "CARD": CARD, "PIN": "1234" },
                "accounts": [{ "name": "admin", "login": ADMIN_EMAIL, "password": ADMIN_PASSWORD }],
            }),
        )
        .await;

    Hub { app, keeper, admin, dev, runner, project_id }
}

fn act(position: i64, title: &str, instruction: &str) -> ResolvedStep {
    ResolvedStep { position, kind: StepKind::Act, title: title.into(), instruction: instruction.into(), account: None, file: None }
}

fn sign_in(position: i64) -> ResolvedStep {
    ResolvedStep { position, kind: StepKind::SignIn, title: "Zaloguj jako admin".into(), instruction: SIGN_IN_INSTRUCTION.into(), account: Some("admin".into()), file: None }
}

/// The scenario of the fixture `report-scenario-run.json`: sign in, then pay with the card.
fn checkout() -> Vec<ResolvedStep> {
    vec![sign_in(1), act(2, "Pay", "Pay with the card {{CARD}} and check that {{CARD}} is masked"), act(3, "Receipt", "Open the receipt")]
}

fn start(hub: &Hub, name: &str, steps: &[ResolvedStep]) -> ApiResult<Id> {
    hub.app.write(hub.dev.user.actor(), |tx| start_scenario_run(tx, hub.project_id, name, steps, hub.dev.user.id, None))
}

fn refusal(hub: &Hub, steps: &[ResolvedStep]) -> (StatusCode, String) {
    let error = start(hub, "Checkout", steps).unwrap_err();

    (error.status, error.message)
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": kinds })
}

fn fixture() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/report-scenario-run.json")).expect("the fixture")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_is_queued_for_a_runner_with_its_test_and_no_secret_in_it() {
    let hub = hub().await;
    let id = start(&hub, "WEB-1 Checkout by card", &checkout()).unwrap();

    let job = hub.dev.get(&format!("/jobs/{id}")).await["job"].clone();
    assert_eq!((job["kind"].as_str(), job["state"].as_str(), job["appUrl"].as_str()), (Some("scenario-run"), Some("queued"), Some(APP_URL)));
    assert_eq!((job["video"].as_str(), job["trace"].as_str(), job["repo"].as_str()), (Some("on"), Some("on"), Some("")));
    assert_eq!(job["requestedBy"], json!(hub.dev.user.id));

    // The test, and the names of the secrets its steps use: names only, never a value.
    let files: Vec<(String, String)> =
        hub.app.read(|connection| hub_app::db::query_all(connection, "SELECT path, code FROM e2e_job_file WHERE job_id = ?1 ORDER BY path", [id], |row| Ok((row.get(0)?, row.get(1)?)))).unwrap();
    assert_eq!(files.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), [SECRET_NAMES, TEST_FILE]);
    assert_eq!(files[0].1, r#"["CARD"]"#);
    let code = &files[1].1;
    assert!(code.contains(r#"{ params: { "CARD": secrets.get("CARD") } }"#) && code.contains(r#"credentials.user("admin")"#), "{code}");

    for value in [CARD, ADMIN_EMAIL, ADMIN_PASSWORD, "1234"] {
        assert!(!code.contains(value), "{value} is in the test");
    }

    // A runner's request for a job of this kind is refused: a scenario is run from the scenario.
    let (status, message) = hub.dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "scenario-run" }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "A scenario is run from the scenario itself, with the steps it is made of"));
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_still_in_the_shape_from_before_team_89_are_turned_when_a_run_starts() {
    let hub = hub().await;
    hub.admin.put_json("/projects/WEB/settings", json!({ "secrets": { "ADMIN_USER": ADMIN_EMAIL, "ADMIN_PASSWORD": ADMIN_PASSWORD } })).await;
    // As the database held them: the account names two secrets, and has no password of its own.
    hub.app
        .db
        .write(|tx| {
            tx.execute_batch(
                r#"DELETE FROM secret WHERE substr(name, 1, 12) = 'e2e-account:';
                   UPDATE e2e_settings SET accounts = '[{"name":"admin","usernameSecret":"ADMIN_USER","passwordSecret":"ADMIN_PASSWORD"}]';"#,
            )?;
            Ok(())
        })
        .unwrap();

    let id = start(&hub, "Sign in", &[sign_in(1), act(2, "Receipt", "Open the receipt")]).unwrap();
    assert_eq!(hub.dev.get(&format!("/jobs/{id}")).await["job"]["state"], "queued");
    let stored: String = hub.app.read(|connection| Ok(connection.query_row("SELECT accounts FROM e2e_settings", [], |row| row.get(0))?)).unwrap();
    assert_eq!(stored, format!(r#"[{{"name":"admin","login":"{ADMIN_EMAIL}"}}]"#));
    assert_eq!(hub.dev.get("/projects/WEB/settings").await["accounts"], json!([{ "name": "admin", "login": ADMIN_EMAIL, "hasPassword": true }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_run_or_would_show_a_secret_is_refused_and_queues_nothing() {
    let hub = hub().await;

    assert_eq!(refusal(&hub, &[]), (StatusCode::BAD_REQUEST, "A scenario needs at least one step to run".to_string()));
    assert_eq!(
        refusal(&hub, &[act(1, "Pay", "Pay with {{STRIPE_KEY}}")]),
        (StatusCode::BAD_REQUEST, "Step 1 uses the secret STRIPE_KEY, which the project does not have: a project administrator adds it in Project settings → Tests".to_string())
    );
    assert_eq!(
        refusal(&hub, &[act(1, "Pin", "Type {{PIN}}")]),
        (StatusCode::BAD_REQUEST, "The secret PIN is shorter than 6 characters, so it cannot be hidden from the model and the reports: make it longer in Project settings → Tests".to_string())
    );
    // An account kept from before TEAM-89 without a login (its user name secret was gone) cannot sign in.
    hub.app
        .db
        .write(|tx| Ok(tx.execute(r#"UPDATE e2e_settings SET accounts = '[{"name":"admin","login":""}]'"#, [])?))
        .unwrap();
    assert_eq!(
        refusal(&hub, &[sign_in(1)]),
        (StatusCode::BAD_REQUEST, "The test account admin has no login: a project administrator types it in Project settings → Tests".to_string())
    );
    hub.admin.put_json("/projects/WEB/settings", json!({ "accounts": [{ "name": "admin", "login": ADMIN_EMAIL, "previousName": "admin" }] })).await;
    let mut stranger = sign_in(1);
    stranger.account = Some("owner".into());
    assert_eq!(refusal(&hub, &[stranger]), (StatusCode::BAD_REQUEST, "Step 1 signs in as owner, which is not one of the project's test accounts".to_string()));

    // Without the organization's key, or with its month's budget spent.
    *hub.keeper.no_key.lock().unwrap() = true;
    assert_eq!(
        refusal(&hub, &checkout()),
        (StatusCode::CONFLICT, "The organization has no model key for explorations in Settings → AI agents, so a scenario cannot run: its steps are agent steps, which need a model".to_string())
    );
    *hub.keeper.no_key.lock().unwrap() = false;
    *hub.keeper.cap_reached.lock().unwrap() = true;
    assert_eq!(
        refusal(&hub, &checkout()),
        (StatusCode::CONFLICT, "The organization has spent this month's budget for the model, so a scenario cannot run: an owner raises the monthly cap in Settings → AI agents".to_string())
    );
    *hub.keeper.cap_reached.lock().unwrap() = false;

    // Without an app's address.
    hub.admin.put_json("/projects/WEB/settings", json!({ "appUrl": null })).await;
    assert_eq!(
        refusal(&hub, &checkout()),
        (StatusCode::CONFLICT, "This project has no app to run a scenario on: a project administrator sets its address in Project settings → Tests (App to explore)".to_string())
    );

    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job_file"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_runner_that_runs_scenarios_claims_one_and_gets_the_suite_with_its_test() {
    let hub = hub().await;
    let id = start(&hub, "Checkout", &checkout()).unwrap();

    // A runner from before TEAM-84 would run it as a run of a suite: it is not handed it.
    assert_eq!(hub.runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM e2e_job WHERE id = {id} AND state = 'queued'")), 1);

    let claimed = hub.runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!((claimed["job"]["id"].clone(), claimed["job"]["kind"].as_str()), (json!(id), Some("scenario-run")));
    // Nothing to clone, the organization's model with its key, and team-hub's own suite.
    assert_eq!(claimed["credentials"], Value::Null);
    assert_eq!((claimed["model"]["apiKey"].as_str(), claimed["job"]["modelProvider"].as_str()), (Some(KEY), Some("anthropic")));

    let scaffold = &claimed["scaffold"];
    let paths: Vec<&str> = scaffold["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap()).collect();
    assert_eq!(scaffold["folder"], "e2e");
    assert_eq!(paths, ["package.json", "e2e.config.ts", "tests/setup/admin.setup.e2e.ts", "README.md", ".gitignore", TEST_FILE]);
    assert!(!paths.contains(&SECRET_NAMES), "the list of names is the server's own");

    // The config registers the secret the steps name, and only it: not the account's login, which
    // would be redacted inside the sign-in's params, nor the other secrets. The account is read from
    // the variables the claim hands with the secrets (TEAM-89).
    let config = scaffold["files"][1]["content"].as_str().unwrap();
    assert!(config.contains("  secrets: { \"CARD\": process.env.CARD },\n"), "{config}");
    assert!(config.contains("\"admin\": [process.env.E2E_USER_ADMIN_USERNAME, process.env.E2E_USER_ADMIN_PASSWORD]"), "{config}");
    assert!(!config.contains("E2E_USER_ADMIN_USERNAME\":") && !config.contains("PIN") && !config.contains(CARD) && !config.contains(ADMIN_EMAIL), "{config}");
    let handed = &claimed["settings"]["secrets"];
    assert_eq!((handed["E2E_USER_ADMIN_USERNAME"].as_str(), handed["E2E_USER_ADMIN_PASSWORD"].as_str()), (Some(ADMIN_EMAIL), Some(ADMIN_PASSWORD)));
    assert!(scaffold["files"][5]["content"].as_str().unwrap().contains(r#"secrets.get("CARD")"#));
    // The hint about the file chooser (TEAM-88) reaches the acting agent alone, as the instructions of
    // the config's agent (TEAM-29); the test carries no agentContext, which the judges would read too.
    let hint = serde_json::to_string(hub_mod_e2e::file_chooser::FILE_CHOOSER_HINT).unwrap();
    assert!(config.contains(&format!("  agents: {{ default: {{ system: {hint} }} }},\n")), "{config}");
    assert!(!scaffold["files"][5]["content"].as_str().unwrap().contains("agentContext"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_whose_test_is_gone_fails_on_its_claim_and_says_why() {
    let hub = hub().await;
    let id = start(&hub, "Checkout", &checkout()).unwrap();
    hub.app.db.write(|tx| Ok(tx.execute("DELETE FROM e2e_job_file WHERE job_id = ?1", [id])?)).unwrap();

    let (status, message) = hub.runner.refused(Method::POST, "/jobs/claim", Some(claim("cloud", &TODAY))).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "The test of this scenario's run is gone, so there is nothing to run: start the scenario again"));

    let job = hub.dev.get(&format!("/jobs/{id}")).await["job"].clone();
    assert_eq!((job["state"].as_str(), job["error"].as_str()), (Some("failed"), Some("The test of this scenario's run is gone, so there is nothing to run: start the scenario again")));
    assert_eq!(hub.runner.post("/jobs/claim", claim("cloud", &TODAY)).await, Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_run_of_a_scenario_is_no_run_of_the_suite_and_its_test_none_of_the_projects() {
    let hub = hub().await;
    let key = issue(&hub.app, &hub.dev, "WEB", "Checkout by card");
    assert_eq!(key, "WEB-1");
    let id = start(&hub, "WEB-1 Checkout by card", &checkout()).unwrap();
    hub.runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    hub.runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "running" })).await;
    let (status, posted) = hub.runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), fixture()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(hub.runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");
    let run_id = posted["run"]["id"].as_i64().unwrap();

    // Listed with the runs, marked as a scenario's, but never the latest run of the suite.
    let page = hub.dev.get("/projects/WEB").await;
    assert_eq!((page["runs"][0]["id"].as_i64(), page["runs"][0]["scenarioRun"].clone(), page["runs"][0]["explored"].clone()), (Some(run_id), json!(true), json!(false)));
    assert_eq!(page["latestRun"], Value::Null);
    // Its test is none of the project's, counts in no figure, and agents hear of no failing test.
    assert_eq!((page["tests"].clone(), page["counts"]["total"].clone(), page["counts"]["failing"].clone()), (json!([]), json!(0), json!(0)));
    let failing = E2eModule.call_tool(&hub.app, &hub.dev.user, "list_failing_tests", &json!({ "projectKey": "WEB" })).unwrap().unwrap();
    assert_eq!((failing["tests"].clone(), failing["failing"].clone(), failing["latestRun"].clone()), (json!(0), json!([]), Value::Null));

    // The key in the scenario's name links it to no issue, and it cannot be linked by hand.
    let detail = hub.dev.get(&format!("/runs/{run_id}")).await;
    assert_eq!(detail["run"]["scenarioRun"], json!(true));
    let test_id = detail["results"][0]["testId"].as_i64().unwrap();
    assert_eq!(count(&hub.app, "SELECT count(*) FROM link WHERE from_kind = 'e2e_test'"), 0);
    let (status, message) = hub.dev.refused(Method::PUT, &format!("/tests/{test_id}/issues/{key}"), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The test of a scenario run in team-hub is no test of the suite and verifies no issue"));

    // Each step's result, read from the report: the sign-in passed, the payment failed with the
    // error of the agent step inside it, and the receipt was never reached.
    let report: Value = serde_json::from_slice(&fixture()).unwrap();
    let results = step_results(&report["run"]["results"][0], 3);
    let statuses: Vec<StepStatus> = results.iter().map(|result| result.status).collect();
    assert_eq!(statuses, [StepStatus::Passed, StepStatus::Failed, StepStatus::NotRun]);
    assert_eq!((results[1].error_code.as_deref(), results[1].error.as_deref()), (Some("ACTION_FAILED"), Some("The agent could not finish the payment")));
    assert_eq!((results[0].started_at.as_deref(), results[0].duration_ms), (Some("2026-12-09T10:00:01.600Z"), Some(21000)));

    // A run of the suite that has the same test, an hour older: it is the latest run, and its result
    // is the test's, though the scenario's run came later.
    let mut suite: Value = serde_json::from_slice(&fixture()).unwrap();
    suite["run"]["id"] = json!("suite-run-1");
    suite["run"]["status"] = json!("passed");
    suite["run"]["startedAt"] = json!("2026-12-09T09:00:00.000Z");
    suite["run"]["finishedAt"] = json!("2026-12-09T09:01:00.000Z");
    suite["run"]["results"][0]["status"] = json!("passed");
    suite["run"]["results"][0]["attempts"] = json!([]);
    let (status, posted) = hub.runner.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), suite.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let page = hub.dev.get("/projects/WEB").await;
    assert_eq!(page["latestRun"]["id"], posted["run"]["id"]);
    assert_eq!((page["tests"][0]["id"].as_i64(), page["tests"][0]["status"].as_str()), (Some(test_id), Some("passed")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_stopped_while_its_steps_ran_is_charged_for_the_model() {
    let hub = hub().await;
    let id = start(&hub, "Checkout", &checkout()).unwrap();
    hub.runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    hub.runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "running" })).await;

    hub.runner.post(&format!("/jobs/{id}/finish"), json!({ "error": "The browser crashed" })).await;

    let cost: f64 = hub.app.read(|connection| Ok(connection.query_row("SELECT model_cost_usd FROM e2e_job WHERE id = ?1", [id], |row| row.get(0))?)).unwrap();
    assert!(cost > 0.0, "{cost}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_test_of_a_scenarios_run_goes_with_its_project() {
    let hub = hub().await;
    start(&hub, "Checkout", &checkout()).unwrap();
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job_file"), 2);

    hub.app
        .write(hub.admin.user.actor(), |tx| {
            let access = hub_app::access::project_access(tx, &hub.admin.user, "WEB")?;

            hub_app::services::projects::delete_project(&hub.app, tx, &access, "WEB")
        })
        .unwrap();

    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job_file"), 0);
}
