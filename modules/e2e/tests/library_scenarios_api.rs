//! Scenarios composed of the steps of a project's library and run on a runner, with a result per
//! step (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario"). The "runner" is this test posting
//! what it would; the organization's model is the stand-in `ModelKeeper`, playing the part of the
//! agents module.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{member, person, project, test_app_also, Client};
use hub_app::access::project_access;
use hub_app::services::projects::delete_project;
use hub_app::{ApiResult, App, ModelPrices, Module, ModuleMeta, OrgModel};
use hub_core::{Id, ProjectRole, Role};
use hub_mod_e2e::library_test::SIGN_IN_INSTRUCTION;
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
const RUNNER_TOO_OLD: &str = "That runner is from an older desktop app or runner: it cannot run a scenario composed in team-hub. Update it, or leave the job to any runner that fits";

/// The organization's model as the agents module keeps it: a key unless `no_key`, its budget not spent.
#[derive(Default)]
struct ModelKeeper {
    no_key: Mutex<bool>,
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
            cap_reached: false,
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
    /// The steps of WEB's library: the login step, "Pay" (naming the secret CARD) and "Receipt".
    sign_in: Id,
    pay: Id,
    receipt: Id,
}

/// Project WEB with an app, a test account `admin`, the secrets of its user name and password,
/// `CARD`, long enough to be hidden, and `PIN`, too short; a member, a viewer and a runner's person.
async fn hub() -> Hub {
    let keeper = Arc::new(ModelKeeper::default());
    let app = test_app_also(keeper.clone());
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    project(&app, &admin, "WEB", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);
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

    let pay = new_step(&dev, "WEB", "Pay", "Pay with the card {{CARD}} and check that {{CARD}} is masked").await;
    let receipt = new_step(&dev, "WEB", "Receipt", "Open the receipt").await;
    let library = dev.get("/projects/WEB/library/steps").await;
    let sign_in = library["steps"].as_array().unwrap().iter().find(|step| step["kind"] == "sign_in").expect("the login step")["id"].as_i64().unwrap();

    Hub { app, keeper, admin, dev, viewer, runner, sign_in, pay, receipt }
}

async fn new_step(who: &Client, key: &str, title: &str, instruction: &str) -> Id {
    who.post(&format!("/projects/{key}/library/steps"), json!({ "title": title, "instruction": instruction })).await["step"]["id"].as_i64().expect("a step")
}

/// The checkout of the fixture `report-scenario-run.json`: sign in as admin, pay, open the receipt.
fn checkout(hub: &Hub) -> Value {
    json!({
        "name": "WEB-1 Checkout by card",
        "description": "From the cart to the receipt",
        "steps": [{ "stepId": hub.sign_in, "account": "admin" }, { "stepId": hub.pay }, { "stepId": hub.receipt }],
    })
}

async fn create(hub: &Hub, body: Value) -> Id {
    hub.dev.post("/projects/WEB/library/scenarios", body).await["id"].as_i64().expect("a scenario")
}

/// Starts a run of scenario `id` as the member, on `runner` when named.
async fn start(hub: &Hub, id: Id, runner: Option<&str>) -> (StatusCode, Value) {
    hub.dev.send(Method::POST, &format!("/library/scenarios/{id}/runs"), Some(json!({ "runner": runner }))).await
}

async fn started(hub: &Hub, id: Id, runner: Option<&str>) -> Id {
    let (status, body) = start(hub, id, runner).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    body["jobId"].as_i64().expect("a job")
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": kinds })
}

fn fixture() -> Value {
    serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/report-scenario-run.json")).expect("the fixture")).unwrap()
}

/// The positions of scenario `id`'s steps and their library steps, in order.
fn stored_steps(app: &App, id: Id) -> Vec<(i64, Id)> {
    app.read(|connection| hub_app::db::query_all(connection, "SELECT position, step_id FROM e2e_library_scenario_step WHERE scenario_id = ?1 ORDER BY position", [id], |row| Ok((row.get(0)?, row.get(1)?))))
        .unwrap()
}

