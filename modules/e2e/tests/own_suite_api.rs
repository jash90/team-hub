//! Explorations and scenarios for any repository, and for a project with only an app (TEAM-24,
//! `docs/e2e-jobs.md` → "Without a suite in the repository"): the project names its test accounts,
//! a runner that makes a suite of its own is handed team-hub's scaffold with an exploration or a
//! `scenarios` job, and only such a runner gets a job that may need it. The "runner" is this test
//! posting what it would; the code host is the stand-in of `common::CodeHost`.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{person, project, test_app_with, Client, CodeHost};
use hub_app::App;
use hub_core::Role;
use serde_json::{json, Value};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const GOAL: &str = "Explore the cart like a first-time buyer and stop before paying";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const PASSWORD: &str = "correct horse battery";
/// What a runner of today says it does.
const TODAY: [&str; 7] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite"];
/// A runner from before TEAM-24: it explores and verifies, but only in the repository's own suite.
const BEFORE: [&str; 6] = ["run", "list", "suites", "explore", "org-model", "scenarios"];

struct Hub {
    app: App,
    host: Arc<CodeHost>,
    admin: Client,
    dev: Client,
    runner: Client,
}

/// Project WEB with an app to explore and a test account, `admin`, whose user name and password are
/// two of its secrets; no repository unless `repo`.
async fn hub(repo: Option<&str>) -> Hub {
    let host = Arc::new(CodeHost::default());
    let app = test_app_with(host.clone());
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    project(&app, &admin, "WEB", false);
    admin
        .put_json(
            "/projects/WEB/settings",
            json!({
                "repo": repo, "appUrl": APP_URL,
                "secrets": { "ADMIN_USER": "ada@example.test", "ADMIN_PASSWORD": PASSWORD },
                "accounts": [{ "name": "admin", "usernameSecret": "ADMIN_USER", "passwordSecret": "ADMIN_PASSWORD" }],
            }),
        )
        .await;

    Hub { app, host, admin, dev, runner }
}

fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": kinds })
}

/// A service runner connecting, so that a job can be sent to it by name.
async fn connect(runner: &Client, runner_id: &str, kinds: &[&str]) {
    assert_eq!(runner.post("/jobs/claim", json!({ "runnerId": runner_id, "kinds": kinds, "pinnedOnly": true, "interactive": false })).await, Value::Null);
}

fn explore_report() -> Vec<u8> {
    json!({ "schemaVersion": "report-1", "run": {
        "id": "explore-run-1", "status": "failed", "startedAt": "2026-12-09T10:00:00.000Z", "finishedAt": "2026-12-09T10:04:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [
            { "id": "a0000000000000000000000000000000", "kind": "setup", "titlePath": ["sign in as admin"], "file": "tests/setup/admin.setup.e2e.ts", "targetId": "chromium", "status": "passed", "attempts": [] },
            { "id": "0123456789abcdef0123456789abcdef", "titlePath": [GOAL], "file": "explore", "targetId": "chromium", "status": "failed", "attempts": [] }
        ],
        "explore": {
            "goal": GOAL, "budgets": { "maxSteps": 8, "timeoutMs": 600000 }, "ended": "finished", "summary": "The cart total lags.",
            "steps": [{ "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                        "summary": "The quantities change.", "startedAt": "2026-12-09T10:00:10.000Z", "durationMs": 19470 }],
            "findings": [{ "id": "finding-1", "index": 0, "step": 1, "kind": "issue", "severity": 4, "title": "Cart total does not update",
                           "expected": "The total follows the quantity", "actual": "The total stays", "reproduction": ["Open /cart"],
                           "path": "/cart", "reportedAt": "2026-12-09T10:00:20.000Z" }]
        }
    } })
    .to_string()
    .into_bytes()
}

/// A run of a suite of the repository's own, posted by CI: what shows that the repository has one.
fn suite_report() -> Vec<u8> {
    json!({ "schemaVersion": "report-1", "run": {
        "id": "ci-run-1", "status": "passed", "startedAt": "2026-12-09T09:00:00.000Z", "finishedAt": "2026-12-09T09:01:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [{ "id": "b0000000000000000000000000000000", "titlePath": ["Cart", "adds an item"], "file": "tests/cart.e2e.ts", "targetId": "chromium",
                      "status": "passed", "attempts": [{ "index": 0, "status": "passed", "durationMs": 900, "steps": [] }] }]
    } })
    .to_string()
    .into_bytes()
}

