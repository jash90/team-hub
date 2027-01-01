//! Explorations (TEAM-25, `docs/e2e-jobs.md` → "Exploring the app"): a member asks for the app at
//! the project's address to be explored toward a goal, a runner that explores claims the job, runs
//! `e2e explore` and posts the report, and the report's record of the exploration is kept with the
//! run. No real app is reached: the address is a local one nothing listens on, and the "runner" is
//! this test posting what `e2e explore` would write.

mod common;

use axum::http::{Method, StatusCode};
use common::{connect_repo, issue, member, person, person_in, project, test_app, with_suite, Client};
use hub_app::services::issues::{issue_id_by_key, row_by_id};
use hub_app::{App, Module};
use hub_core::{ProjectRole, Role};
use hub_mod_e2e::file_chooser::FILE_CHOOSER_HINT;
use hub_mod_e2e::E2eModule;
use serde_json::{json, Value};

/// Where the app explorations open lives in these tests: a local address of a fake app.
const APP_URL: &str = "http://127.0.0.1:4173/shop";
const GOAL: &str = "Explore the cart like a first-time buyer and stop before paying";

struct Hub {
    app: App,
    admin: Client,
    /// A member of every open project: asks for explorations.
    dev: Client,
    /// Another member, whose token a runner uses.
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

/// A claim from a runner that can do `kinds`.
fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Cloud runner", "kinds": kinds })
}

/// The report `e2e explore` writes (`schema/report-v1.schema.json` of the e2e package): one result
/// under the virtual file `explore`, titled by the goal, and the record of the exploration.
fn explore_report(goal: &str) -> String {
    json!({
        "schemaVersion": "report-1",
        "run": {
            "id": "explore-run-1",
            "status": "failed",
            "startedAt": "2026-12-08T10:00:00.000Z",
            "finishedAt": "2026-12-08T10:04:00.000Z",
            "runner": { "name": "e2e", "version": "0.26.1" },
            "serialGroups": [],
            "errors": [],
            "results": [{ "id": "0123456789abcdef0123456789abcdef", "titlePath": [goal], "file": "explore", "targetId": "web", "status": "failed", "attempts": [] }],
            "explore": {
                "goal": goal,
                "budgets": { "maxSteps": 8, "timeoutMs": 600000 },
                "ended": "finished",
                "summary": "Checkout works, but the cart total lags behind its quantities.",
                "steps": [{ "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                            "startedAt": "2026-12-08T10:00:10.000Z", "durationMs": 19470 }],
                "findings": [{ "id": "finding-1", "index": 0, "step": 1, "kind": "issue", "severity": 4, "title": "Cart total does not update",
                               "expected": "The total follows the quantity", "actual": "The total stays as it was",
                               "reproduction": ["Open /cart", "Raise the quantity of the first line"], "path": "/cart",
                               "reportedAt": "2026-12-08T10:00:20.000Z" }]
            }
        }
    })
    .to_string()
}

async fn post_report(who: &Client, path: &str, report: &str) -> (StatusCode, Value) {
    who.send_raw(Method::POST, path, Some("application/json"), report.as_bytes().to_vec()).await
}

fn audited(app: &App) -> Vec<(String, String, Option<String>, Value)> {
    app.read(|connection| {
        hub_app::db::query_all(connection, "SELECT kind, target_label, project, detail FROM org_audit WHERE org_id = 1 ORDER BY id", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or(Value::Null)))
        })
    })
    .expect("the audit log")
}

/// Marks organization 1 by `column` as one that is to be deleted (TEAM-63) or suspended (TEAM-178), or
/// takes that back.
fn freeze(app: &App, column: &str, frozen: bool) {
    let value = if frozen { "'2026-01-08T00:00:00.000Z'" } else { "NULL" };

    app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET {column} = {value} WHERE id = 1"), [])?)).unwrap();
}

fn assert_frozen((status, answer): (StatusCode, Value), what: &str) {
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::LOCKED, Some("org_frozen")), "{what}: {answer}");
}

// ---------- the app to explore ----------

#[tokio::test(flavor = "multi_thread")]
async fn the_app_to_explore_is_set_by_a_project_administrator_and_written_to_the_audit_log() {
    let Hub { app, admin, dev, viewer, .. } = hub().await;

    // Anyone who sees the project reads it; the hub set it as the administrator.
    assert_eq!(viewer.get("/projects/WEB/settings").await["appUrl"], APP_URL);
    let entry = audited(&app).into_iter().rfind(|(kind, ..)| kind == "settings.changed").expect("the save is in the audit log");
    assert_eq!((entry.1.as_str(), entry.2.as_deref()), ("e2e", Some("WEB")));
    assert!(entry.3["changes"]["appUrl"].to_string().contains(APP_URL), "{}", entry.3);

    // A member who is not the project's administrator cannot change it.
    assert_eq!(dev.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "appUrl": "https://other.example.com" }))).await.0, StatusCode::FORBIDDEN);

    // An address of the web only, and never with a password in it.
    for wrong in ["staging.example.com", "ftp://example.com", "https://", "javascript:alert(1)"] {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "appUrl": wrong }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
        assert!(message.contains("http:// or https://"), "{wrong}: {message}");
    }
    let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "appUrl": "https://ada:pw@staging.example.com" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("user name or password"), "{message}");
    // A test runner opens plain http only on its own computer.
    let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "appUrl": "http://staging.example.com" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("http:// only on its own computer"), "{message}");
    assert!(!audited(&app).iter().any(|entry| entry.3.to_string().contains("ada:pw")), "a refused address is written nowhere");

    // A save that leaves it out keeps it; null takes it away, and that is written down too.
    assert_eq!(admin.put_json("/projects/WEB/settings", json!({ "ref": "develop" })).await["appUrl"], APP_URL);
    let before = audited(&app).len();
    assert_eq!(admin.put_json("/projects/WEB/settings", json!({ "appUrl": null })).await["appUrl"], Value::Null);
    let after = audited(&app);
    assert_eq!(after.len(), before + 1);
    assert!(after.last().unwrap().3["changes"]["appUrl"].to_string().contains(APP_URL));
}