/// The runner runs job `id` and posts `report` for it, then finishes it.
async fn run_and_report(hub: &Hub, id: Id, report: &Value) -> Value {
    let claimed = hub.runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id), "{claimed}");
    hub.runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "running" })).await;
    let (status, posted) = hub.runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(hub.runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    posted
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_is_composed_of_library_steps_read_by_anyone_who_sees_the_project_and_changed_by_its_editors() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;

    let list = hub.viewer.get("/projects/WEB/library/scenarios").await;
    assert_eq!((list["canEdit"].clone(), list["accounts"].clone(), list["hasAppUrl"].clone()), (json!(false), json!(["admin"]), json!(true)));
    assert_eq!(list["secretNames"], json!(["CARD", "PIN"]));
    let scenario = &list["scenarios"][0];
    assert_eq!((scenario["id"].as_i64(), scenario["name"].as_str(), scenario["description"].as_str()), (Some(id), Some("WEB-1 Checkout by card"), Some("From the cart to the receipt")));
    let steps = scenario["steps"].as_array().unwrap();
    assert_eq!(steps.iter().map(|step| (step["position"].as_i64().unwrap(), step["stepId"].as_i64().unwrap())).collect::<Vec<_>>(), [(1, hub.sign_in), (2, hub.pay), (3, hub.receipt)]);
    assert_eq!((steps[0]["kind"].as_str(), steps[0]["account"].as_str(), steps[0]["instruction"].as_str()), (Some("sign_in"), Some("admin"), Some(SIGN_IN_INSTRUCTION)));
    assert_eq!((steps[1]["account"].clone(), steps[1]["version"].as_i64()), (Value::Null, Some(1)));
    assert_eq!(scenario["lastRun"], Value::Null);
    assert_eq!(hub.viewer.get(&format!("/library/scenarios/{id}")).await["name"], "WEB-1 Checkout by card");

    // A viewer reads it and changes nothing.
    for (method, path, body) in [
        (Method::POST, "/projects/WEB/library/scenarios".to_string(), Some(checkout(&hub))),
        (Method::PUT, format!("/library/scenarios/{id}"), Some(checkout(&hub))),
        (Method::DELETE, format!("/library/scenarios/{id}"), None),
        (Method::POST, format!("/library/scenarios/{id}/runs"), Some(json!({}))),
    ] {
        let (status, _) = hub.viewer.refused(method.clone(), &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }

    // A scenario of a project the member does not see is not found, whatever is asked of it.
    project(&hub.app, &hub.admin, "OPS", true);
    hub.admin.put_json("/projects/OPS/settings", json!({ "appUrl": APP_URL })).await;
    let ops_step = new_step(&hub.admin, "OPS", "Look", "Look around").await;
    let theirs = hub.admin.post("/projects/OPS/library/scenarios", json!({ "name": "Ops", "steps": [{ "stepId": ops_step }] })).await["id"].as_i64().unwrap();
    for (method, path) in [
        (Method::GET, format!("/library/scenarios/{theirs}")),
        (Method::PUT, format!("/library/scenarios/{theirs}")),
        (Method::DELETE, format!("/library/scenarios/{theirs}")),
        (Method::GET, format!("/library/scenarios/{theirs}/code")),
        (Method::GET, format!("/library/scenarios/{theirs}/runs")),
        (Method::POST, format!("/library/scenarios/{theirs}/runs")),
    ] {
        let body = (method == Method::PUT).then(|| json!({ "name": "Mine", "steps": [] })).or((method == Method::POST).then(|| json!({})));
        let (status, message) = hub.dev.refused(method.clone(), &path, body).await;
        assert_eq!((status, message.as_str()), (StatusCode::NOT_FOUND, "Scenario not found"), "{method} {path}");
    }

    // Reordered, a step taken out and one added twice: the positions are 1..n in the order sent.
    let reordered = hub
        .dev
        .put_json(
            &format!("/library/scenarios/{id}"),
            json!({ "name": "  Checkout again ", "steps": [{ "stepId": hub.receipt }, { "stepId": hub.sign_in, "account": "admin" }, { "stepId": hub.receipt }] }),
        )
        .await;
    assert_eq!((reordered["name"].as_str(), reordered["description"].as_str()), (Some("Checkout again"), Some("")));
    assert_eq!(stored_steps(&hub.app, id), [(1, hub.receipt), (2, hub.sign_in), (3, hub.receipt)]);
    hub.dev.put_json(&format!("/library/scenarios/{id}"), json!({ "name": "Short", "steps": [{ "stepId": hub.pay }] })).await;
    assert_eq!(stored_steps(&hub.app, id), [(1, hub.pay)]);

    // The library tells how many scenarios use each step.
    create(&hub, json!({ "name": "Second", "steps": [{ "stepId": hub.pay }, { "stepId": hub.pay }] })).await;
    let library = hub.viewer.get("/projects/WEB/library/steps").await;
    let used_in = |step: Id| library["steps"].as_array().unwrap().iter().find(|row| row["id"] == json!(step)).unwrap()["usedIn"].clone();
    assert_eq!((used_in(hub.pay), used_in(hub.receipt), used_in(hub.sign_in)), (json!(2), json!(0), json!(0)));
    assert_eq!(hub.viewer.get(&format!("/library/steps/{}", hub.pay)).await["usedIn"], json!(2));

    hub.dev.delete(&format!("/library/scenarios/{id}")).await;
    assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM e2e_library_scenario_step WHERE scenario_id = {id}")), 0);
    assert_eq!(hub.dev.get("/projects/WEB/library/scenarios").await["scenarios"].as_array().map(Vec::len), Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_login_step_takes_a_test_account_and_only_one_of_the_project() {
    let hub = hub().await;
    project(&hub.app, &hub.admin, "OPS", false);
    let elsewhere = new_step(&hub.admin, "OPS", "Look", "Look around").await;
    let refused = |steps: Value| {
        let dev = hub.dev.clone();
        async move { dev.refused(Method::POST, "/projects/WEB/library/scenarios", Some(json!({ "name": "Checkout", "steps": steps }))).await }
    };

    assert_eq!(refused(json!([{ "stepId": hub.pay }, { "stepId": hub.sign_in }])).await, (StatusCode::BAD_REQUEST, "Step 2 signs in: pick the test account it signs in as".to_string()));
    assert_eq!(
        refused(json!([{ "stepId": hub.sign_in, "account": "owner" }])).await,
        (StatusCode::BAD_REQUEST, "Step 1 signs in as owner, which is not one of the project's test accounts".to_string())
    );
    assert_eq!(
        refused(json!([{ "stepId": hub.pay, "account": "admin" }])).await,
        (StatusCode::BAD_REQUEST, "Step 1 takes no test account: only the login step signs in as one".to_string())
    );
    assert_eq!(refused(json!([{ "stepId": elsewhere }])).await, (StatusCode::BAD_REQUEST, "Step 1 is not in the library of this project".to_string()));
    let (status, message) = hub.dev.refused(Method::POST, "/projects/WEB/library/scenarios", Some(json!({ "name": "  ", "steps": [] }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "A scenario needs a name"));
    let (status, message) = hub.dev.refused(Method::POST, "/projects/WEB/library/scenarios", Some(json!({ "name": "Two\nlines", "steps": [] }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The name of a scenario is one line of plain text"));
    let many: Vec<Value> = (0..201).map(|_| json!({ "stepId": hub.pay })).collect();
    assert_eq!(refused(json!(many)).await, (StatusCode::BAD_REQUEST, "A scenario has at most 200 steps".to_string()));

    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_library_scenario"), 0);

    // A scenario with no steps is saved, and its run is refused.
    let empty = create(&hub, json!({ "name": "Draft" })).await;
    let (status, body) = start(&hub, empty, None).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some("A scenario needs at least one step to run")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_name_or_description_with_a_secret_value_or_an_account_password_is_refused_naming_only_whose_it_is() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    let with = |name: &str, description: &str| {
        let mut body = checkout(&hub);
        body["name"] = json!(name);
        body["description"] = json!(description);
        body
    };
    let card_name = "The name of a scenario cannot hold the value of the secret CARD: write the name without it";
    let card_description = "The description of a scenario cannot hold the value of the secret CARD: write the description without it";
    let password_name = "The name of a scenario cannot hold the password of the test account admin: write the name without it";
    let password_description = "The description of a scenario cannot hold the password of the test account admin: write the description without it";

    for (body, expected) in [
        (with(&format!("Pay with {CARD}"), "From the cart"), card_name),
        // Letters in any case, as a step's text is read.
        (with("Pay by card", &format!("Type {}\nthen pay", CARD.to_uppercase())), card_description),
        (with(&format!("Sign in with {ADMIN_PASSWORD}"), ""), password_name),
        (with("Sign in", &format!("The password is {}", ADMIN_PASSWORD.to_uppercase())), password_description),
    ] {
        for (method, path) in [(Method::POST, "/projects/WEB/library/scenarios".to_string()), (Method::PUT, format!("/library/scenarios/{id}"))] {
            let (status, message) = hub.dev.refused(method, &path, Some(body.clone())).await;
            assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, expected), "{body}");
        }
    }

    // Nothing of them was saved.
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_library_scenario"), 1);
    let stored = hub.dev.get(&format!("/library/scenarios/{id}")).await;
    assert_eq!((stored["name"].clone(), stored["description"].clone()), (json!("WEB-1 Checkout by card"), json!("From the cart to the receipt")));

    // A login is plain text, and a value shorter than e2e can hide is ordinary text.
    let plain = hub.dev.put_json(&format!("/library/scenarios/{id}"), with(&format!("Checkout as {ADMIN_EMAIL}"), "Pay, then type the PIN 1234")).await;
    assert_eq!(plain["name"], json!(format!("Checkout as {ADMIN_EMAIL}")));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_code_of_a_scenario_names_its_secrets_and_never_holds_a_value() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;

    let code = hub.viewer.get(&format!("/library/scenarios/{id}/code")).await;
    assert_eq!((code["secretNames"].clone(), code["problem"].clone()), (json!(["CARD"]), Value::Null));
    let text = code["code"].as_str().unwrap();
    assert!(text.contains(r#"{ params: { "CARD": secrets.get("CARD") } }"#) && text.contains(r#"credentials.user("admin")"#), "{text}");
    // The login step names its account in its title.
    assert!(text.contains(r#"test.step("1. Zaloguj jako admin""#), "{text}");
    for value in [CARD, ADMIN_EMAIL, ADMIN_PASSWORD, "1234"] {
        assert!(!text.contains(value), "{value} is in the code");
    }

    // A change to a step of the library changes the scenario: the latest version runs.
    hub.dev.put_json(&format!("/library/steps/{}", hub.receipt), json!({ "title": "Receipt", "instruction": "Open the receipt and print it" })).await;
    assert!(hub.viewer.get(&format!("/library/scenarios/{id}/code")).await["code"].as_str().unwrap().contains("Open the receipt and print it"));

    // What cannot run says why, by the secret's name.
    let short = new_step(&hub.dev, "WEB", "Pin", "Type {{PIN}}").await;
    hub.dev.put_json(&format!("/library/scenarios/{id}"), json!({ "name": "Pin", "steps": [{ "stepId": short }] })).await;
    let code = hub.viewer.get(&format!("/library/scenarios/{id}/code")).await;
    assert_eq!(code["code"], Value::Null);
    assert_eq!(
        code["problem"].as_str(),
        Some("The secret PIN is shorter than 6 characters, so it cannot be hidden from the model and the reports: make it longer in Project settings → Tests")
    );
    assert!(!code.to_string().contains("1234"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_cannot_start_is_refused_and_leaves_no_job() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    let refused = |hub: &Hub, steps: Value| {
        let (dev, path) = (hub.dev.clone(), format!("/library/scenarios/{id}"));
        async move {
            dev.put_json(&path, json!({ "name": "Checkout", "steps": steps })).await;
            dev.refused(Method::POST, &format!("{path}/runs"), Some(json!({}))).await
        }
    };

    let missing = new_step(&hub.dev, "WEB", "Stripe", "Pay with {{STRIPE_KEY}}").await;
    assert_eq!(
        refused(&hub, json!([{ "stepId": missing }])).await,
        (StatusCode::BAD_REQUEST, "Step 1 uses the secret STRIPE_KEY, which the project does not have: a project administrator adds it in Project settings → Tests".to_string())
    );
    let short = new_step(&hub.dev, "WEB", "Pin", "Type {{PIN}}").await;
    assert_eq!(
        refused(&hub, json!([{ "stepId": short }])).await,
        (StatusCode::BAD_REQUEST, "The secret PIN is shorter than 6 characters, so it cannot be hidden from the model and the reports: make it longer in Project settings → Tests".to_string())
    );

    // A runner from before TEAM-84 is never handed such a job: one cannot be sent to it by name.
    hub.runner.post("/jobs/claim", claim("older", &BEFORE)).await;
    hub.dev.put_json(&format!("/library/scenarios/{id}"), checkout(&hub)).await;
    let (status, body) = start(&hub, id, Some("older")).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some(RUNNER_TOO_OLD)));
    let (status, body) = start(&hub, id, Some("nobody")).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some("That runner has not connected to this server")));

    // Without the organization's key, or an app's address.
    *hub.keeper.no_key.lock().unwrap() = true;
    assert_eq!(start(&hub, id, None).await.0, StatusCode::CONFLICT);
    *hub.keeper.no_key.lock().unwrap() = false;
    hub.admin.put_json("/projects/WEB/settings", json!({ "appUrl": null })).await;
    let (status, body) = start(&hub, id, None).await;
    assert_eq!(
        (status, body["error"]["message"].as_str()),
        (StatusCode::CONFLICT, Some("This project has no app to run a scenario on: a project administrator sets its address in Project settings → Tests (App to explore)"))
    );
    assert_eq!(hub.dev.get("/projects/WEB/library/scenarios").await["hasAppUrl"], json!(false));

    for table in ["e2e_job", "e2e_job_file", "e2e_library_scenario_run", "e2e_library_run_step"] {
        assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM {table}")), 0, "{table}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_sent_to_a_runner_waits_for_it_and_copies_its_steps_as_they_were() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    hub.runner.post("/jobs/claim", claim("robert-box", &TODAY)).await;
    let job_id = started(&hub, id, Some("robert-box")).await;

    let job = hub.dev.get(&format!("/jobs/{job_id}")).await["job"].clone();
    assert_eq!((job["kind"].as_str(), job["state"].as_str(), job["onRunner"].as_str(), job["onRunnerName"].as_str()), (Some("scenario-run"), Some("queued"), Some("robert-box"), Some("robert-box")));
    assert_eq!(job["video"], "on", "a scenario's run always records video");

    // The copy of its steps, written at the start: each library step and version, its title (the
    // login step's naming its account) and account, waiting for a result.
    let runs = hub.viewer.get(&format!("/library/scenarios/{id}/runs")).await;
    assert_eq!(runs.as_array().map(Vec::len), Some(1));
    assert_eq!((runs[0]["jobId"].as_i64(), runs[0]["state"].as_str(), runs[0]["runId"].clone(), runs[0]["requestedBy"].as_str()), (Some(job_id), Some("queued"), Value::Null, Some("Daria Dev")));
    let steps = runs[0]["steps"].as_array().unwrap();
    assert_eq!(
        steps.iter().map(|step| (step["position"].as_i64().unwrap(), step["stepId"].as_i64().unwrap(), step["title"].as_str().unwrap().to_string(), step["status"].clone())).collect::<Vec<_>>(),
        [(1, hub.sign_in, "Zaloguj jako admin".to_string(), Value::Null), (2, hub.pay, "Pay".to_string(), Value::Null), (3, hub.receipt, "Receipt".to_string(), Value::Null)]
    );
    assert_eq!((steps[0]["account"].as_str(), steps[1]["stepVersion"].as_i64()), (Some("admin"), Some(1)));
    assert_eq!(hub.dev.get("/projects/WEB/library/scenarios").await["scenarios"][0]["lastRun"]["jobId"], json!(job_id));

    // A later change to a step leaves the copy as it was.
    hub.dev.put_json(&format!("/library/steps/{}", hub.pay), json!({ "title": "Pay by card", "instruction": "Pay with the card {{CARD}}" })).await;
    let steps = hub.viewer.get(&format!("/library/scenarios/{id}/runs")).await[0]["steps"].clone();
    assert_eq!((steps[1]["title"].as_str(), steps[1]["stepVersion"].as_i64()), (Some("Pay"), Some(1)));

    // The list of runners says which run scenarios: the one that announces `scenario-run` and
    // `own-suite`, which the Run dialog offers by this work.
    hub.runner.post("/jobs/claim", claim("half", &["run", "explore", "org-model", "scenario-run"])).await;
    let known = hub.app.read(|connection| hub_mod_e2e::runners::known(connection, &hub.runner.user, chrono::Utc::now())).unwrap();
    let runs_scenarios = |id: &str| known.iter().find(|runner| runner.id == id).unwrap().work[0].what.contains(&"scenario runs".to_string());
    assert!(runs_scenarios("robert-box"));
    assert!(!runs_scenarios("half"), "a runner without its own suite never runs one");
    let (status, body) = start(&hub, id, Some("half")).await;
    assert_eq!((status, body["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some(RUNNER_TOO_OLD)));

    // Another runner that runs scenarios is not handed it; the one it was sent to is.
    assert_eq!(hub.runner.post("/jobs/claim", claim("cloud", &TODAY)).await, Value::Null);
    assert_eq!(hub.runner.post("/jobs/claim", claim("robert-box", &TODAY)).await["job"]["id"], json!(job_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_step_takes_its_result_from_the_report_and_those_after_a_failure_did_not_run() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    let job_id = started(&hub, id, None).await;

    // The report of team-hub's own suite has the setup of the account the scenario signs in as
    // first: its steps are not the scenario's.
    let mut report = fixture();
    let mut setup = report["run"]["results"][0].clone();
    setup["id"] = json!("5ce7a1f0c0ffee00000000000000000000000000000000000000000000000002");
    setup["testId"] = json!("tests/setup/admin.setup.e2e.ts::sign%20in%20as%20admin");
    setup["kind"] = json!("setup");
    setup["titlePath"] = json!(["sign in as admin"]);
    setup["file"] = json!("tests/setup/admin.setup.e2e.ts");
    setup["status"] = json!("passed");
    setup["attempts"][0]["status"] = json!("passed");
    setup["attempts"][0].as_object_mut().unwrap().remove("error");
    setup["attempts"][0]["steps"] = json!((0..3).map(|index| json!({ "id": format!("s:{index}"), "index": index, "kind": "step", "api": "test.step", "label": format!("{index}"), "status": "passed",
        "startedAt": "2026-12-09T10:00:00.000Z", "durationMs": 10, "events": [], "artifacts": [] })).collect::<Vec<_>>());
    report["run"]["results"].as_array_mut().unwrap().insert(0, setup);
    let posted = run_and_report(&hub, job_id, &report).await;
    let run_id = posted["run"]["id"].as_i64().unwrap();

    let runs = hub.viewer.get(&format!("/library/scenarios/{id}/runs")).await;
    let run = &runs[0];
    assert_eq!((run["state"].as_str(), run["runId"].as_i64()), (Some("succeeded"), Some(run_id)));
    let result_id = run["resultId"].as_i64().expect("the scenario's result, for the player");
    let detail = hub.dev.get(&format!("/runs/{run_id}")).await;
    let result = detail["results"].as_array().unwrap().iter().find(|result| result["id"] == json!(result_id)).expect("the result in the run").clone();
    assert_eq!(result["file"], "tests/scenario.e2e.ts");

    let steps = run["steps"].as_array().unwrap();
    let statuses: Vec<&str> = steps.iter().map(|step| step["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["passed", "failed", "not-run"]);
    assert_eq!((steps[0]["startedAt"].as_str(), steps[0]["durationMs"].as_i64()), (Some("2026-12-09T10:00:01.600Z"), Some(21000)));
    assert_eq!((steps[1]["errorCode"].as_str(), steps[1]["error"].as_str()), (Some("ACTION_FAILED"), Some("The agent could not finish the payment")));
    assert_eq!((steps[2]["startedAt"].clone(), steps[2]["error"].clone()), (Value::Null, Value::Null));
    assert!(!runs.to_string().contains(CARD), "no secret's value in the history");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_steps_of_a_run_that_ended_without_a_report_did_not_run() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    let queued = started(&hub, id, None).await;
    hub.dev.post(&format!("/jobs/{queued}/cancel"), json!({})).await;

    let runs = hub.viewer.get(&format!("/library/scenarios/{id}/runs")).await;
    assert_eq!((runs[0]["jobId"].as_i64(), runs[0]["state"].as_str()), (Some(queued), Some("cancelled")));
    assert!(runs[0]["steps"].as_array().unwrap().iter().all(|step| step["status"] == "not-run"), "{runs}");

    // While a run waits, its steps have no result yet; the newest run comes first.
    let waiting = started(&hub, id, None).await;
    let runs = hub.viewer.get(&format!("/library/scenarios/{id}/runs")).await;
    assert_eq!((runs[0]["jobId"].as_i64(), runs[1]["jobId"].as_i64()), (Some(waiting), Some(queued)));
    assert!(runs[0]["steps"].as_array().unwrap().iter().all(|step| step["status"].is_null()), "{runs}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_a_scenario_uses_is_not_deleted_and_the_runs_keep_its_title_once_it_is() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    let job_id = started(&hub, id, None).await;

    let (status, message) = hub.dev.refused(Method::DELETE, &format!("/library/steps/{}", hub.receipt), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "This step is used in scenarios of the library (1): take it out of each of them before deleting it"));

    hub.dev.put_json(&format!("/library/scenarios/{id}"), json!({ "name": "Checkout", "steps": [{ "stepId": hub.sign_in, "account": "admin" }, { "stepId": hub.pay }] })).await;
    hub.dev.delete(&format!("/library/steps/{}", hub.receipt)).await;

    let steps = hub.viewer.get(&format!("/library/scenarios/{id}/runs")).await[0]["steps"].clone();
    assert_eq!((steps[2]["title"].as_str(), steps[2]["stepId"].clone()), (Some("Receipt"), Value::Null));
    assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM e2e_library_run_step WHERE job_id = {job_id}")), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_goes_with_its_scenarios_the_steps_they_use_and_their_runs() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    started(&hub, id, None).await;

    hub.app
        .write(hub.admin.user.actor(), |tx| {
            let access = project_access(tx, &hub.admin.user, "WEB")?;

            delete_project(&hub.app, tx, &access, "WEB")
        })
        .unwrap();

    for table in ["e2e_library_step", "e2e_library_scenario", "e2e_library_scenario_step", "e2e_library_scenario_run", "e2e_library_run_step", "e2e_job"] {
        assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM {table}")), 0, "{table}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_test_of_a_scenarios_run_is_no_test_of_the_suite_to_pick_a_folder_by() {
    let hub = hub().await;
    let id = create(&hub, checkout(&hub)).await;
    let job_id = started(&hub, id, None).await;
    run_and_report(&hub, job_id, &fixture()).await;

    // A run of the suite with one test in `zz`, as many as the scenario's in `tests`: the first by
    // name would be `tests`, but the scenario's test is not one of the suite's.
    let mut suite = fixture();
    suite["run"]["id"] = json!("suite-run-1");
    suite["run"]["results"][0]["file"] = json!("zz/cart.e2e.ts");
    suite["run"]["results"][0]["testId"] = json!("zz/cart.e2e.ts::cart");
    suite["run"]["results"][0]["titlePath"] = json!(["cart"]);
    let (status, posted) = hub.dev.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), suite.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    let folder = hub.app.read(|connection| hub_mod_e2e::scenarios::default_folder(connection, project_id(&hub.app))).unwrap();
    assert_eq!(folder, "zz");
}

fn project_id(app: &App) -> Id {
    count(app, "SELECT id FROM project WHERE key = 'WEB'")
}
