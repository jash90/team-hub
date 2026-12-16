//! Explorations for AI agents (TEAM-29, `docs/e2e-jobs.md` → "Exploring the app"): the MCP tools
//! `list_explorations` and `get_exploration` let the next agent read what earlier explorations of a
//! project found: their goals, steps, findings, the issues filed from them and the library steps
//! saved from them. Never a secret's value or a test account's password of 6 characters or more.

mod common;

use axum::http::{Method, StatusCode};
use common::{connect_repo, member, person, person_in, project, switch_module, test_app, with_suite, Client};
use hub_app::{ApiResult, App, Module};
use hub_core::{ProjectRole, Role};
use hub_mod_e2e::E2eModule;
use serde_json::{json, Value};

/// An exploration of five steps and six findings, `finding-1` to `finding-6`.
const EXPLORATION: &str = include_str!("fixtures/report-explore-findings.json");
/// A run of the suite: no exploration.
const SUITE_RUN: &str = include_str!("fixtures/report-real.trimmed.json");
const APP_URL: &str = "http://127.0.0.1:4173/shop";
/// A password of the project, and an account's login and password (as `library_api.rs` has them).
const PASSWORD: &str = "Tajne-Haslo-42";
const USERNAME: &str = "owner@example.com";
const OWNER_PASSWORD: &str = "Inne-Haslo-77";

struct Hub {
    app: App,
    admin: Client,
    dev: Client,
    runner: Client,
    viewer: Client,
}

/// Project WEB with a repository and an app to explore, an administrator, two members and a viewer.
async fn hub() -> Hub {
    let app = test_app();
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    project(&app, &admin, "WEB", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);
    connect_repo(&app, "WEB", "acme/shop");
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/shop", "appUrl": APP_URL })).await;
    with_suite(&app, "WEB");

    Hub { app, admin, dev, runner, viewer }
}

/// `EXPLORATION` as the report of run `id`, started at `started_at`, toward `goal`.
fn exploration_at(id: &str, started_at: &str, goal: &str) -> String {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!(id);
    report["run"]["startedAt"] = json!(started_at);
    report["run"]["results"][0]["titlePath"] = json!([goal]);
    report["run"]["explore"]["goal"] = json!(goal);

    report.to_string()
}