// ---------- an exploration from start to report ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_member_starts_an_exploration_a_runner_that_explores_carries_it_out_and_the_report_stays_with_the_project() {
    let Hub { app, admin, dev, runner, viewer } = hub().await;
    let key = issue(&app, &dev, "WEB", "Cart totals");
    let goal = format!("{GOAL}, see {key}");

    // A viewer cannot start one.
    assert_eq!(viewer.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": goal }))).await.0, StatusCode::FORBIDDEN);

    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": format!("  {goal}\n"), "filter": "tests/ignored.e2e.ts" })).await;
    assert_eq!(
        (job["kind"].as_str(), job["state"].as_str(), job["goal"].as_str(), job["appUrl"].as_str(), job["repo"].as_str()),
        (Some("explore"), Some("queued"), Some(goal.as_str()), Some(APP_URL), Some("acme/shop"))
    );
    assert_eq!((job["filter"].clone(), job["suite"].clone(), job["requestedBy"].clone()), (Value::Null, Value::Null, json!(dev.user.id)));
    let id = job["id"].as_i64().expect("a job id");
    let path = format!("/jobs/{id}");

    // The job keeps the address it was asked for, whatever the settings say later.
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": "https://elsewhere.example.com" })).await;
    assert_eq!(viewer.get(&path).await["job"]["appUrl"], APP_URL);

    // A runner that does not say it explores is never handed one: an older runner would run the
    // whole suite instead.
    assert_eq!(runner.post("/jobs/claim", json!({ "runnerId": "old-runner" })).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", claim("lister", &["run", "list", "suites"])).await, Value::Null);
    assert_eq!(viewer.get(&path).await["job"]["state"], "queued");

    let claimed = runner.post("/jobs/claim", claim("explorer", &["run", "list", "suites", "explore"])).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    // The runner is handed the goal with the hint about the file chooser after it (TEAM-88); the job
    // keeps the goal as typed.
    let handed = format!("{goal}\n\n{FILE_CHOOSER_HINT}");
    assert_eq!((claimed["job"]["goal"].as_str(), claimed["job"]["appUrl"].as_str()), (Some(handed.as_str()), Some(APP_URL)));
    assert_eq!(viewer.get(&path).await["job"]["goal"], goal.as_str());

    runner.patch(&path, json!({ "state": "running", "step": "exploring" })).await;
    // `e2e explore` echoes the goal it was given, the hint too, as the record's goal and the result's title.
    let (status, posted) = post_report(&runner, &format!("/projects/WEB/runs?job={id}"), &explore_report(&handed)).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let run_id = posted["run"]["id"].clone();
    let done = runner.post(&format!("{path}/finish"), json!({})).await;
    assert_eq!((done["state"].as_str(), done["runId"].clone()), (Some("succeeded"), run_id.clone()));

    // The record of the exploration is kept with the run, for anyone who sees the project.
    let detail = viewer.get(&format!("/runs/{run_id}")).await;
    assert_eq!(detail["jobId"], json!(id));
    assert_eq!((detail["explore"]["goal"].as_str(), detail["explore"]["ended"].as_str()), (Some(goal.as_str()), Some("finished")));
    assert_eq!(detail["explore"]["findings"][0]["title"], "Cart total does not update");
    assert_eq!(detail["explore"]["findings"][0]["reproduction"], json!(["Open /cart", "Raise the quantity of the first line"]));
    assert_eq!(detail["explore"]["steps"].as_array().map(Vec::len), Some(1));

    // The issue the goal names is what was explored, not an issue the exploration verifies.
    let links: i64 = app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM link WHERE to_kind = 'issue'", [], |row| row.get(0))?)).unwrap();
    assert_eq!(links, 0);

    // Its result stays with the run, for the session view, but is no test of the project's: not
    // in its tests, its counts, nor the tests "Run tests" offers when no runner lists them.
    assert_eq!((detail["results"][0]["file"].as_str(), detail["results"][0]["title"].as_str()), (Some("explore"), Some(goal.as_str())));
    let page = viewer.get("/projects/WEB").await;
    assert_eq!((page["tests"].clone(), page["counts"]["total"].clone(), page["counts"]["failing"].clone()), (json!([]), json!(0), json!(0)));
    // Nothing people see carries the hint: the job, the record, the result, the list of explorations.
    assert_eq!(viewer.get(&path).await["job"]["goal"], goal.as_str());
    let listed = viewer.get("/projects/WEB/explorations").await;
    assert_eq!(listed["explorations"][0]["goal"], goal.as_str(), "{listed}");

    // A run of the suite takes no goal and keeps no such record, whatever is posted with it.
    let plain = dev.post("/projects/WEB/jobs", json!({ "goal": GOAL })).await;
    assert_eq!((plain["kind"].as_str(), plain["goal"].clone(), plain["appUrl"].clone()), (Some("run"), Value::Null, Value::Null));
}

/// A run of the suite, started an hour before the exploration of `explore_report`, with one test that passed.
fn suite_report() -> String {
    let mut report: Value = serde_json::from_str(&explore_report(GOAL)).unwrap();
    let run = report["run"].as_object_mut().unwrap();
    run.remove("explore");
    run.insert("id".into(), json!("suite-run-1"));
    run.insert("status".into(), json!("passed"));
    run.insert("startedAt".into(), json!("2026-12-08T09:00:00.000Z"));
    run.insert("finishedAt".into(), json!("2026-12-08T09:02:00.000Z"));
    run.insert(
        "results".into(),
        json!([{ "id": "fedcba9876543210fedcba9876543210", "titlePath": ["the cart adds a product"], "file": "tests/cart.e2e.ts", "targetId": "web", "status": "passed", "attempts": [] }]),
    );

    report.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_is_listed_with_the_runs_but_is_never_the_latest_run_of_the_suite() {
    let Hub { app, dev, runner, viewer, .. } = hub().await;
    let key = issue(&app, &dev, "WEB", "Cart totals");
    let module = E2eModule;
    let latest_for_agents = || module.call_tool(&app, &viewer.user, "list_failing_tests", &json!({ "projectKey": "WEB" })).unwrap().unwrap()["latestRun"].clone();
    let panel_of = |key: &str| {
        app.read(|connection| {
            let (issue_id, _) = issue_id_by_key(connection, hub_app::services::orgs::FIRST_ORG, key)?.expect("the issue");
            let row = row_by_id(&app, connection, issue_id)?;

            module.issue_presentation().issue_panel(&app, connection, &row, &viewer.user)
        })
        .expect("a panel")
    };

    // Only an exploration has arrived: the project has no run of its suite, so the Tests page
    // shows its empty state, agents hear of no latest run, and issues show no tests panel.
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &explore_report(GOAL)).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let explored_id = posted["run"]["id"].clone();
    let page = viewer.get("/projects/WEB").await;
    assert_eq!(page["latestRun"], Value::Null);
    assert_eq!((page["runs"][0]["id"].clone(), page["runs"][0]["explored"].clone()), (explored_id.clone(), json!(true)));
    assert_eq!(latest_for_agents(), Value::Null);
    assert_eq!(panel_of(&key), None);

    // A run of the suite, older than the exploration: it is the latest run, while the runs list
    // holds both, newest first, the exploration marked as one.
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &suite_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let suite_id = posted["run"]["id"].clone();
    let page = viewer.get("/projects/WEB").await;
    assert_eq!((page["latestRun"]["id"].clone(), page["latestRun"]["explored"].clone()), (suite_id.clone(), json!(false)));
    let runs: Vec<(Value, Value)> = page["runs"].as_array().unwrap().iter().map(|run| (run["id"].clone(), run["explored"].clone())).collect();
    assert_eq!(runs, vec![(explored_id.clone(), json!(true)), (suite_id.clone(), json!(false))]);
    assert_eq!(page["counts"]["total"], json!(1));
    assert_eq!(latest_for_agents()["id"], suite_id);
    assert!(panel_of(&key).is_some());

    // The exploration's result verifies no issue, not even one linked by hand.
    let detail = viewer.get(&format!("/runs/{explored_id}")).await;
    assert_eq!(detail["run"]["explored"], json!(true));
    let test_id = detail["results"][0]["testId"].as_i64().expect("the exploration's result");
    let (status, message) = dev.refused(Method::PUT, &format!("/tests/{test_id}/issues/{key}"), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The result of an exploration is no test and verifies no issue"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_of_the_suite_that_also_explored_stays_a_run_of_the_suite_without_its_exploration_among_the_tests() {
    let Hub { app, dev, runner, viewer, .. } = hub().await;
    let key = issue(&app, &dev, "WEB", "Cart totals");
    // The suite's tests and, beside them, what the framework explored of a change: a record of
    // it and a result under the virtual file `explore`.
    let mut report: Value = serde_json::from_str(&suite_report()).unwrap();
    let explored: Value = serde_json::from_str(&explore_report(GOAL)).unwrap();
    report["run"]["explore"] = explored["run"]["explore"].clone();
    report["run"]["results"].as_array_mut().unwrap().push(explored["run"]["results"][0].clone());

    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["run"]["explored"], json!(false));
    let page = viewer.get("/projects/WEB").await;
    assert_eq!((page["latestRun"]["id"].clone(), page["latestRun"]["explored"].clone()), (posted["run"]["id"].clone(), json!(false)));
    assert_eq!((page["runs"][0]["explored"].clone(), page["counts"]["total"].clone()), (json!(false), json!(1)));
    assert_eq!(page["tests"][0]["file"], "tests/cart.e2e.ts");

    // Each result says whether it is the exploration's, as linking it decides: "Create bug" is not
    // offered for the one the server would refuse to link the new issue to, and is for the others.
    let detail = viewer.get(&format!("/runs/{}", posted["run"]["id"])).await;
    let results = detail["results"].as_array().unwrap();
    let of = |file: &str| results.iter().find(|result| result["file"] == file).cloned().expect(file);
    let (explored, cart) = (of("explore"), of("tests/cart.e2e.ts"));
    assert_eq!((explored["exploration"].clone(), cart["exploration"].clone()), (json!(true), json!(false)));
    for result in [&explored, &cart] {
        let session = viewer.get(&format!("/results/{}", result["id"])).await;
        assert_eq!(session["result"]["exploration"], result["exploration"]);
    }

    let (status, message) = dev.refused(Method::PUT, &format!("/tests/{}/issues/{key}", explored["testId"]), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The result of an exploration is no test and verifies no issue"));
    dev.put(&format!("/tests/{}/issues/{key}", cart["testId"])).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_in_a_file_named_explore_from_a_run_of_the_suite_is_still_a_test() {
    let Hub { runner, viewer, .. } = hub().await;
    let mut report: Value = serde_json::from_str(&explore_report(GOAL)).unwrap();
    report["run"].as_object_mut().unwrap().remove("explore");

    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let page = viewer.get("/projects/WEB").await;
    assert_eq!((page["tests"][0]["file"].as_str(), page["counts"]["failing"].clone()), (Some("explore"), json!(1)));
}

// ---------- an exploration started signed in (TEAM-28 follow-up) ----------

/// The report of `e2e explore --session owner` (TEAM-27), as run 15 of project AT had it: the setup
/// test that signs in as the office owner, then the exploration. `kind` is what the report says of
/// the setup (`None`: nothing, as a report before `kind` did).
fn signed_in_report(id: &str, started_at: &str, setup_file: &str, kind: Option<&str>, setup_status: &str) -> String {
    let mut report: Value = serde_json::from_str(&exploration_at(id, started_at, GOAL)).unwrap();
    let mut setup = json!({ "id": "5e7095e7095e7095e7095e7095e7095e", "titlePath": ["sign in as the office owner"], "file": setup_file, "targetId": "web",
                            "status": setup_status, "attempts": [] });

    if let Some(kind) = kind {
        setup["kind"] = json!(kind);
    }

    report["run"]["results"].as_array_mut().unwrap().insert(0, setup);

    report.to_string()
}

/// What the Tests page, the list of explorations and agents say of the project WEB.
async fn suite_view(app: &App, viewer: &Client) -> (Value, Value, Value) {
    let page = viewer.get("/projects/WEB").await;
    let explorations = viewer.get("/projects/WEB/explorations").await;
    let failing = E2eModule.call_tool(app, &viewer.user, "list_failing_tests", &json!({ "projectKey": "WEB" })).unwrap().unwrap();

    (page, explorations, failing)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_started_signed_in_is_listed_with_the_explorations_and_its_sign_in_is_no_test_of_the_suite() {
    let Hub { app, dev, runner, viewer, .. } = hub().await;
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "session": "owner" })).await;
    let id = job["id"].as_i64().unwrap();
    // Started signed in, it goes only to a runner that starts one so (TEAM-27).
    assert_eq!(runner.post("/jobs/claim", claim("explorer", &["run", "explore", "org-model"])).await["job"]["id"], json!(id));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;

    // The sign-in failed: were the run taken for one of the suite, its failure would be the project's.
    let report = signed_in_report("explore-run-15", "2026-12-08T10:00:00.000Z", "setup/owner.setup.e2e.ts", Some("setup"), "failed");
    let (status, posted) = post_report(&runner, &format!("/projects/WEB/runs?job={id}"), &report).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let run_id = posted["run"]["id"].clone();
    assert_eq!(posted["run"]["explored"], json!(true));

    let shows_it_as_an_exploration = |(page, explorations, failing): (Value, Value, Value)| {
        assert_eq!(explorations["explorations"].as_array().unwrap().iter().map(|item| item["id"].clone()).collect::<Vec<_>>(), vec![run_id.clone()]);
        assert_eq!((page["latestRun"].clone(), page["runs"][0]["explored"].clone()), (Value::Null, json!(true)));
        assert_eq!((page["tests"].clone(), page["counts"]["total"].clone(), page["counts"]["failing"].clone()), (json!([]), json!(0), json!(0)));
        assert_eq!((failing["latestRun"].clone(), failing["tests"].clone(), failing["failing"].clone()), (Value::Null, json!(0), json!([])));
    };
    shows_it_as_an_exploration(suite_view(&app, &viewer).await);

    // Its run keeps both results, the sign-in first among the failures, for the session view.
    let detail = viewer.get(&format!("/runs/{run_id}")).await;
    assert_eq!(detail["run"]["explored"], json!(true));
    let files: Vec<&str> = detail["results"].as_array().unwrap().iter().map(|result| result["file"].as_str().unwrap()).collect();
    assert_eq!(files, vec!["explore", "setup/owner.setup.e2e.ts"]);

    // Run 15 as production stored it, before a result said it was a setup: the job that produced
    // it still makes it an exploration, with no change to its rows.
    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_result SET setup = 0", [])?)).unwrap();
    shows_it_as_an_exploration(suite_view(&app, &viewer).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_job_a_run_is_an_exploration_when_nothing_but_setups_ran_beside_it() {
    let Hub { runner, viewer, .. } = hub().await;

    // Posted by CI: the report says the sign-in is a setup.
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &signed_in_report("ci-signed-in", "2026-12-08T10:00:00.000Z", "setup/owner.setup.e2e.ts", Some("setup"), "passed")).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["run"]["explored"], json!(true));

    // A test of the suite beside the exploration, which no job explains, keeps it a run of the suite (TEAM-25).
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &signed_in_report("ci-suite", "2026-12-08T11:00:00.000Z", "tests/owner.e2e.ts", None, "passed")).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["run"]["explored"], json!(false));
    assert_eq!(viewer.get("/projects/WEB").await["latestRun"]["id"], posted["run"]["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_the_suite_shares_with_an_exploration_keeps_what_the_runs_of_the_suite_said() {
    let Hub { app, runner, viewer, .. } = hub().await;
    let setup_file = "setup/owner.setup.e2e.ts";
    // The suite signs in too, and passes; an hour later the exploration's sign-in fails.
    let mut suite: Value = serde_json::from_str(&suite_report()).unwrap();
    suite["run"]["results"].as_array_mut().unwrap().insert(
        0,
        json!({ "id": "5e7095e7095e7095e7095e7095e7095f", "kind": "setup", "titlePath": ["sign in as the office owner"], "file": setup_file, "targetId": "web", "status": "passed", "attempts": [] }),
    );
    let (_, posted) = post_report(&runner, "/projects/WEB/runs", &suite.to_string()).await;
    let suite_id = posted["run"]["id"].clone();
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &signed_in_report("explore-later", "2026-12-08T10:00:00.000Z", setup_file, Some("setup"), "failed")).await;
    assert_eq!((status, posted["run"]["explored"].clone()), (StatusCode::OK, json!(true)), "{posted}");

    let sign_in = |page: &Value| page["tests"].as_array().unwrap().iter().find(|test| test["file"] == setup_file).cloned().expect("the sign-in is a test of the suite");
    let (page, _, failing) = suite_view(&app, &viewer).await;
    assert_eq!((sign_in(&page)["status"].as_str(), sign_in(&page)["lastRunId"].clone()), (Some("passed"), suite_id.clone()));
    assert_eq!((page["counts"]["total"].clone(), page["counts"]["failing"].clone(), page["latestRun"]["id"].clone()), (json!(2), json!(0), suite_id.clone()));
    assert_eq!(failing["failing"], json!([]));

    // Production's sign-in still says what the exploration did (stored before the suite had the
    // say); the server sets it right once, when it starts.
    let explored_id = posted["run"]["id"].as_i64().unwrap();
    app.db
        .write(|tx| Ok(tx.execute("UPDATE e2e_test SET last_run_id = ?1, last_status = 'failed' WHERE file = ?2", (explored_id, setup_file))?))
        .unwrap();
    assert_eq!(sign_in(&viewer.get("/projects/WEB").await)["status"], "failed");
    assert_eq!(hub_mod_e2e::ingest::refresh_explored_tests(&app).unwrap(), 1);
    assert_eq!((sign_in(&viewer.get("/projects/WEB").await)["status"].as_str(), sign_in(&viewer.get("/projects/WEB").await)["lastRunId"].clone()), (Some("passed"), suite_id));
    assert_eq!(hub_mod_e2e::ingest::refresh_explored_tests(&app).unwrap(), 0, "nothing is left to set right");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_the_suite_shares_with_an_exploration_keeps_the_issue_it_verifies() {
    let Hub { app, admin, runner, viewer, .. } = hub().await;
    let key = issue(&app, &admin, "WEB", "Office owners sign in");
    let setup_file = "setup/owner.setup.e2e.ts";
    let title = format!("sign in as {key}'s office owner");
    // The suite's sign-in names the issue, so the suite links it.
    let mut suite: Value = serde_json::from_str(&suite_report()).unwrap();
    suite["run"]["results"].as_array_mut().unwrap().insert(
        0,
        json!({ "id": "5e7095e7095e7095e7095e7095e7095f", "kind": "setup", "titlePath": [title], "file": setup_file, "targetId": "web", "status": "passed", "attempts": [] }),
    );
    post_report(&runner, "/projects/WEB/runs", &suite.to_string()).await;
    let linked = || {
        let tests = E2eModule.call_tool(&app, &viewer.user, "get_issue_tests", &json!({ "key": key })).unwrap().unwrap();
        tests["tests"].as_array().unwrap().iter().map(|test| test["file"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(linked(), vec![setup_file]);

    // An exploration started after the same sign-in has no say in what the sign-in verifies.
    let mut explored: Value = serde_json::from_str(&signed_in_report("explore-later", "2026-12-08T10:00:00.000Z", setup_file, Some("setup"), "passed")).unwrap();
    explored["run"]["results"][0]["titlePath"] = json!([title]);
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &explored.to_string()).await;
    assert_eq!((status, posted["run"]["explored"].clone()), (StatusCode::OK, json!(true)), "{posted}");
    assert_eq!(linked(), vec![setup_file], "the exploration kept the link the suite made");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_only_explorations_ran_has_not_ended_in_the_catalog_of_a_branch() {
    let Hub { dev, runner, .. } = hub().await;
    let setup_file = "setup/owner.setup.e2e.ts";
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let (status, _) = post_report(&runner, "/projects/WEB/runs", &signed_in_report("explore-only", "2026-12-08T10:00:00.000Z", setup_file, Some("setup"), "failed")).await;
    assert_eq!(status, StatusCode::OK);

    // The branch lists the sign-in, which no run of the suite has run yet.
    let job = dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": sha })).await["job"]["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("lister", &["run", "list", "suites"])).await["job"]["id"], json!(job));
    runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "step": "listing", "commit": sha })).await;
    let sign_in = json!({ "id": "sign-in", "file": setup_file, "title": "sign in as the office owner", "titlePath": ["sign in as the office owner"], "kind": "setup",
                          "tags": [], "source": { "file": setup_file, "line": 3, "column": 1 }, "sessions": [], "target": "web", "agent": "default", "disposition": "run" });
    assert_eq!(runner.post(&format!("/jobs/{job}/catalog"), json!({ "pairs": [sign_in] })).await["tests"], 1);
    assert_eq!(runner.post(&format!("/jobs/{job}/finish"), json!({})).await["state"], "succeeded");

    let tests = dev.get(&format!("/projects/WEB/catalog?sha={sha}")).await["catalog"]["tests"].clone();
    assert_eq!((tests[0]["file"].as_str(), tests[0]["status"].clone()), (Some(setup_file), Value::Null), "{tests}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_without_a_report_fails_and_says_so() {
    let Hub { dev, runner, .. } = hub().await;
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    runner.post("/jobs/claim", claim("explorer", &["run", "explore"])).await;

    let done = runner.post(&format!("/jobs/{}/finish", job["id"]), json!({})).await;
    assert_eq!(
        (done["state"].as_str(), done["error"].as_str()),
        (Some("failed"), Some("the runner finished without sending the report of the exploration"))
    );
}