/// An exploration of WEB claimed by a runner of today and reported: the job's id and its run's.
async fn explored(dev: &Client, runner: &Client, commit: Option<&str>) -> (i64, i64) {
    let id = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "session": "admin" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], json!(id));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring", "commit": commit })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    (id, posted["run"]["id"].as_i64().unwrap())
}

fn audit_details(app: &App) -> String {
    app.read(|connection| hub_app::db::query_all(connection, "SELECT detail FROM org_audit ORDER BY id", [], |row| row.get::<_, String>(0)))
        .expect("the audit log")
        .join("\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn test_accounts_name_two_of_the_projects_secrets_each_and_a_secret_an_account_uses_stays() {
    let Hub { app, admin, dev, .. } = hub(None).await;

    let settings = dev.get("/projects/WEB/settings").await;
    assert_eq!(settings["accounts"], json!([{ "name": "admin", "usernameSecret": "ADMIN_USER", "passwordSecret": "ADMIN_PASSWORD" }]));
    assert_eq!(settings["secretNames"], json!(["ADMIN_PASSWORD", "ADMIN_USER"]));
    // The audit log names the accounts and secrets, never a value.
    let audited = audit_details(&app);
    assert!(audited.contains("ADMIN_PASSWORD") && !audited.contains(PASSWORD), "{audited}");

    // Only an administrator changes them.
    let none = json!({ "accounts": [] });
    assert_eq!(dev.refused(Method::PUT, "/projects/WEB/settings", Some(none)).await.0, StatusCode::FORBIDDEN);

    // An account names secrets the project has.
    let missing = json!({ "accounts": [{ "name": "lead", "usernameSecret": "LEAD_USER", "passwordSecret": "ADMIN_PASSWORD" }] });
    let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(missing)).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The test account lead uses the secret LEAD_USER, which this project does not have: add it under Secrets, or pick another"));

    // ...and the save that adds them with it takes both.
    let together = json!({
        "secrets": { "LEAD_USER": "lea@example.test", "LEAD_PASSWORD": "another long one" },
        "accounts": [
            { "name": "admin", "usernameSecret": "ADMIN_USER", "passwordSecret": "ADMIN_PASSWORD" },
            { "name": "team.lead", "usernameSecret": "LEAD_USER", "passwordSecret": "LEAD_PASSWORD" }
        ],
    });
    assert_eq!(admin.put_json("/projects/WEB/settings", together).await["accounts"].as_array().map(Vec::len), Some(2));

    // e2e refuses a password shorter than 6 characters (every command of the suite would fail on its
    // config), so an account is refused with one: a secret replaced by a short value, or an account
    // pointed at one. Nothing of that save is kept.
    for change in [
        json!({ "secrets": { "LEAD_PASSWORD": "12345" } }),
        json!({ "secrets": { "PIN": "12345" }, "accounts": [{ "name": "admin", "usernameSecret": "ADMIN_USER", "passwordSecret": "PIN" }] }),
    ] {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(change)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
        assert!(message.contains("needs a password of at least 6 characters in the secret") && !message.contains("12345"), "{message}");
    }
    let kept = dev.get("/projects/WEB/settings").await;
    assert!(!kept["secretNames"].as_array().unwrap().contains(&json!("PIN")), "{kept}");

    // A secret an account uses cannot be removed: nothing of that save is kept.
    let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "ref": "develop", "secrets": { "LEAD_USER": null } }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("uses the secret LEAD_USER"), "{message}");
    let kept = dev.get("/projects/WEB/settings").await;
    assert!(kept["secretNames"].as_array().unwrap().contains(&json!("LEAD_USER")));
    assert_ne!(kept["ref"], "develop");

    // Names are sessions' names, and never two that e2e takes for one account.
    for (accounts, why) in [
        (json!([{ "name": "-admin", "usernameSecret": "ADMIN_USER", "passwordSecret": "ADMIN_PASSWORD" }]), "cannot name a test account"),
        (
            json!([
                { "name": "svc-a", "usernameSecret": "ADMIN_USER", "passwordSecret": "ADMIN_PASSWORD" },
                { "name": "svc_a", "usernameSecret": "LEAD_USER", "passwordSecret": "LEAD_PASSWORD" }
            ]),
            "are one account to e2e",
        ),
    ] {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "accounts": accounts }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
        assert!(message.contains(why), "{message}");
    }

    // Dropping an account frees its secrets.
    let only_admin = json!({ "accounts": [{ "name": "admin", "usernameSecret": "ADMIN_USER", "passwordSecret": "ADMIN_PASSWORD" }], "secrets": { "LEAD_USER": null, "LEAD_PASSWORD": null } });
    assert_eq!(admin.put_json("/projects/WEB/settings", only_admin).await["secretNames"], json!(["ADMIN_PASSWORD", "ADMIN_USER"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_with_only_an_app_explores_on_a_runner_that_makes_its_own_suite_and_nothing_else_runs() {
    let Hub { dev, runner, .. } = hub(None).await;

    // Without a repository there is nothing to run or list.
    for kind in ["run", "list"] {
        let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": kind }))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{kind}");
        assert!(message.starts_with("This project has no repository to test"), "{message}");
    }

    // An exploration has no repository, ref or commit; a ref asked for is no ref.
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "ref": "main" })).await;
    let id = job["id"].as_i64().unwrap();
    assert_eq!((job["repo"].as_str(), job["ref"].as_str(), job["branch"].clone(), job["appUrl"].as_str()), (Some(""), Some(""), Value::Null, Some(APP_URL)));

    // A runner from before is never handed it, nor can it be sent to one by name.
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    connect(&runner, "older-service", &BEFORE).await;
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL, "onRunner": "older-service" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("it cannot test this project without an e2e suite in its repository"), "{message}");

    // A runner of today gets it with team-hub's suite and nothing to clone with, though nobody sits at it.
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    assert!(claimed.get("credentials").is_none(), "{claimed:#}");
    assert_eq!(claimed["scaffold"]["folder"], "e2e");
    let paths: Vec<&str> = claimed["scaffold"]["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["package.json", "e2e.config.ts", "tests/setup/admin.setup.e2e.ts", "README.md", ".gitignore"]);
    let config = claimed["scaffold"]["files"][1]["content"].as_str().unwrap();
    assert!(config.contains("\"admin\": [process.env.ADMIN_USER, process.env.ADMIN_PASSWORD]"), "{config}");
    // The secrets go to the runner as the job's environment, as for any job; never into the suite's files.
    assert_eq!(claimed["settings"]["secrets"]["ADMIN_PASSWORD"], PASSWORD);
    assert!(!claimed["scaffold"].to_string().contains(PASSWORD));

    // Its report becomes a run with no branch or commit.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");
    let run = runner.get(&format!("/runs/{}", posted["run"]["id"])).await;
    assert_eq!((run["run"]["branch"].clone(), run["run"]["commit"].clone()), (Value::Null, Value::Null), "{run:#}");

    // Tests made from it would go to a repository as a pull request: there is none.
    let run_id = posted["run"]["id"].as_i64().unwrap();
    assert_eq!(dev.get(&format!("/runs/{run_id}/scenarios")).await["hasRepository"], false);
    let (status, message) = dev.refused(Method::POST, &format!("/runs/{run_id}/scenarios"), Some(json!({ "steps": [1], "findings": [] }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(message.starts_with("Tests made from an exploration go to the project's repository as a pull request, and this project has none"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_of_a_repository_not_known_to_have_a_suite_waits_for_a_runner_that_makes_one() {
    let Hub { app, dev, runner, .. } = hub(Some("acme/shop")).await;

    let first = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!((first["repo"].as_str(), first["ref"].as_str()), (Some("acme/shop"), Some("main")));
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], first["id"]);
    // It clones the repository as any job does, and has the scaffold for when there is no suite there.
    assert_eq!(claimed["credentials"]["githubToken"], "ghs_acme/shop");
    assert_eq!(claimed["scaffold"]["folder"], "e2e");

    // Nor does an exploration that succeeded in team-hub's own suite.
    let explored = app_job(&app, "succeeded", 1);
    let next = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null, "after job {explored}");
    dev.post(&format!("/jobs/{}/cancel", next["id"]), json!({})).await;

    // Nor does a report posted by CI: it names no repository.
    let (status, posted) = dev.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), suite_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let next = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    dev.post(&format!("/jobs/{}/cancel", next["id"]), json!({})).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], true);

    // A run job of the repository that reported its suite's tests shows it has one, even one that
    // failed afterwards: a runner from before takes the next exploration.
    let run = dev.post("/projects/WEB/jobs", json!({ "kind": "run" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], json!(run));
    runner.patch(&format!("/jobs/{run}"), json!({ "state": "running", "step": "running", "commit": COMMIT })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={run}"), Some("application/json"), suite_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{run}/finish"), json!({ "error": "uploading the videos failed: 507" })).await["state"], "failed");
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
    let second = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], second["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suite_known_in_one_repository_says_nothing_of_another_the_project_is_pointed_at() {
    let Hub { app, admin, dev, runner, .. } = hub(Some("acme/shop")).await;

    // acme/shop has a suite: a runner from before takes its exploration.
    app_job(&app, "succeeded", 0);
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
    let first = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], first["id"]);

    // The project now tests another repository, with no suite anyone has seen: only a runner that
    // makes a suite of its own takes its exploration, and a runner from before cannot be named for it.
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/laravel-shop" })).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], true);
    let second = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(second["repo"], "acme/laravel-shop");
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], second["id"]);
    connect(&runner, "older-service", &BEFORE).await;
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL, "onRunner": "older-service" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
    assert!(message.contains("cannot test this project without an e2e suite in its repository"), "{message}");

    // Back on acme/shop (as GitHub writes it, in any case), its suite is known again.
    admin.put_json("/projects/WEB/settings", json!({ "repo": "Acme/Shop" })).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_that_succeeded_in_the_repositorys_own_suite_shows_it_has_one() {
    let Hub { app, dev, runner, .. } = hub(Some("acme/shop")).await;

    // As every job that succeeded before TEAM-24 did.
    app_job(&app, "succeeded", 0);
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], job["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_whose_runner_found_the_repositorys_suite_after_all_shows_it_has_one() {
    let Hub { dev, runner, .. } = hub(Some("acme/shop")).await;

    // Nothing shows acme/shop has a suite: only a runner that makes one of its own explores it.
    let id = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], json!(id));

    // It found the repository's suite and explores in it (TEAM-63), as it says with each step.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "installing", "commit": COMMIT, "repoSuite": true })).await;
    runner.patch(&format!("/jobs/{id}"), json!({ "step": "exploring", "repoSuite": true })).await;
    // Not yet a sign: the job has not succeeded.
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], true);
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    // Now it is: a runner from before takes the next exploration.
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
    let next = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], next["id"]);
}