async fn post_run(who: &Client, path: &str, report: &str) -> i64 {
    let (status, posted) = who.send_raw(Method::POST, path, Some("application/json"), report.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    posted["run"]["id"].as_i64().expect("a run")
}

/// The tool as the agents' MCP endpoint calls it: through the e2e module (`catalog.rs`).
fn call(app: &App, who: &Client, tool: &str, arguments: Value) -> ApiResult<Value> {
    E2eModule.call_tool(app, &who.user.through("e2e"), tool, &arguments).expect("the e2e module answers the tool")
}

fn refused(app: &App, who: &Client, tool: &str, arguments: Value) -> (StatusCode, String) {
    let error = call(app, who, tool, arguments).expect_err("refused");

    (error.status, error.message)
}

fn ids(list: &Value) -> Vec<i64> {
    list["explorations"].as_array().expect("a list").iter().map(|item| item["runId"].as_i64().unwrap()).collect()
}

/// Files findings of run `run_id` as issues, as the report's "Create bug" does; the issue keys.
async fn file(dev: &Client, run_id: i64, findings: &[&str]) -> Vec<String> {
    let drafts: Vec<Value> = findings.iter().map(|finding| json!({ "finding": finding, "summary": format!("Filed {finding}"), "description": "From an exploration" })).collect();
    let filed = dev.post(&format!("/runs/{run_id}/finding-issues"), json!({ "findings": drafts })).await;

    filed["created"].as_array().unwrap().iter().map(|issue| issue["key"].as_str().unwrap().to_string()).collect()
}

#[test]
fn the_tools_are_listed_read_only_with_their_arguments() {
    let tools = E2eModule.tools();
    let list = tools.iter().find(|tool| tool.name == "list_explorations").expect("list_explorations");
    let get = tools.iter().find(|tool| tool.name == "get_exploration").expect("get_exploration");

    assert!(list.read_only && get.read_only);
    assert_eq!(list.input_schema["required"], json!(["projectKey"]));
    assert_eq!(list.input_schema["properties"]["limit"]["maximum"], json!(50));
    assert_eq!(get.input_schema["required"], json!(["projectKey", "runId"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_list_a_project_s_explorations_newest_first_with_their_counts_and_the_account_used() {
    let Hub { app, dev, runner, viewer, .. } = hub().await;
    let older = post_run(&dev, "/projects/WEB/runs", &exploration_at("explore-older", "2026-12-08T09:00:00.000Z", "Explore the search")).await;
    let plain = post_run(&dev, "/projects/WEB/runs", &exploration_at("explore-plain", "2026-12-08T10:00:00.000Z", "Explore the cart")).await;
    // A run of the suite is no exploration, and is never listed.
    let suite = post_run(&dev, "/projects/WEB/runs", SUITE_RUN).await;

    // The newest is an exploration a job asked for, started signed in as the test account `owner`.
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": "Explore the account", "session": "owner" })).await;
    let job_id = job["id"].as_i64().unwrap();
    let claim = json!({ "runnerId": "explorer", "runnerName": "Cloud runner", "kinds": ["run", "explore", "org-model"] });
    assert_eq!(runner.post("/jobs/claim", claim).await["job"]["id"], json!(job_id));
    runner.patch(&format!("/jobs/{job_id}"), json!({ "state": "running", "step": "exploring" })).await;
    let signed_in = post_run(&runner, &format!("/projects/WEB/runs?job={job_id}"), &exploration_at("explore-signed-in", "2026-12-08T11:00:00.000Z", "Explore the account")).await;
    let done = runner.post(&format!("/jobs/{job_id}/finish"), json!({})).await;
    assert_eq!(done["state"], json!("succeeded"));

    // Posted last but started first, with a record that says what it did not keep (as the server
    // writes one cut to 2 MB, and keeps one posted so): listed last, by when it started.
    let mut late: Value = serde_json::from_str(&exploration_at("explore-late", "2026-12-08T08:00:00.000Z", "Explore the home page")).unwrap();
    late["run"]["explore"]["trimmed"] = json!({ "steps": 2, "findings": 1 });
    let late = post_run(&dev, "/projects/WEB/runs", &late.to_string()).await;

    file(&dev, plain, &["finding-1", "finding-3"]).await;

    let list = call(&app, &viewer, "list_explorations", json!({ "projectKey": "web" })).unwrap();
    assert_eq!(list["projectKey"], json!("WEB"));
    assert_eq!(ids(&list), vec![signed_in, plain, older, late]);
    assert!(!ids(&list).contains(&suite));

    let newest = &list["explorations"][0];
    assert_eq!(
        (newest["jobId"].as_i64(), newest["account"].as_str(), newest["goal"].as_str(), newest["startedAt"].as_str()),
        (Some(job_id), Some("owner"), Some("Explore the account"), Some("2026-12-08T11:00:00.000Z"))
    );
    assert_eq!(newest["finishedAt"], done["finishedAt"]);
    assert!(newest["finishedAt"].is_string(), "{done}");

    // Posted without a job: no job, no account; it ended as long after its start as the run took.
    let posted = &list["explorations"][1];
    let duration = posted["durationMs"].as_i64().expect("the run's duration");
    let started = chrono::DateTime::parse_from_rfc3339("2026-12-08T10:00:00.000Z").unwrap();
    let ended = chrono::DateTime::parse_from_rfc3339(posted["finishedAt"].as_str().unwrap()).unwrap();
    assert_eq!((ended - started).num_milliseconds(), duration);
    assert_eq!(
        (posted["jobId"].clone(), posted["account"].clone(), posted["status"].as_str(), posted["goal"].as_str()),
        (Value::Null, Value::Null, Some("failed"), Some("Explore the cart"))
    );
    assert_eq!((posted["steps"].clone(), posted["findings"].clone(), posted["findingsWithIssue"].clone()), (json!(5), json!(6), json!(2)));
    assert_eq!(posted["findingsNotKept"], json!(0));
    assert_eq!((list["explorations"][2]["findingsWithIssue"].clone(), list["explorations"][0]["findingsWithIssue"].clone()), (json!(0), json!(0)));

    // A trimmed record counts the steps it lost among its steps, and says how many findings it did not keep.
    let trimmed = &list["explorations"][3];
    assert_eq!((trimmed["steps"].clone(), trimmed["findings"].clone(), trimmed["findingsNotKept"].clone()), (json!(7), json!(6), json!(1)));
    let read = call(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": late })).unwrap();
    assert_eq!(read["trimmed"], json!({ "steps": 2, "findings": 1 }));

    // `limit` takes the newest; 1 to 50 of them.
    assert_eq!(ids(&call(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB", "limit": 2 })).unwrap()), vec![signed_in, plain]);
    for limit in [json!(0), json!(51), json!(-3), json!(2.5), json!("two")] {
        let (status, message) = refused(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB", "limit": limit }));
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "\"limit\" is a whole number from 1 to 50"), "{limit}");
    }
    assert_eq!(refused(&app, &viewer, "list_explorations", json!({})), (StatusCode::BAD_REQUEST, "\"projectKey\" is required".to_string()));
    assert_eq!(refused(&app, &viewer, "list_explorations", json!({ "projectKey": "NOPE" })).0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_read_one_exploration_with_its_steps_findings_filed_issues_and_saved_library_steps() {
    let Hub { app, admin, dev, viewer, .. } = hub().await;
    let run_id = post_run(&dev, "/projects/WEB/runs", EXPLORATION).await;
    let keys = file(&dev, run_id, &["finding-3"]).await;
    let saved = dev.post(&format!("/runs/{run_id}/library-steps"), json!([{ "stepIndex": 1, "decision": "new" }])).await;
    let library_id = saved["saved"][0]["stepId"].as_i64().expect("a library step");

    let read = call(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })).unwrap();
    assert_eq!(
        (read["runId"].as_i64(), read["goal"].as_str(), read["ended"].as_str(), read["status"].as_str(), read["account"].clone()),
        (Some(run_id), Some("Explore the cart and checkout like a first-time buyer, stop before paying"), Some("step-limit"), Some("failed"), Value::Null)
    );
    assert!(read["summary"].as_str().unwrap().starts_with("Checkout reaches the payment page"));

    // Every step with how it went.
    let steps = read["steps"].as_array().unwrap();
    assert_eq!(steps.iter().map(|step| step["index"].as_i64().unwrap()).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
    assert_eq!(
        steps[1],
        json!({ "index": 2, "title": "Discount code", "instruction": "Apply the code WELCOME10 at the cart", "status": "failed",
                "summary": "The code is refused as invalid.", "errorCode": "ASSERTION_FAILED" })
    );
    assert_eq!((steps[3]["summary"].clone(), steps[3]["errorCode"].clone()), (Value::Null, Value::Null));

    // Findings as the report lists them: issues before warnings, the most severe first; the one filed names its issue.
    let findings = read["findings"].as_array().unwrap();
    let order: Vec<&str> = findings.iter().map(|finding| finding["key"].as_str().unwrap()).collect();
    assert_eq!(order, vec!["finding-3", "finding-1", "finding-5", "finding-6", "finding-2", "finding-4"]);
    assert_eq!(
        (findings[0]["kind"].as_str(), findings[0]["severity"].as_i64(), findings[0]["title"].as_str(), findings[0]["issueKey"].as_str()),
        (Some("issue"), Some(5), Some("A valid discount code is refused"), Some(keys[0].as_str()))
    );
    assert_eq!(findings[0]["reproduction"], json!(["Open /cart", "Type WELCOME10 into Discount code", "Press Apply"]));
    assert_eq!((findings[0]["expected"].as_str(), findings[1]["issueKey"].clone()), (Some("WELCOME10 takes 10% off"), Value::Null));
    assert_eq!((findings[4]["kind"].as_str(), findings[4]["step"].as_i64(), findings[4]["path"].is_string()), (Some("warning"), Some(1), true));

    // The library step saved from its first step.
    assert_eq!(read["librarySteps"], json!([{ "id": library_id, "kind": "act", "title": "Cart quantities", "version": 1, "stepIndex": 1 }]));

    // Only the steps saved from the run read: another exploration of WEB has its own, and one with none has none
    // (both started earlier, so the run read stays the newest below).
    let other = post_run(&dev, "/projects/WEB/runs", &exploration_at("explore-other", "2026-12-08T07:00:00.000Z", "Explore the checkout")).await;
    let none = post_run(&dev, "/projects/WEB/runs", &exploration_at("explore-none", "2026-12-08T06:00:00.000Z", "Explore the menu")).await;
    let saved = dev.post(&format!("/runs/{other}/library-steps"), json!([{ "stepIndex": 4, "decision": "new" }])).await;
    let other_library_id = saved["saved"][0]["stepId"].as_i64().expect("a library step");
    let library_steps = |run: i64| call(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": run })).unwrap()["librarySteps"].clone();
    assert_eq!(library_steps(other), json!([{ "id": other_library_id, "kind": "act", "title": "Checkout", "version": 1, "stepIndex": 4 }]));
    assert_eq!(library_steps(run_id), read["librarySteps"]);
    assert_eq!(library_steps(none), json!([]));

    // A run id given as text is read as the number it is.
    let as_text = call(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id.to_string() })).unwrap();
    assert_eq!(as_text["runId"].as_i64(), Some(run_id));

    // An unknown run, a run of the suite, and an exploration of another project are no exploration of WEB.
    let suite = post_run(&dev, "/projects/WEB/runs", SUITE_RUN).await;
    project(&app, &admin, "OPS", false);
    let elsewhere = post_run(&dev, "/projects/OPS/runs", &exploration_at("explore-ops", "2026-12-08T12:00:00.000Z", "Explore OPS")).await;
    for missing in [run_id + 1000, suite, elsewhere] {
        assert_eq!(
            refused(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": missing })),
            (StatusCode::NOT_FOUND, "Exploration not found".to_string()),
            "{missing}"
        );
    }
    assert_eq!(call(&app, &viewer, "get_exploration", json!({ "projectKey": "OPS", "runId": elsewhere })).unwrap()["goal"], json!("Explore OPS"));

    for arguments in [json!({ "projectKey": "WEB" }), json!({ "projectKey": "WEB", "runId": "twelve" }), json!({ "projectKey": "WEB", "runId": null })] {
        assert_eq!(refused(&app, &viewer, "get_exploration", arguments.clone()), (StatusCode::BAD_REQUEST, "\"runId\" is required".to_string()), "{arguments}");
    }
    assert_eq!(refused(&app, &viewer, "get_exploration", json!({ "runId": run_id })), (StatusCode::BAD_REQUEST, "\"projectKey\" is required".to_string()));

    // An issue the caller cannot see (here put into a private project by hand) is neither named nor counted.
    project(&app, &admin, "SEC", true);
    app.db.write(|tx| Ok(tx.execute("UPDATE issue SET project_id = (SELECT id FROM project WHERE key = 'SEC') WHERE key = ?1", [&keys[0]])?)).unwrap();
    let filed_as = |who: &Client| {
        let read = call(&app, who, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })).unwrap();
        let listed = call(&app, who, "list_explorations", json!({ "projectKey": "WEB" })).unwrap();
        (read["findings"][0]["issueKey"].clone(), listed["explorations"][0]["findingsWithIssue"].clone())
    };
    assert_eq!(filed_as(&viewer), (Value::Null, json!(0)));
    assert_eq!(filed_as(&admin), (json!(keys[0]), json!(1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn explorations_of_a_project_nobody_may_see_are_not_there_for_them() {
    let Hub { app, admin, dev, viewer, .. } = hub().await;
    let run_id = post_run(&dev, "/projects/WEB/runs", EXPLORATION).await;

    // Another organization, also one with a project of the same key, never reaches WEB's.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);
    assert_eq!(refused(&app, &olga, "list_explorations", json!({ "projectKey": "WEB" })).0, StatusCode::NOT_FOUND);
    assert_eq!(refused(&app, &olga, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })).0, StatusCode::NOT_FOUND);
    project(&app, &olga, "WEB", false);
    assert_eq!(call(&app, &olga, "list_explorations", json!({ "projectKey": "WEB" })).unwrap()["explorations"], json!([]));
    assert_eq!(refused(&app, &olga, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })), (StatusCode::NOT_FOUND, "Exploration not found".to_string()));

    for tool in ["list_findings", "list_scenarios", "get_exploration_artifacts"] {
        assert_eq!(refused(&app, &olga, tool, json!({"projectKey":"WEB", "runId":run_id})).0, StatusCode::NOT_FOUND);
    }

    // A private project is there only for its members.
    project(&app, &admin, "SEC", true);
    let hidden = post_run(&admin, "/projects/SEC/runs", &exploration_at("explore-sec", "2026-12-08T12:00:00.000Z", "Explore SEC")).await;
    assert_eq!(refused(&app, &viewer, "list_explorations", json!({ "projectKey": "SEC" })).0, StatusCode::NOT_FOUND);
    assert_eq!(refused(&app, &viewer, "get_exploration", json!({ "projectKey": "SEC", "runId": hidden })).0, StatusCode::NOT_FOUND);
    assert_eq!(ids(&call(&app, &admin, "list_explorations", json!({ "projectKey": "SEC" })).unwrap()), vec![hidden]);

    // A project that switched the e2e module off has no explorations, until it switches it back on.
    switch_module(&app, &admin, "WEB", false);
    assert_eq!(refused(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB" })).0, StatusCode::NOT_FOUND);
    assert_eq!(refused(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })).0, StatusCode::NOT_FOUND);
    switch_module(&app, &admin, "WEB", true);
    assert_eq!(ids(&call(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB" })).unwrap()), vec![run_id]);
    assert_eq!(call(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })).unwrap()["runId"], json!(run_id));
}

/// `EXPLORATION` with the project's password, an account's password and a redacted secret in every
/// text an agent reads of it.
fn exploration_with_secrets() -> String {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!("explore-with-secrets");
    let explore = &mut report["run"]["explore"];
    explore["goal"] = json!(format!("Sign in as {USERNAME} with {OWNER_PASSWORD} and pay with {PASSWORD}"));
    explore["summary"] = json!(format!("Paying with {} worked", PASSWORD.to_lowercase()));
    let step = &mut explore["steps"][0];
    step["title"] = json!(format!("Pay with {PASSWORD}"));
    step["instruction"] = json!(format!("Type <secret:SHOP_PASSWORD> then {PASSWORD}, then {OWNER_PASSWORD}"));
    step["summary"] = json!(format!("{PASSWORD} was accepted"));
    let finding = &mut explore["findings"][0];
    finding["title"] = json!(format!("The password {PASSWORD} is shown"));
    finding["expected"] = json!(format!("{OWNER_PASSWORD} stays hidden"));
    finding["actual"] = json!(format!("The page prints {PASSWORD}"));
    finding["reproduction"] = json!([format!("Type {PASSWORD}"), "Press Pay"]);
    finding["path"] = json!(format!("/pay?code={PASSWORD}"));
    report["run"]["results"][0]["titlePath"] = json!([explore["goal"].clone()]);

    report.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn no_secret_value_or_account_password_reaches_an_agent() {
    let Hub { app, admin, dev, viewer, .. } = hub().await;
    // Its first step is saved to the library before the project has the secret: the title keeps the value.
    let run_id = post_run(&dev, "/projects/WEB/runs", &exploration_with_secrets()).await;
    dev.post(&format!("/runs/{run_id}/library-steps"), json!([{ "stepIndex": 1, "decision": "new" }])).await;
    admin
        .put_json("/projects/WEB/settings", json!({ "secrets": { "SHOP_PASSWORD": PASSWORD, "OWNER_USER": USERNAME, "OWNER_PASSWORD": OWNER_PASSWORD } }))
        .await;
    app.db
        .write(|tx| Ok(tx.execute(r#"UPDATE e2e_settings SET accounts = '[{"name":"owner","usernameSecret":"OWNER_USER","passwordSecret":"OWNER_PASSWORD"}]'"#, [])?))
        .unwrap();
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 1);
    let saved_title: String = app.read(|connection| Ok(connection.query_row("SELECT title FROM e2e_library_step WHERE source_run_id = ?1", [run_id], |row| row.get(0))?)).unwrap();
    assert_eq!(saved_title, format!("Pay with {PASSWORD}"));

    let list = call(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB" })).unwrap();
    let read = call(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": run_id })).unwrap();

    for answer in [&list, &read] {
        let text = answer.to_string().to_lowercase();
        assert!(!text.contains(&PASSWORD.to_lowercase()) && !text.contains(&OWNER_PASSWORD.to_lowercase()), "{answer}");
    }

    // Each value is written as its name, as a saved step writes it; a login stays plain, and what e2e redacted stays a name.
    assert_eq!(list["explorations"][0]["goal"], json!(format!("Sign in as {USERNAME} with <secret:owner.password> and pay with {{{{SHOP_PASSWORD}}}}")));
    assert_eq!(read["summary"], json!("Paying with {{SHOP_PASSWORD}} worked"));
    assert_eq!(
        (read["steps"][0]["title"].as_str(), read["steps"][0]["instruction"].as_str(), read["steps"][0]["summary"].as_str()),
        (Some("Pay with {{SHOP_PASSWORD}}"), Some("Type <secret:SHOP_PASSWORD> then {{SHOP_PASSWORD}}, then <secret:owner.password>"), Some("{{SHOP_PASSWORD}} was accepted"))
    );
    let finding = read["findings"].as_array().unwrap().iter().find(|finding| finding["key"] == "finding-1").unwrap().clone();
    assert_eq!(
        (finding["title"].as_str(), finding["expected"].as_str(), finding["actual"].as_str(), finding["path"].as_str()),
        (Some("The password {{SHOP_PASSWORD}} is shown"), Some("<secret:owner.password> stays hidden"), Some("The page prints {{SHOP_PASSWORD}}"), Some("/pay?code={{SHOP_PASSWORD}}"))
    );
    assert_eq!(finding["reproduction"], json!(["Type {{SHOP_PASSWORD}}", "Press Pay"]));
    // A library step saved before the secret was set names it too.
    assert_eq!(read["librarySteps"][0]["title"], json!("Pay with {{SHOP_PASSWORD}}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_page_through_selected_explorations_even_when_start_times_tie() {
    let Hub { app, dev, viewer, .. } = hub().await;
    let post = |id| exploration_at(id, "2026-12-08T10:00:00.000Z", "Explore the cart");
    let a = post_run(&dev, "/projects/WEB/runs", &post("page-a")).await;
    let b = post_run(&dev, "/projects/WEB/runs", &post("page-b")).await;
    let c = post_run(&dev, "/projects/WEB/runs", &post("page-c")).await;
    let suite = post_run(&dev, "/projects/WEB/runs", SUITE_RUN).await;
    let mut args = json!({"projectKey":"WEB","limit":1,"runIds":[a,c,c,suite]});
    let first = call(&app, &viewer, "list_explorations", args.clone()).unwrap();
    assert_eq!(ids(&first), vec![c]);
    assert_eq!(first["nextBeforeRunId"], c);
    args["beforeRunId"] = first["nextBeforeRunId"].clone();
    let last = call(&app, &viewer, "list_explorations", args).unwrap();
    assert_eq!(ids(&last), vec![a]);
    assert_eq!(last.get("nextBeforeRunId"), Some(&Value::Null));
    let unfiltered = call(&app, &viewer, "list_explorations", json!({"projectKey":"WEB","beforeRunId":c})).unwrap();
    assert_eq!(ids(&unfiltered), vec![b, a]);
    for invalid in [json!([]), json!([0]), json!(["1"]), json!([1.5]), json!(vec![a; 51])] {
        let args = json!({"projectKey":"WEB","runIds":invalid});
        assert_eq!(refused(&app, &viewer, "list_explorations", args).0, StatusCode::BAD_REQUEST);
    }
    let args = json!({"projectKey":"WEB","beforeRunId":suite});
    assert_eq!(refused(&app, &viewer, "list_explorations", args).0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn focused_tools_only_read_the_selected_projects_exploration() {
    let Hub { app, admin, dev, viewer, .. } = hub().await;
    let run = post_run(&dev, "/projects/WEB/runs", EXPLORATION).await;
    let suite = post_run(&dev, "/projects/WEB/runs", SUITE_RUN).await;
    project(&app, &admin, "ALT", false);
    let args = json!({"projectKey":"WEB","runId":run});
    let read = |name| call(&app, &viewer, name, args.clone()).unwrap();
    assert_eq!(read("list_findings")["findings"], read("get_exploration")["findings"]);
    assert_eq!(read("list_scenarios")["jobs"], json!([]));
    assert_eq!(read("get_exploration_artifacts")["artifacts"], json!([]));
    let id = app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_artifact (run_id,path,kind,size,stored,created_at) VALUES (?1,'shot.png','image',42,'private-path','2026-12-08')",
                [run],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .unwrap();
    let stored = read("get_exploration_artifacts");
    assert_eq!(stored["artifacts"], json!([{"id":id,"path":"shot.png","kind":"image","size":42,"url":format!("/api/m/e2e/artifacts/{id}")}]));
    for name in ["list_findings", "list_scenarios", "get_exploration_artifacts"] {
        for invalid in [json!({"projectKey":"ALT","runId":run}), json!({"projectKey":"WEB","runId":suite})] {
            assert_eq!(refused(&app, &viewer, name, invalid).0, StatusCode::NOT_FOUND);
        }
    }
}