// ---------- what an exploration needs ----------

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_needs_an_app_a_goal_and_a_runner_that_explores() {
    let Hub { app, admin, dev, runner, .. } = hub().await;

    // No address of an app: the answer says who sets it, and where.
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": null })).await;
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(message, "This project has no app to explore: a project administrator sets its address in Project settings → Tests (App to explore)");

    // One stored before such addresses were refused: said at once, not after the runner has installed everything.
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": APP_URL })).await;
    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_settings SET app_url = 'http://staging.example.com'", [])?)).unwrap();
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(message.starts_with("A test runner cannot open the address of this project's app"), "{message}");
    admin.put_json("/projects/WEB/settings", json!({ "appUrl": APP_URL })).await;

    // No repository is no reason to refuse: the runner explores in team-hub's own suite (TEAM-24,
    // `own_suite_api.rs`).
    project(&app, &admin, "BARE", false);
    admin.put_json("/projects/BARE/settings", json!({ "appUrl": APP_URL })).await;
    let bare = dev.post("/projects/BARE/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!((bare["state"].as_str(), bare["repo"].as_str()), (Some("queued"), Some("")));
    dev.post(&format!("/jobs/{}/cancel", bare["id"]), json!({})).await;

    // A goal, that e2e cannot take for an option, and not too long.
    for (goal, said) in [(json!(null), "Say what the exploration"), (json!(" \n "), "Say what the exploration"), (json!("--max-steps 100"), "cannot start with -")] {
        let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": goal }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{goal}");
        assert!(message.contains(said), "{goal}: {message}");
    }
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": "x".repeat(2001) }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The goal of an exploration can be at most 2000 characters"));
    // The hint about the file chooser (TEAM-88) is not counted against the goal: one of the whole
    // 2000 characters is taken, and handed whole, without the hint `e2e explore` would refuse it with.
    let longest = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": "x".repeat(2000) })).await;
    assert_eq!(longest["goal"].as_str().map(str::len), Some(2000));
    let handed = runner.post("/jobs/claim", claim("explorer", &["explore"])).await;
    assert_eq!((handed["job"]["id"].clone(), handed["job"]["goal"].as_str().map(str::to_string)), (longest["id"].clone(), Some("x".repeat(2000))));
    dev.post(&format!("/jobs/{}/cancel", longest["id"]), json!({})).await;

    // A retry mode would record nothing in one attempt: it records the attempt.
    let recorded = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "video": "on-first-retry" })).await;
    assert_eq!(recorded["video"], "on");
    dev.post(&format!("/jobs/{}/cancel", recorded["id"]), json!({})).await;

    // Sent to a runner by name, that runner has to explore: this organization's runner of that
    // name, not another organization's that explores.
    let olga = other_organization(&app);
    assert_eq!(olga.post("/jobs/claim", json!({ "runnerId": "robs-laptop", "kinds": ["run", "list", "suites", "explore"] })).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", json!({ "runnerId": "robs-laptop", "kinds": ["run", "list", "suites"] })).await, Value::Null);
    let (status, message) =
        runner.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL, "onRunner": "robs-laptop" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("cannot explore an app"), "{message}");

    assert_eq!(runner.post("/jobs/claim", json!({ "runnerId": "robs-laptop", "kinds": ["run", "list", "suites", "explore"] })).await, Value::Null);
    let pinned = runner.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "onRunner": "robs-laptop" })).await;
    assert_eq!(runner.post("/jobs/claim", claim("another", &["run", "explore"])).await, Value::Null, "offered to no other runner");
    assert_eq!(runner.post("/jobs/claim", json!({ "runnerId": "robs-laptop", "kinds": ["run", "explore"] })).await["job"]["id"], pinned["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_takes_steps_and_a_time_limit_that_only_a_runner_that_passes_them_on_is_handed() {
    let Hub { dev, runner, viewer, .. } = hub().await;

    // What `e2e explore --max-steps` and `--timeout` take (TEAM-133), else 400.
    for (budgets, said) in [
        (json!({ "maxSteps": 0 }), "An exploration takes 1 to 100 steps"),
        (json!({ "maxSteps": 101 }), "An exploration takes 1 to 100 steps"),
        (json!({ "timeoutMs": 179_999 }), "An exploration's time limit is 3 minutes to 2 hours (180000 to 7200000 ms)"),
        (json!({ "timeoutMs": 7_200_001 }), "An exploration's time limit is 3 minutes to 2 hours (180000 to 7200000 ms)"),
    ] {
        let mut body = json!({ "kind": "explore", "goal": GOAL });
        body.as_object_mut().unwrap().extend(budgets.as_object().unwrap().clone());
        let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(body)).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, said), "{budgets}");
    }
    // Not a whole number: refused before that, as a body that does not fit.
    for budgets in [json!({ "maxSteps": 8.5 }), json!({ "timeoutMs": "600000" })] {
        let mut body = json!({ "kind": "explore", "goal": GOAL });
        body.as_object_mut().unwrap().extend(budgets.as_object().unwrap().clone());
        let (status, _) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{budgets}");
    }

    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "maxSteps": 100, "timeoutMs": 7_200_000 })).await;
    assert_eq!((job["maxSteps"].clone(), job["timeoutMs"].clone()), (json!(100), json!(7_200_000)));
    let path = format!("/jobs/{}", job["id"]);
    assert_eq!(viewer.get(&path).await["job"]["maxSteps"], 100);

    // A runner that explores but does not pass them on would explore 8 steps and 10 minutes: it is
    // never handed one.
    assert_eq!(runner.post("/jobs/claim", claim("older", &["run", "list", "suites", "explore", "org-model", "explore-brief"])).await, Value::Null);
    let claimed = runner.post("/jobs/claim", claim("explorer", &["run", "explore", "explore-budgets"])).await;
    assert_eq!(claimed["job"]["id"], job["id"]);
    assert_eq!((claimed["job"]["maxSteps"].clone(), claimed["job"]["timeoutMs"].clone()), (json!(100), json!(7_200_000)));
    dev.post(&format!("{path}/cancel"), json!({})).await;

    // Without them, the job keeps none and goes to the older runner as before.
    let plain = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!((plain["maxSteps"].clone(), plain["timeoutMs"].clone()), (Value::Null, Value::Null));
    assert_eq!(runner.post("/jobs/claim", claim("older", &["run", "explore"])).await["job"]["id"], plain["id"]);
    dev.post(&format!("/jobs/{}/cancel", plain["id"]), json!({})).await;

    // Sent to the older runner by name: refused, with why.
    let (status, message) = runner
        .refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL, "timeoutMs": 900_000, "onRunner": "older" })))
        .await;
    assert_eq!(
        (status, message.as_str()),
        (
            StatusCode::BAD_REQUEST,
            "That runner is from an older desktop app or runner: it cannot set an exploration's steps or time limit. Update it, or leave the job to any runner that fits"
        )
    );
    let pinned = runner.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "timeoutMs": 900_000, "onRunner": "explorer" })).await;
    assert_eq!(pinned["timeoutMs"], 900_000);
    runner.post(&format!("/jobs/{}/cancel", pinned["id"]), json!({})).await;

    // Only an exploration takes them.
    let run = dev.post("/projects/WEB/jobs", json!({ "maxSteps": 20, "timeoutMs": 900_000 })).await;
    assert_eq!((run["kind"].as_str(), run["maxSteps"].clone(), run["timeoutMs"].clone()), (Some("run"), Value::Null, Value::Null));
}