/// An exploration of WEB's repository in the database, in `state`, done in the runner's own suite
/// (`own_suite` 1) or the repository's (0): its id.
fn app_job(app: &App, state: &str, own_suite: i64) -> i64 {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind, goal, own_suite)
                 SELECT id, ?1, 'acme/shop', 'main', 'on', 'on', 1, '2026-12-01T00:00:00.000Z', 'explore', 'Explore', ?2 FROM project WHERE key = 'WEB'",
                rusqlite::params![state, own_suite],
            )?;

            Ok(tx.last_insert_rowid())
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_verified_in_team_hubs_suite_bring_it_into_the_repository_with_them() {
    let Hub { host, admin, dev, runner, .. } = hub(Some("acme/shop")).await;
    let (_, run) = explored(&dev, &runner, Some(COMMIT)).await;
    assert_eq!(dev.get(&format!("/runs/{run}/scenarios")).await["hasRepository"], true);

    let started = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1], "findings": ["finding-1"] })).await;
    let id = started["job"]["id"].as_i64().unwrap();
    // The verification opens the app the exploration explored.
    assert_eq!(started["job"]["appUrl"], APP_URL);

    // Nothing shows the repository has a suite: a runner from before does not get it.
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    assert_eq!(claimed["scaffold"]["folder"], "e2e");
    let config = claimed["scaffold"]["files"][1]["content"].as_str().unwrap();
    assert!(config.contains("tests: [\"tests/**/*.e2e.ts\"],"), "the tests' folder is one the config finds: {config}");

    // The project's settings change while the job runs: it keeps the suite its runner was handed,
    // in its folder and with its accounts, and its pull request adds that one (TEAM-63).
    admin.put_json("/projects/WEB/settings", json!({ "directory": "qa", "accounts": [] })).await;

    // The runner found no suite and verified the tests in team-hub's, in e2e/.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
    let report = json!({ "schemaVersion": "report-1", "run": {
        "id": "verify-1", "status": "failed", "startedAt": "2026-12-09T11:00:00.000Z", "finishedAt": "2026-12-09T11:02:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [
            { "id": "c0000000000000000000000000000000", "titlePath": ["Cart quantities"], "file": format!("tests/exploration-{run}.e2e.ts"), "targetId": "chromium", "status": "passed",
              "attempts": [{ "index": 0, "status": "passed", "durationMs": 900, "steps": [] }] },
            { "id": "d0000000000000000000000000000000", "titlePath": ["Cart total does not update"], "file": format!("tests/exploration-{run}.bugbash.e2e.ts"), "targetId": "chromium",
              "status": "failed", "attempts": [{ "index": 0, "status": "failed", "durationMs": 900, "steps": [], "error": { "code": "ASSERTION_FAILED", "message": "the total stays" } }] }
        ]
    } });
    // Only into the folder the claim handed: the suite's files replace nothing of the repository's elsewhere.
    for elsewhere in ["", "apps/web", "qa"] {
        let path = format!("/jobs/{id}/scenarios-report?suite={elsewhere}&scaffold=1");
        let (status, refused) = runner.send_raw(Method::POST, &path, Some("application/json"), report.to_string().into_bytes()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{elsewhere}: {refused}");
        assert_eq!(refused["error"]["message"], "team-hub's own suite goes into the folder its job was handed, and the runner named another");
    }
    let (status, verified) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=e2e&scaffold=1"), Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{verified}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    // The pull request adds the suite first, then the tests in it. It is opened in the background
    // of the request that ended the job (TEAM-63).
    let mut opened = Vec::new();
    for _ in 0..200 {
        opened = host.opened.lock().unwrap().clone();
        if !opened.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(opened.len(), 1);
    let request = &opened[0].1;
    let paths: Vec<&str> = request.files.iter().map(|(path, _)| path.as_str()).collect();
    let (regression, repro) = (format!("e2e/tests/exploration-{run}.e2e.ts"), format!("e2e/tests/exploration-{run}.bugbash.e2e.ts"));
    assert_eq!(
        paths,
        ["e2e/package.json", "e2e/e2e.config.ts", "e2e/tests/setup/admin.setup.e2e.ts", "e2e/README.md", "e2e/.gitignore", regression.as_str(), repro.as_str()]
    );
    assert!(request.files.iter().all(|(_, content)| !content.contains(PASSWORD)));
    assert!(request.body.contains("### A new e2e suite (`e2e`)"), "{}", request.body);
    assert!(request.body.contains("npm install\nnpx e2e-web install chromium\nnpx e2e run"), "{}", request.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_from_before_the_project_had_a_repository_makes_tests_for_the_settings_branch() {
    let Hub { admin, dev, runner, .. } = hub(None).await;
    let (_, run) = explored(&dev, &runner, None).await;

    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/shop", "ref": "develop" })).await;

    let started = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1], "findings": [] })).await;
    assert_eq!((started["job"]["repo"].as_str(), started["job"]["ref"].as_str(), started["job"]["branch"].as_str()), (Some("acme/shop"), Some("develop"), Some("develop")));
}