// ---------- the report and the list of explorations (TEAM-28) ----------

/// A report `e2e explore` 0.26.1 could write, valid against its `schema/report-v1.schema.json`:
/// steps of every status, issues and warnings of every severity, and findings whose `artifactId`
/// names a screenshot among the artifacts of the attempt, beside a recording.
const FINDINGS_REPORT: &str = include_str!("fixtures/report-explore-findings.json");

/// `explore_report` as run `id`, started at `started_at`.
fn exploration_at(id: &str, started_at: &str, goal: &str) -> String {
    let mut report: Value = serde_json::from_str(&explore_report(goal)).unwrap();
    let run = report["run"].as_object_mut().unwrap();
    run.insert("id".into(), json!(id));
    run.insert("startedAt".into(), json!(started_at));
    run.remove("finishedAt");

    report.to_string()
}

/// The session's artifact the report names `report_id`, across the attempts.
fn artifact_in<'a>(session: &'a Value, report_id: &str) -> &'a Value {
    session["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|attempt| attempt["artifacts"].as_array().unwrap())
        .find(|artifact| artifact["ref"] == report_id)
        .unwrap_or_else(|| panic!("no artifact {report_id} in {session}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_record_of_an_exploration_comes_back_whole_and_its_findings_name_screenshots_of_its_result() {
    let Hub { runner, viewer, .. } = hub().await;
    let report: Value = serde_json::from_str(FINDINGS_REPORT).unwrap();
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", FINDINGS_REPORT).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let run_id = posted["run"]["id"].clone();
    assert_eq!(posted["run"]["explored"], json!(true));

    // Every step and finding, every field of them, as the report had them.
    let detail = viewer.get(&format!("/runs/{run_id}")).await;
    assert_eq!(detail["explore"], report["run"]["explore"]);
    assert_eq!(detail["explore"].get("trimmed"), None, "nothing was cut");

    // The runner sends the recording and two of the three screenshots.
    let attempt = &report["run"]["results"][0]["attempts"][0];
    let path_of = |n: usize| attempt["artifacts"][n]["path"].as_str().unwrap().to_string();
    let mut sent = Vec::new();

    for n in [0, 1, 2] {
        let (status, uploaded) = runner.send_raw(Method::PUT, &format!("/runs/{run_id}/artifacts?path={}", path_of(n)), Some("application/octet-stream"), b"file".to_vec()).await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        sent.push(uploaded["id"].clone());
    }

    // A finding's `artifactId` is the report's id of an artifact of the exploration's result (what
    // `e2e explore` registers its evidence as, and its own reports look it up by): the session of
    // that result names it as `ref`, with the file that was uploaded for it, or none yet.
    let result = detail["results"].as_array().unwrap().iter().find(|result| result["exploration"] == json!(true)).expect("the exploration's result");
    let session = viewer.get(&format!("/results/{}", result["id"])).await;
    let findings = report["run"]["explore"]["findings"].as_array().unwrap();
    let evidence: Vec<(String, Value, Value)> = findings
        .iter()
        .filter_map(|finding| finding["artifactId"].as_str())
        .map(|report_id| {
            let artifact = artifact_in(&session, report_id);
            (artifact["kind"].as_str().unwrap().to_string(), artifact["artifactId"].clone(), artifact["removed"].clone())
        })
        .collect();
    assert_eq!(
        evidence,
        vec![
            ("screenshot".to_string(), sent[1].clone(), json!(false)),
            ("screenshot".to_string(), sent[2].clone(), json!(false)),
            ("screenshot".to_string(), Value::Null, json!(false)),
        ]
    );
    // The recording the steps are found in, by when it began.
    let video = artifact_in(&session, attempt["artifacts"][0]["id"].as_str().unwrap());
    assert_eq!((video["kind"].as_str(), video["artifactId"].clone(), video["startedAt"].as_str()), (Some("video"), sent[0].clone(), Some("2026-12-08T10:00:00.000Z")));
}

#[tokio::test(flavor = "multi_thread")]
async fn past_explorations_are_listed_newest_first_a_page_at_a_time_without_the_runs_of_the_suite() {
    let Hub { runner, viewer, .. } = hub().await;
    // Posted out of order: the newest first, then the oldest, then the one between; a run of the
    // suite among them is no exploration.
    for report in [exploration_at("explore-noon", "2026-12-08T12:00:00.000Z", "Explore the account page"), FINDINGS_REPORT.to_string(), suite_report(), exploration_at("explore-eleven", "2026-12-08T11:00:00.000Z", GOAL)] {
        let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report).await;
        assert_eq!(status, StatusCode::OK, "{posted}");
    }

    let goals = |page: &Value| page["explorations"].as_array().unwrap().iter().map(|item| item["goal"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let whole = viewer.get("/projects/WEB/explorations").await;
    let fixture_goal = serde_json::from_str::<Value>(FINDINGS_REPORT).unwrap()["run"]["explore"]["goal"].as_str().unwrap().to_string();
    assert_eq!(goals(&whole), vec!["Explore the account page".to_string(), GOAL.to_string(), fixture_goal.clone()]);
    assert_eq!(whole["more"], json!(false));

    // What a row of the list says of the exploration, read from its record.
    let oldest = &whole["explorations"][2];
    assert_eq!(
        (oldest["ended"].as_str(), oldest["issues"].clone(), oldest["warnings"].clone(), oldest["steps"].clone(), oldest["findingsNotKept"].clone()),
        (Some("step-limit"), json!(4), json!(2), json!(5), json!(0))
    );
    assert_eq!((oldest["status"].as_str(), oldest["startedAt"].as_str(), oldest["costUsd"].clone()), (Some("failed"), Some("2026-12-08T10:00:00.000Z"), Value::Null));
    let noon = &whole["explorations"][0];
    assert_eq!((noon["ended"].as_str(), noon["issues"].clone(), noon["warnings"].clone(), noon["steps"].clone()), (Some("finished"), json!(1), json!(0), json!(1)));

    // Pages follow the same order: the next starts after the last one shown.
    let first = viewer.get("/projects/WEB/explorations?limit=2").await;
    assert_eq!((goals(&first), first["more"].clone()), (vec!["Explore the account page".to_string(), GOAL.to_string()], json!(true)));
    let second = viewer.get(&format!("/projects/WEB/explorations?limit=2&before={}", first["explorations"][1]["id"])).await;
    assert_eq!((goals(&second), second["more"].clone()), (vec![fixture_goal], json!(false)));
    // A page holds at least one.
    assert_eq!(viewer.get("/projects/WEB/explorations?limit=0").await["explorations"].as_array().map(Vec::len), Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_explorations_holds_forty_unless_more_are_asked_for() {
    let Hub { app, runner, viewer, .. } = hub().await;

    for n in 0..41 {
        let report = exploration_at(&format!("explore-{n}"), &format!("2026-12-08T10:{n:02}:00.000Z"), &format!("Exploration {n}"));
        let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report).await;
        assert_eq!(status, StatusCode::OK, "{posted}");
    }

    let page = viewer.get("/projects/WEB/explorations").await;
    assert_eq!((page["explorations"].as_array().map(Vec::len), page["more"].clone()), (Some(40), json!(true)));
    assert_eq!(page["explorations"][0]["goal"], "Exploration 40");
    let asked = viewer.get("/projects/WEB/explorations?limit=500").await;
    assert_eq!((asked["explorations"].as_array().map(Vec::len), asked["more"].clone()), (Some(41), json!(false)));

    // Never more than 100 at a time: 60 more explorations (a record and no result of the suite),
    // copied in the database rather than posted.
    app.db
        .write(|tx| {
            Ok(tx.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 60)
                 INSERT INTO e2e_run (project_id, format, status, started_at, created_at, explore)
                 SELECT r.project_id, r.format, r.status, r.started_at, r.created_at, r.explore
                 FROM n, (SELECT * FROM e2e_run WHERE explore IS NOT NULL ORDER BY id LIMIT 1) r",
                [],
            )?)
        })
        .unwrap();
    let capped = viewer.get("/projects/WEB/explorations?limit=500").await;
    assert_eq!((capped["explorations"].as_array().map(Vec::len), capped["more"].clone()), (Some(100), json!(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_whose_record_has_another_shape_is_still_listed() {
    let Hub { runner, viewer, .. } = hub().await;
    let mut report: Value = serde_json::from_str(&explore_report(GOAL)).unwrap();
    report["run"]["explore"] = json!({
        "goal": 7,
        "ended": ["finished"],
        "steps": "many",
        "findings": ["not a finding", 3, null, { "kind": "issue" }, { "kind": "warning", "severity": "high" }, { "title": "no kind" }],
        "trimmed": { "steps": 12, "findings": "some" }
    });
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    let item = viewer.get("/projects/WEB/explorations").await["explorations"][0].clone();
    assert_eq!(
        (item["goal"].as_str(), item["ended"].clone(), item["issues"].clone(), item["warnings"].clone(), item["steps"].clone(), item["findingsNotKept"].clone()),
        (Some(""), Value::Null, json!(1), json!(1), json!(12), json!(0))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_cut_to_2_mb_is_listed_with_the_steps_and_findings_it_did_not_keep() {
    let Hub { runner, viewer, .. } = hub().await;
    let finding = |index: usize, kind: &str, severity: i64| json!({ "index": index, "kind": kind, "severity": severity, "expected": "e", "actual": "y".repeat(600_000), "reproduction": [] });
    let mut report: Value = serde_json::from_str(&explore_report(GOAL)).unwrap();
    // Over 2 MB: its two steps go, then the warning (the critical issue reported last stays).
    report["run"]["explore"]["steps"] = json!([{ "index": 1, "title": "a" }, { "index": 2, "title": "b" }]);
    report["run"]["explore"]["findings"] = json!([finding(0, "warning", 1), finding(1, "issue", 3), finding(2, "issue", 4), finding(3, "issue", 5)]);
    let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    let item = viewer.get("/projects/WEB/explorations").await["explorations"][0].clone();
    assert_eq!((item["issues"].clone(), item["warnings"].clone(), item["steps"].clone(), item["findingsNotKept"].clone()), (json!(3), json!(0), json!(2), json!(1)));
    let detail = viewer.get(&format!("/runs/{}", item["id"])).await;
    assert_eq!(detail["explore"]["trimmed"], json!({ "steps": 2, "findings": 1 }));

    // A count the record holds as it came, and one below zero, which counts as none.
    for (lost, listed) in [(json!(2), json!(2)), (json!(-4), json!(0))] {
        let mut report: Value = serde_json::from_str(&exploration_at(&format!("explore-lost-{lost}"), "2026-12-09T10:00:00.000Z", GOAL)).unwrap();
        report["run"]["explore"]["trimmed"] = json!({ "steps": 3, "findings": lost });
        let (status, posted) = post_report(&runner, "/projects/WEB/runs", &report.to_string()).await;
        assert_eq!(status, StatusCode::OK, "{posted}");

        let item = viewer.get("/projects/WEB/explorations").await["explorations"][0].clone();
        assert_eq!((item["steps"].clone(), item["findingsNotKept"].clone()), (json!(4), listed), "trimmed findings {lost}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organization_sees_neither_the_explorations_of_a_project_nor_its_project_of_the_same_key_mixed_in() {
    let Hub { app, runner, viewer, .. } = hub().await;
    let (status, _) = post_report(&runner, "/projects/WEB/runs", FINDINGS_REPORT).await;
    assert_eq!(status, StatusCode::OK);
    let olga = other_organization(&app);

    assert_eq!(olga.refused(Method::GET, "/projects/WEB/explorations", None).await.0, StatusCode::NOT_FOUND);

    // Her own project WEB: its explorations are hers, and the first organization's stay apart.
    project(&app, &olga, "WEB", false);
    let (status, posted) = post_report(&olga, "/projects/WEB/runs", &exploration_at("olgas-exploration", "2026-12-09T08:00:00.000Z", "Explore Olga's shop")).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let hers = olga.get("/projects/WEB/explorations").await;
    assert_eq!(hers["explorations"].as_array().unwrap().iter().map(|item| item["goal"].clone()).collect::<Vec<_>>(), vec![json!("Explore Olga's shop")]);
    let ours = viewer.get("/projects/WEB/explorations").await;
    assert_eq!(ours["explorations"].as_array().map(Vec::len), Some(1));
    assert_ne!(ours["explorations"][0]["goal"], json!("Explore Olga's shop"));

    // Nor does a run of hers serve as the place a page of ours starts from.
    let olgas_run = hers["explorations"][0]["id"].clone();
    assert_eq!(viewer.get(&format!("/projects/WEB/explorations?before={olgas_run}")).await["explorations"], json!([]));
}

// ---------- organizations ----------

/// Organization 2 with its owner Olga.
fn other_organization(app: &App) -> Client {
    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();

    person_in(app, 2, "Olga Other", Role::Admin)
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organization_neither_sees_starts_nor_claims_an_exploration() {
    let Hub { app, dev, runner, viewer, .. } = hub().await;
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    let path = format!("/jobs/{}", job["id"]);
    let olga = other_organization(&app);

    assert_eq!(olga.refused(Method::GET, &path, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::GET, "/projects/WEB/settings", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL }))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.post("/jobs/claim", claim("explorer", &["run", "explore"])).await, Value::Null);
    assert_eq!(viewer.get(&path).await["job"]["state"], "queued");

    // Her runner of the same name is another runner; this organization's takes the job.
    let claimed = runner.post("/jobs/claim", claim("explorer", &["run", "explore"])).await;
    assert_eq!(claimed["job"]["id"], job["id"]);
    assert_eq!(olga.refused(Method::POST, &format!("{path}/finish"), Some(json!({}))).await.0, StatusCode::NOT_FOUND);
    let (status, _) = post_report(&olga, &format!("/projects/WEB/runs?job={}", job["id"]), &explore_report(GOAL)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_can_only_be_read_starts_no_exploration_and_its_runners_take_none() {
    for column in ["delete_after", "suspended_at"] {
        let Hub { app, admin, dev, runner, viewer } = hub().await;
        let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
        freeze(&app, column, true);

        assert_frozen(dev.send(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL }))).await, "starting one");
        assert_frozen(runner.send(Method::POST, "/jobs/claim", Some(claim("explorer", &["run", "explore"]))).await, "claiming one");
        assert_frozen(admin.send(Method::PUT, "/projects/WEB/settings", Some(json!({ "appUrl": "https://other.example.com" }))).await, "changing the app");
        assert_frozen(post_report(&runner, "/projects/WEB/runs", &explore_report(GOAL)).await, "posting a report");

        // Its people still read it, and nothing changed.
        assert_eq!(viewer.get(&format!("/jobs/{}", job["id"])).await["job"]["state"], "queued");
        assert_eq!(viewer.get("/projects/WEB/settings").await["appUrl"], APP_URL);

        // Taken back, or restored, its runners take what waited.
        freeze(&app, column, false);
        assert_eq!(runner.post("/jobs/claim", claim("explorer", &["run", "explore"])).await["job"]["id"], job["id"], "{column}");
    }
}
