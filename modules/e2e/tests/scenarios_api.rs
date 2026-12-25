//! Scenarios from an exploration (TEAM-30, `docs/e2e-jobs.md` → "Scenarios from an exploration"):
//! a member picks steps and findings of an exploration, team-hub writes them as e2e tests, a runner
//! that verifies scenarios runs them once and sends the report, and the verified tests go to the
//! repository as a pull request in the requester's name. The "runner" is this test posting what
//! `e2e run` would write; the code host is the stand-in of `common::CodeHost`.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{connect_repo, member, person, person_in, project, test_app_with, with_suite, Client, CodeHost};
use hub_app::services::users::create_token_let_in;
use hub_app::{App, Module};
use hub_core::{ProjectRole, Role};
use hub_mod_e2e::file_chooser::FILE_CHOOSER_HINT;
use hub_mod_e2e::E2eModule;
use serde_json::{json, Value};

const GOAL: &str = "Explore the cart like a first-time buyer and stop before paying";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

struct Hub {
    app: App,
    host: Arc<CodeHost>,
    admin: Client,
    dev: Client,
    runner: Client,
    viewer: Client,
}

async fn hub() -> Hub {
    let host = Arc::new(CodeHost::default());
    let app = test_app_with(host.clone());
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    project(&app, &admin, "WEB", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);
    connect_repo(&app, "WEB", "acme/shop");
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/shop", "ref": "main", "appUrl": "http://127.0.0.1:4173/shop" })).await;
    with_suite(&app, "WEB");

    Hub { app, host, admin, dev, runner, viewer }
}

/// A runner of today: it explores with the organization's model and verifies scenarios.
fn claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Cloud runner", "kinds": ["run", "list", "suites", "explore", "org-model", "scenarios"] })
}

/// What `e2e explore` writes: a step that worked, one that did not, an issue and a warning. Its goal,
/// and the title of its result, are the goal the runner was handed: `GOAL` with the hint about the
/// file chooser after it (TEAM-88), which no test, file or pull request made from it carries.
fn explore_report() -> String {
    let handed = format!("{GOAL}\n\n{FILE_CHOOSER_HINT}");

    json!({ "schemaVersion": "report-1", "run": {
        "id": "explore-run-1", "status": "failed", "startedAt": "2026-12-08T10:00:00.000Z", "finishedAt": "2026-12-08T10:04:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [
            { "id": "a0000000000000000000000000000000", "kind": "setup", "titlePath": ["sign in as the owner"], "file": "setup/owner.setup.e2e.ts", "targetId": "web", "status": "passed", "attempts": [] },
            { "id": "0123456789abcdef0123456789abcdef", "titlePath": [handed], "file": "explore", "targetId": "web", "status": "failed", "attempts": [] }
        ],
        "explore": {
            "goal": handed, "budgets": { "maxSteps": 8, "timeoutMs": 600000 }, "ended": "finished", "summary": "The cart total lags.",
            "steps": [
                { "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                  "summary": "The quantities change.", "startedAt": "2026-12-08T10:00:10.000Z", "durationMs": 19470 },
                { "index": 2, "title": "Discount code", "instruction": "Apply WELCOME10", "status": "failed", "summary": "Refused.",
                  "errorCode": "ASSERTION_FAILED", "startedAt": "2026-12-08T10:00:30.000Z", "durationMs": 25000 }
            ],
            "findings": [
                { "id": "finding-1", "index": 0, "step": 1, "kind": "issue", "severity": 4, "title": "Cart total does not update",
                  "expected": "The total follows the quantity", "actual": "The total stays", "reproduction": ["Open /cart", "Raise the quantity to 3"],
                  "path": "/cart", "reportedAt": "2026-12-08T10:00:20.000Z" },
                { "id": "finding-2", "index": 1, "step": 1, "kind": "warning", "severity": 2, "title": "Cart badge overlaps the logo @everyone",
                  "expected": "The badge sits beside the logo", "actual": "It covers the logo", "reproduction": ["Open /cart"],
                  "reportedAt": "2026-12-08T10:00:25.000Z" }
            ]
        }
    } })
    .to_string()
}

/// An exploration of WEB that started signed in as `owner` on `main`, explored on `COMMIT` and
/// delivered its report: its run's id.
async fn explored(dev: &Client, runner: &Client) -> i64 {
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "session": "owner" })).await;
    let id = job["id"].as_i64().unwrap();
    let claimed = runner.post("/jobs/claim", claim("cloud")).await;
    assert_eq!((claimed["job"]["id"].clone(), claimed["job"]["goal"].as_str()), (json!(id), Some(format!("{GOAL}\n\n{FILE_CHOOSER_HINT}").as_str())));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring", "commit": COMMIT })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    posted["run"]["id"].as_i64().unwrap()
}

/// One result of the report of `e2e run --reporter json`: its file, title, status and the code it
/// failed with.
fn result(file: &str, title: &str, status: &str, code: Option<&str>) -> Value {
    let error = code.map(|code| json!({ "code": code, "message": format!("{code} in the test") }));

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(file, title), &mut hasher);
    let id = format!("{:016x}{:016x}", std::hash::Hasher::finish(&hasher), file.len());

    json!({ "id": id, "titlePath": [title], "file": file, "targetId": "web", "status": status,
            "attempts": [{ "index": 0, "status": status, "durationMs": 900, "steps": [], "error": error }] })
}

fn run_report(results: Vec<Value>) -> Vec<u8> {
    json!({ "schemaVersion": "report-1", "run": {
        "id": "verify-1", "status": "failed", "startedAt": "2026-12-09T10:00:00.000Z", "finishedAt": "2026-12-09T10:02:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [], "results": results
    } })
    .to_string()
    .into_bytes()
}

fn opened(host: &CodeHost) -> Vec<hub_app::FilesPullRequest> {
    host.opened.lock().unwrap().iter().map(|(_, request)| request.clone()).collect()
}

/// The scenarios of job `id` once its pull request is no longer `opening`: GitHub is asked in the
/// background of the request that ended the job (or opened it again).
async fn delivered(client: &Client, id: i64) -> Value {
    for _ in 0..200 {
        let job = client.get(&format!("/jobs/{id}/scenarios")).await;

        if job["pullRequestState"] != "opening" {
            return job;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the pull request of job {id} is still being opened");
}

/// Holds the code host's answers (`CodeHost::hold`) until it is dropped: a test that fails while
/// they are held does not leave the background of a request waiting for good.
struct Held<'a>(&'a CodeHost);

impl<'a> Held<'a> {
    fn new(host: &'a CodeHost) -> Self {
        host.hold();

        Self(host)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Waits until the code host has been asked for `count` pull requests in all.
async fn asked(host: &CodeHost, count: u32) {
    for _ in 0..200 {
        if host.asked.load(std::sync::atomic::Ordering::SeqCst) >= count {
            return;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the code host was not asked for {count} pull requests");
}

/// Holds the writing connection on a thread of its own, from when this returns until the sender
/// is dropped: a request's write waits for it, as one would behind a long write.
fn writer_held(app: &App) -> std::sync::mpsc::Sender<()> {
    let (holding, held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let app = app.clone();
    std::thread::spawn(move || {
        app.db
            .write(|_| {
                holding.send(()).unwrap();
                let _ = released.recv();
                Ok(())
            })
            .unwrap();
    });
    held.recv().unwrap();

    release
}

/// Sends a request and drops it, unanswered, while its write waits for the writing connection: a
/// runner past its timeout, or a tab closed. Then lets the write go, and waits until it is done.
async fn dropped_while_writing(app: &App, client: &Client, path: &str, written: impl Fn(&Value) -> bool, viewer: &Client, id: i64) {
    let release = writer_held(app);
    let answered = tokio::time::timeout(std::time::Duration::from_millis(300), client.post(path, json!({}))).await;
    assert!(answered.is_err(), "the request was answered while the writer was held");
    drop(release);

    for _ in 0..200 {
        if written(&viewer.get(&format!("/jobs/{id}/scenarios")).await) {
            return;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the write of the dropped request {path} never happened");
}

/// A scenarios job of `run` whose regression test verified, its report sent; the runner has not
/// finished it yet.
async fn verified(dev: &Client, runner: &Client, run: i64, file: &str) -> i64 {
    let id = started(dev, runner, run, json!({ "steps": [1] })).await;
    let report = run_report(vec![result(file, "Cart quantities", "passed", None)]);
    let (status, said) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report).await;
    assert_eq!(status, StatusCode::OK, "{said}");

    id
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_becomes_tests_a_runner_verifies_and_the_verified_ones_open_a_pull_request_in_the_requesters_name() {
    let Hub { app, host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let regression = format!("tests/exploration-{run}.e2e.ts");
    let repro = format!("tests/exploration-{run}.bugbash.e2e.ts");

    // The report offers the default folder: `tests` while the project has no tests of its own.
    let scenarios = viewer.get(&format!("/runs/{run}/scenarios")).await;
    assert_eq!((scenarios["defaultFolder"].as_str(), scenarios["jobs"].clone()), (Some("tests"), json!([])));

    // The preview shows the files before anything starts; the tests start signed in as the exploration did.
    let choice = json!({ "steps": [1], "findings": ["finding-1", "finding-2"] });
    let preview = dev.post(&format!("/runs/{run}/scenarios/preview"), choice.clone()).await;
    assert_eq!(preview["folder"], "tests");
    let paths: Vec<&str> = preview["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap()).collect();
    assert_eq!(paths, [regression.as_str(), repro.as_str()]);
    let regression_text = preview["files"][0]["content"].as_str().unwrap();
    assert!(regression_text.contains("test(\"Cart quantities\", { session: \"owner\", tags: [\"exploration\"] }"), "{regression_text}");
    assert!(preview["files"][1]["content"].as_str().unwrap().contains("tags: [\"bugbash\", \"exploration\"]"));
    assert_eq!(preview["tests"].as_array().unwrap().iter().map(|test| test["verdict"].as_str().unwrap()).collect::<Vec<_>>(), ["pending"; 3]);
    // The head of each file names the goal as typed, without the hint its runner was handed.
    for file in preview["files"].as_array().unwrap() {
        let text = file["content"].as_str().unwrap();
        assert!(text.contains(GOAL) && !text.contains(FILE_CHOOSER_HINT), "{text}");
    }

    // Starting it queues a scenarios job that checks out the commit the exploration ran on.
    let started = dev.post(&format!("/runs/{run}/scenarios"), choice).await;
    let job = &started["job"];
    let id = job["id"].as_i64().unwrap();
    assert_eq!(
        (job["kind"].as_str(), job["state"].as_str(), job["ref"].as_str(), job["branch"].as_str(), job["sourceRunId"].clone()),
        (Some("scenarios"), Some("queued"), Some(COMMIT), Some("main"), json!(run))
    );
    assert_eq!(job["goal"], GOAL, "the job made from the exploration keeps its goal as typed");

    // A runner that does not say it verifies scenarios is never handed the job.
    let older = json!({ "runnerId": "older", "kinds": ["run", "list", "suites", "explore", "org-model"] });
    assert_eq!(runner.post("/jobs/claim", older).await, Value::Null);

    let claimed = runner.post("/jobs/claim", claim("cloud")).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    assert_eq!(claimed["scenarios"]["folder"], "tests");
    assert_eq!(claimed["scenarios"]["files"].as_array().map(Vec::len), Some(2));
    assert!(claimed["scenarios"]["files"][1]["content"].as_str().unwrap().contains("Cart total does not update"));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;

    // The regression test passed; one repro test failed on its assertion, the other passed.
    let report = run_report(vec![
        result(&regression, "Cart quantities", "passed", None),
        result(&repro, "Cart total does not update", "failed", Some("ASSERTION_FAILED")),
        result(&repro, "Cart badge overlaps the logo @everyone", "passed", None),
        result("setup/owner.setup.e2e.ts", "sign in as the owner", "passed", None),
    ]);
    let (status, verified) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=e2e"), Some("application/json"), report).await;
    assert_eq!(status, StatusCode::OK, "{verified}");
    assert_eq!(verified, json!({ "verified": 2, "rejected": 1 }));
    assert!(opened(&host).is_empty(), "nothing is opened before the job ends");

    let done = runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
    assert_eq!(done["state"], "succeeded");
    assert_eq!(delivered(&viewer, id).await["pullRequestUrl"], "https://github.com/acme/shop/pull/101");

    // One pull request, of the verified tests alone, on the exploration's commit, to its branch, as the requester.
    let requests = opened(&host);
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!((request.repo.as_str(), request.parent.as_str(), request.base.as_deref()), ("acme/shop", COMMIT, Some("main")));
    assert_eq!((request.branch.clone(), request.fallback_branch.clone()), (format!("team-hub/exploration-{run}-scenarios"), format!("team-hub/exploration-{run}-scenarios-{id}")));
    assert_eq!(request.as_user, Some(dev.user.id));
    let short: String = GOAL.chars().take(59).collect();
    // No bare `#<run>`: GitHub would link it to an issue or pull request of the repository.
    assert_eq!(request.title, format!("e2e scenarios from exploration run {run} ({short}…)"));
    assert!(!request.title.contains('#') && !request.body.contains(&format!("#{run}")), "{} / {}", request.title, request.body);
    let paths: Vec<&str> = request.files.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths, [format!("e2e/{regression}"), format!("e2e/{repro}")]);
    let repro_text = &request.files[1].1;
    assert!(repro_text.contains("Cart total does not update"));
    assert!(!repro_text.contains("Cart badge"), "a test that did not verify stays out of its file: {repro_text}");
    assert!(request.body.contains("### Left out") && request.body.contains("It passed, so it does not reproduce the finding"), "{}", request.body);
    assert!(!request.body.contains("@everyone"), "no mention reaches GitHub: {}", request.body);
    assert!(request.body.contains("npx e2e run --exclude-tag bugbash"));
    assert!(request.body.contains(&format!("**Goal:** {GOAL}")), "{}", request.body);
    assert!(!request.body.contains(FILE_CHOOSER_HINT) && request.files.iter().all(|(_, text)| !text.contains(FILE_CHOOSER_HINT)), "{}", request.body);

    // The report and the job page show each verdict and the pull request.
    let shown = viewer.get(&format!("/runs/{run}/scenarios")).await;
    let shown_job = &shown["jobs"][0];
    assert_eq!((shown_job["pullRequestState"].as_str(), shown_job["pullRequestNumber"].clone()), (Some("opened"), json!(101)));
    let verdicts: Vec<(&str, &str)> =
        shown_job["tests"].as_array().unwrap().iter().map(|test| (test["title"].as_str().unwrap(), test["verdict"].as_str().unwrap())).collect();
    assert_eq!(verdicts, [("Cart quantities", "verified"), ("Cart total does not update", "verified"), ("Cart badge overlaps the logo @everyone", "rejected")]);
    assert_eq!(viewer.get(&format!("/jobs/{id}/scenarios")).await["pullRequestBranch"], format!("team-hub/exploration-{run}-scenarios"));

    let listed = E2eModule
        .call_tool(&app, &viewer.user.through("e2e"), "list_scenarios", &json!({ "projectKey": "WEB", "runId": run }))
        .unwrap()
        .unwrap();
    let job = &listed["jobs"][0];
    assert_eq!(job["jobId"], id);
    assert_eq!(job["tests"], shown_job["tests"]);
    assert_eq!(job["pullRequestNumber"], 101);
    assert!(job.get("job").is_none());

    // Finishing again changes nothing, and opens no second pull request.
    runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
    assert_eq!(opened(&host).len(), 1);
    let _ = app;
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_are_made_by_those_who_edit_the_project_from_steps_that_worked_and_findings_of_an_exploration() {
    let Hub { admin, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let path = format!("/runs/{run}/scenarios");

    assert_eq!(viewer.refused(Method::POST, &path, Some(json!({ "steps": [1] }))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(viewer.refused(Method::POST, &format!("{path}/preview"), Some(json!({ "steps": [1] }))).await.0, StatusCode::FORBIDDEN);

    for (body, said) in [
        (json!({}), "Pick at least one step or finding"),
        (json!({ "steps": [2] }), "did not pass"),
        (json!({ "steps": [7] }), "no step 7"),
        (json!({ "findings": ["finding-9"] }), "no finding finding-9"),
        (json!({ "steps": [1], "folder": "../outside" }), "inside the suite"),
        (json!({ "steps": [1], "folder": ".e2e" }), "hidden"),
    ] {
        let (status, message) = dev.refused(Method::POST, &path, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {message}");
        assert!(message.contains(said), "{body}: {message}");
    }

    // A run of the suite is no exploration, and a job of this kind is not started as a run is.
    let suite = admin.post_xml("/projects/WEB/runs", r#"<testsuites><testsuite name="s"><testcase classname="tests/a.e2e.ts" name="a"/></testsuite></testsuites>"#).await;
    let (status, message) = dev.refused(Method::POST, &format!("/runs/{}/scenarios", suite["run"]["id"]), Some(json!({ "steps": [1] }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("no exploration"), "{message}");
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "scenarios" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("started from its report"), "{message}");

    // A runner sent the job by name has to verify scenarios.
    runner.post("/jobs/claim", json!({ "runnerId": "old-service", "interactive": false, "kinds": ["run", "explore"] })).await;
    let (status, message) = dev.refused(Method::POST, &path, Some(json!({ "steps": [1], "onRunner": "old-service" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("cannot verify tests made from an exploration"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_go_where_most_of_the_projects_tests_are_unless_another_folder_is_picked() {
    let Hub { admin, dev, runner, .. } = hub().await;
    let suite = run_report(vec![
        result("modules/clients/list.e2e.ts", "lists", "passed", None),
        result("modules/clients/add.e2e.ts", "adds", "passed", None),
        result("tests/smoke.e2e.ts", "opens", "passed", None),
        result("setup/a.setup.e2e.ts", "s1", "passed", None),
        result("setup/b.setup.e2e.ts", "s2", "passed", None),
        result("setup/c.setup.e2e.ts", "s3", "passed", None),
    ]);
    let (status, answer) = admin.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), suite).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let run = explored(&dev, &runner).await;

    assert_eq!(dev.get(&format!("/runs/{run}/scenarios")).await["defaultFolder"], "modules/clients");
    let preview = dev.post(&format!("/runs/{run}/scenarios/preview"), json!({ "steps": [1], "folder": "./e2e/flows/" })).await;
    assert_eq!((preview["folder"].as_str(), preview["files"][0]["path"].as_str()), (Some("e2e/flows"), Some(format!("e2e/flows/exploration-{run}.e2e.ts").as_str())));
    let preview = dev.post(&format!("/runs/{run}/scenarios/preview"), json!({ "steps": [1], "folder": "" })).await;
    assert_eq!(preview["files"][0]["path"].as_str(), Some(format!("exploration-{run}.e2e.ts").as_str()));
}

/// Starts a scenarios job of `run` for `steps` and `findings`, has the runner claim it, and returns its id.
async fn started(dev: &Client, runner: &Client, run: i64, choice: Value) -> i64 {
    let id = dev.post(&format!("/runs/{run}/scenarios"), choice).await["job"]["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("cloud")).await["job"]["id"], json!(id));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;

    id
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_that_do_not_verify_are_left_out_with_why_and_none_verified_opens_no_pull_request() {
    let Hub { host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let id = started(&dev, &runner, run, json!({ "steps": [1], "findings": ["finding-1"] })).await;
    let repro = format!("tests/exploration-{run}.bugbash.e2e.ts");

    // The regression test is not in the report (the suite's files did not take its folder); the
    // repro test failed, but the environment was down, which is not the finding.
    let report = run_report(vec![result(&repro, "Cart total does not update", "failed", Some("ENVIRONMENT_UNAVAILABLE"))]);
    let (status, _) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    let job = viewer.get(&format!("/jobs/{id}/scenarios")).await;
    assert_eq!((job["pullRequestState"].as_str(), job["pullRequestError"].as_str()), (Some("none"), Some("No test was verified, so no pull request was opened")));
    let reasons: Vec<&str> = job["tests"].as_array().unwrap().iter().map(|test| test["reason"].as_str().unwrap()).collect();
    assert!(reasons[0].starts_with("The run did not include it"), "{reasons:?}");
    assert!(reasons[1].starts_with("It failed, but not by an assertion") && reasons[1].contains("ENVIRONMENT_UNAVAILABLE"), "{reasons:?}");
    assert!(opened(&host).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_sends_no_report_fails_and_a_code_host_that_refuses_leaves_the_reason_on_the_job() {
    let Hub { host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;

    let id = started(&dev, &runner, run, json!({ "steps": [1] })).await;
    let done = runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
    assert_eq!((done["state"].as_str(), done["error"].as_str()), (Some("failed"), Some("the runner finished without sending the report of the tests it verified")));
    assert_eq!(viewer.get(&format!("/jobs/{id}/scenarios")).await["pullRequestState"], Value::Null);

    // Only the runner that claimed the job sends its report. The run's second job names its files apart.
    let id = started(&dev, &runner, run, json!({ "steps": [1] })).await;
    let report = || run_report(vec![result(&format!("tests/exploration-{run}-2.e2e.ts"), "Cart quantities", "passed", None)]);
    let (status, _) = dev.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    *host.refusal.lock().unwrap() = Some("GitHub answered 403 to POST /repos/acme/shop/git/trees: Resource not accessible by integration".to_string());
    let (status, _) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");
    let job = delivered(&viewer, id).await;
    assert_eq!(job["pullRequestState"], "failed");
    assert!(job["pullRequestError"].as_str().unwrap().contains("Resource not accessible"), "{job}");
    assert_eq!(job["tests"][0]["verdict"], "verified");

    // A report for a job that has ended is refused; so is a suite in a hidden folder.
    let id_open = started(&dev, &runner, run, json!({ "steps": [1] })).await;
    let (status, _) = runner.send_raw(Method::POST, &format!("/jobs/{id_open}/scenarios-report?suite=.github"), Some("application/json"), report()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report()).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requester_without_a_linked_account_gets_the_pull_request_from_the_github_app() {
    let Hub { host, dev, runner, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    host.unlinked.lock().unwrap().push(dev.user.id);

    let id = started(&dev, &runner, run, json!({ "steps": [1] })).await;
    let report = run_report(vec![result(&format!("tests/exploration-{run}.e2e.ts"), "Cart quantities", "passed", None)]);
    runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report).await;
    runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
    delivered(&dev, id).await;

    // The request names the requester; the code host opens it as the App when they linked no account.
    let requests = opened(&host);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].as_user, Some(dev.user.id));
    assert_eq!(requests[0].files.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), [format!("tests/exploration-{run}.e2e.ts")]);
}

/// The tests a confined session (TEAM-220) has made from an exploration are verified in a checkout cloned
/// with a token for the repository, on the person's own runner too.
#[tokio::test(flavor = "multi_thread")]
async fn a_confined_sessions_tests_are_verified_without_the_persons_own_github_token() {
    let Hub { app, dev, runner, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let token = app.db.write(|tx| create_token_let_in(tx, dev.user.id, dev.user.org, "let in", true)).expect("a confined token");
    let inside = Client { bearer: Some(token), ..dev.clone() };
    let mut box_of_hers = claim("darias-box");
    box_of_hers["interactive"] = json!(false);

    for (requester, expected) in [(&inside, "ghs_acme/shop".to_string()), (&dev, format!("ghu_{}", dev.user.id))] {
        let id = requester.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].clone();
        let claimed = dev.post("/jobs/claim", box_of_hers.clone()).await;
        assert_eq!((&claimed["job"]["id"], &claimed["credentials"]["githubToken"]), (&id, &json!(expected)));
    }
}

/// The pull request of those tests says that it is confined, so that the code host opens it as the person
/// only where the organization's installation reaches: when a confined session asked for the tests, and
/// when one opens the pull request again.
#[tokio::test(flavor = "multi_thread")]
async fn the_pull_request_of_the_tests_is_confined_when_a_confined_session_asked_for_them_or_opens_it_again() {
    let Hub { app, host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let confined = |person: &Client| {
        let token = app.db.write(|tx| create_token_let_in(tx, person.user.id, person.user.org, "let in", true)).expect("a confined token");

        Client { bearer: Some(token), ..person.clone() }
    };
    let (inside, colleague) = (confined(&dev), confined(&runner));

    for (nth, (requester, again, expected, case)) in [
        (&dev, None, false, "asked for with the password"),
        (&inside, None, true, "asked for in a confined session"),
        (&dev, Some(&dev), false, "opened again with the password"),
        (&dev, Some(&inside), true, "opened again by the requester's confined session"),
        (&dev, Some(&colleague), true, "opened again by a colleague's confined session"),
        (&inside, Some(&dev), true, "asked for in a confined session, opened again with the password"),
    ]
    .into_iter()
    .enumerate()
    {
        // Each job of an exploration writes a file of its own.
        let file = if nth == 0 { format!("tests/exploration-{run}.e2e.ts") } else { format!("tests/exploration-{run}-{}.e2e.ts", nth + 1) };
        *host.refusal.lock().unwrap() = again.map(|_| "GitHub answered 403 to POST /repos/acme/shop/git/trees: no".to_string());
        let id = verified(requester, &runner, run, &file).await;
        runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
        let ended = delivered(&viewer, id).await;

        if let Some(editor) = again {
            assert_eq!(ended["pullRequestState"], "failed", "{case}: {ended}");
            *host.refusal.lock().unwrap() = None;
            editor.post(&format!("/jobs/{id}/scenarios/pull-request"), json!({})).await;
            assert_eq!(delivered(&viewer, id).await["pullRequestState"], "opened", "{case}");
        }

        let last = opened(&host).pop().expect("a pull request");
        assert_eq!((last.as_user, last.confined), (Some(dev.user.id), expected), "{case}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_commits_full_id_from_the_runner_goes_to_github_as_the_parent() {
    let Hub { host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let id = started(&dev, &runner, run, json!({ "steps": [1] })).await;
    runner.patch(&format!("/jobs/{id}"), json!({ "commit": "main" })).await;
    let report = run_report(vec![result(&format!("tests/exploration-{run}.e2e.ts"), "Cart quantities", "passed", None)]);
    runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), report).await;
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    let job = viewer.get(&format!("/jobs/{id}/scenarios")).await;
    assert_eq!(job["pullRequestState"], "failed");
    assert!(job["pullRequestError"].as_str().unwrap().contains("no commit's full id"), "{job}");
    assert!(opened(&host).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organization_neither_sees_starts_nor_verifies_the_scenarios_of_an_exploration() {
    let Hub { app, dev, runner, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let id = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].as_i64().unwrap();
    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);

    assert_eq!(olga.refused(Method::GET, &format!("/runs/{run}/scenarios"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::POST, &format!("/runs/{run}/scenarios/preview"), Some(json!({ "steps": [1] }))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::POST, &format!("/runs/{run}/scenarios"), Some(json!({ "steps": [1] }))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::GET, &format!("/jobs/{id}/scenarios"), None).await.0, StatusCode::NOT_FOUND);
    // Her runner, of the same name as this organization's, is offered nothing of it.
    assert_eq!(olga.post("/jobs/claim", claim("cloud")).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", claim("cloud")).await["job"]["id"], json!(id));
    let (status, _) = olga.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), run_report(vec![])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_job_whose_exploration_was_deleted_fails_at_its_claim_and_the_queue_moves_on() {
    let Hub { admin, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let id = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].as_i64().unwrap();
    let next = dev.post("/projects/WEB/jobs", json!({})).await["id"].as_i64().unwrap();
    admin.delete(&format!("/runs/{run}")).await;

    let gone = "This job was made from an exploration that has since been deleted";
    let (status, said) = runner.refused(Method::POST, "/jobs/claim", Some(claim("cloud"))).await;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, gone));
    let job = viewer.get(&format!("/jobs/{id}/scenarios")).await["job"].clone();
    assert_eq!((job["state"].as_str(), job["error"].as_str()), (Some("failed"), Some(gone)), "{job}");
    // The next claim takes the job after it, rather than the same one again.
    assert_eq!(runner.post("/jobs/claim", claim("cloud")).await["job"]["id"], json!(next));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_the_server_did_not_get_to_is_opened_later_and_one_it_was_cut_short_in_is_marked_failed() {
    let Hub { app, host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let mut ids = Vec::new();

    // Two jobs whose test verified, ended as the server stopped: before it started on the pull
    // request, and in the middle of it.
    for file in [format!("tests/exploration-{run}.e2e.ts"), format!("tests/exploration-{run}-2.e2e.ts")] {
        let id = started(&dev, &runner, run, json!({ "steps": [1] })).await;
        let (status, _) =
            runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite="), Some("application/json"), run_report(vec![result(&file, "Cart quantities", "passed", None)])).await;
        assert_eq!(status, StatusCode::OK);
        ids.push(id);
    }

    app.db
        .write(|tx| {
            tx.execute("UPDATE e2e_job SET state = 'succeeded', step = NULL, finished_at = '2026-01-01T00:00:00.000Z' WHERE id IN (?1, ?2)", (ids[0], ids[1]))?;
            Ok(tx.execute("UPDATE e2e_job SET pull_request_state = 'opening' WHERE id = ?1", [ids[1]])?)
        })
        .unwrap();
    // While the organization is suspended (TEAM-178) none is opened for it; restored, it is.
    let suspended_at = |value: &str| app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET suspended_at = {value} WHERE id = 1"), [])?)).unwrap();
    suspended_at("'2026-01-01T00:00:00.000Z'");
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();
    assert!(opened(&host).is_empty());
    suspended_at("NULL");
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();

    let first = viewer.get(&format!("/jobs/{}/scenarios", ids[0])).await;
    assert_eq!((first["pullRequestState"].as_str(), first["pullRequestNumber"].clone()), (Some("opened"), json!(101)));
    let second = viewer.get(&format!("/jobs/{}/scenarios", ids[1])).await;
    assert_eq!(second["tests"][0]["verdict"], "verified", "{second}");
    assert_eq!(second["pullRequestState"], "failed");
    assert!(second["pullRequestError"].as_str().unwrap().starts_with("The server stopped while it was opening the pull request"), "{second}");

    // Only the one nobody had started on is opened, and only once.
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();
    let requests = opened(&host);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].files.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), [format!("tests/exploration-{run}.e2e.ts")]);
}

/// TEAM-63: the runner's `finish` does not wait for GitHub (5–7 calls of up to 20 seconds against
/// its 30-second timeout): the job is answered `opening` and the pull request is opened in the
/// background, once, also when `recover_deliveries` runs meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn finishing_a_scenarios_job_answers_at_once_while_the_pull_request_is_opened_in_the_background_once() {
    let Hub { app, host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let id = verified(&dev, &runner, run, &format!("tests/exploration-{run}.e2e.ts")).await;
    let held = Held::new(&host);

    // GitHub does not answer; the runner is answered anyway.
    let path = format!("/jobs/{id}/finish");
    let done = tokio::time::timeout(std::time::Duration::from_secs(10), runner.post(&path, json!({}))).await.expect("finish waited for GitHub");
    assert_eq!((done["state"].as_str(), done["pullRequestUrl"].clone()), (Some("succeeded"), Value::Null), "{done}");
    assert_eq!(viewer.get(&format!("/jobs/{id}/scenarios")).await["pullRequestState"], "opening");
    asked(&host, 1).await;
    assert!(opened(&host).is_empty());

    // The background thread of the module runs meanwhile, even long after the job ended: it
    // neither opens the pull request a second time nor takes it for cut short.
    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_job SET finished_at = '2026-01-01T00:00:00.000Z' WHERE id = ?1", [id])?)).unwrap();
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();
    assert_eq!(viewer.get(&format!("/jobs/{id}/scenarios")).await["pullRequestState"], "opening");

    drop(held);
    let job = delivered(&viewer, id).await;
    assert_eq!((job["pullRequestState"].as_str(), job["pullRequestNumber"].clone()), (Some("opened"), json!(101)), "{job}");
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();
    assert_eq!(opened(&host).len(), 1, "exactly one pull request");
    assert_eq!(host.asked.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// TEAM-63 review: the request that claims the pull request may be dropped after its write began
/// (the runner's 30-second timeout, a closed tab); the write still commits the claim, and the pull
/// request is still opened rather than left `opening` until it is taken for cut short.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_claimed_by_a_request_that_was_dropped_is_still_opened() {
    let Hub { app, host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;

    let id = verified(&dev, &runner, run, &format!("tests/exploration-{run}.e2e.ts")).await;
    dropped_while_writing(&app, &runner, &format!("/jobs/{id}/finish"), |job| job["job"]["state"] == "succeeded", &viewer, id).await;
    let job = delivered(&viewer, id).await;
    assert_eq!((job["pullRequestState"].as_str(), job["pullRequestNumber"].clone()), (Some("opened"), json!(101)), "{job}");

    // Opened again by an editor whose tab closed meanwhile.
    let again = verified(&dev, &runner, run, &format!("tests/exploration-{run}-2.e2e.ts")).await;
    *host.refusal.lock().unwrap() = Some("GitHub answered 403 to POST /repos/acme/shop/git/trees: Resource not accessible by integration".to_string());
    runner.post(&format!("/jobs/{again}/finish"), json!({})).await;
    assert_eq!(delivered(&viewer, again).await["pullRequestState"], "failed");
    *host.refusal.lock().unwrap() = None;
    dropped_while_writing(&app, &dev, &format!("/jobs/{again}/scenarios/pull-request"), |job| job["pullRequestState"] != "failed", &viewer, again).await;
    let job = delivered(&viewer, again).await;
    assert_eq!(job["pullRequestState"], "opened", "{job}");
    assert_eq!(opened(&host).len(), 2);
}

/// TEAM-63: "Ponów pull request". A pull request that failed to open is opened again by someone who
/// edits the project, once, and never when the attempt that failed may have opened it.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_that_failed_is_opened_again_by_an_editor_once_and_never_when_it_may_exist_already() {
    let Hub { app, host, dev, runner, viewer, .. } = hub().await;
    let run = explored(&dev, &runner).await;
    let id = verified(&dev, &runner, run, &format!("tests/exploration-{run}.e2e.ts")).await;
    let again = format!("/jobs/{id}/scenarios/pull-request");

    // It cannot be opened again before it failed.
    let (status, said) = dev.refused(Method::POST, &again, None).await;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Only a pull request that failed to open can be opened again"));

    *host.refusal.lock().unwrap() = Some("GitHub answered 403 to POST /repos/acme/shop/git/trees: Resource not accessible by integration".to_string());
    runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
    let failed = delivered(&viewer, id).await;
    assert_eq!((failed["pullRequestState"].as_str(), failed["pullRequestRetry"].as_bool()), (Some("failed"), Some(true)), "{failed}");

    // A viewer may not; another organization does not see the job.
    assert_eq!(viewer.refused(Method::POST, &again, None).await.0, StatusCode::FORBIDDEN);
    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);
    assert_eq!(olga.refused(Method::POST, &again, None).await.0, StatusCode::NOT_FOUND);
    assert!(opened(&host).is_empty());

    // Opened again long after the job ended: answered `opening` at once, while GitHub is slow; a
    // second click is refused, and the module's background thread leaves it alone.
    *host.refusal.lock().unwrap() = None;
    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_job SET finished_at = '2026-01-01T00:00:00.000Z' WHERE id = ?1", [id])?)).unwrap();
    let held = Held::new(&host);
    let opening = tokio::time::timeout(std::time::Duration::from_secs(10), dev.post(&again, json!({}))).await.expect("it waited for GitHub");
    assert_eq!((opening["pullRequestState"].as_str(), opening["pullRequestError"].clone(), opening["pullRequestRetry"].as_bool()), (Some("opening"), Value::Null, Some(false)));
    asked(&host, 2).await;
    assert_eq!(dev.refused(Method::POST, &again, None).await.0, StatusCode::CONFLICT);
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();
    assert_eq!(viewer.get(&format!("/jobs/{id}/scenarios")).await["pullRequestState"], "opening");
    drop(held);

    let job = delivered(&viewer, id).await;
    assert_eq!((job["pullRequestState"].as_str(), job["pullRequestNumber"].clone(), job["pullRequestRetry"].as_bool()), (Some("opened"), json!(101), Some(false)), "{job}");
    let requests = opened(&host);
    assert_eq!(requests.len(), 1, "one pull request");
    // The same branches as the first attempt: the run's, else the job's own.
    assert_eq!((requests[0].branch.clone(), requests[0].fallback_branch.clone()), (format!("team-hub/exploration-{run}-scenarios"), format!("team-hub/exploration-{run}-scenarios-{id}")));
    let (status, said) = dev.refused(Method::POST, &again, None).await;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Only a pull request that failed to open can be opened again"));
    assert_eq!(opened(&host).len(), 1);

    // When the failed attempt may have opened it (the server stopped in the middle; GitHub did not
    // confirm a call it may have carried out), opening it again could open a second one: refused.
    let maybe = verified(&dev, &runner, run, &format!("tests/exploration-{run}-2.e2e.ts")).await;
    *host.refusal.lock().unwrap() = Some("GitHub did not confirm it took this, but it may have; look at the conversation before sending it again".to_string());
    runner.post(&format!("/jobs/{maybe}/finish"), json!({})).await;
    let unconfirmed = delivered(&viewer, maybe).await;
    assert_eq!((unconfirmed["pullRequestState"].as_str(), unconfirmed["pullRequestRetry"].as_bool()), (Some("failed"), Some(false)), "{unconfirmed}");
    let refused = dev.refused(Method::POST, &format!("/jobs/{maybe}/scenarios/pull-request"), None).await;
    assert_eq!(refused.0, StatusCode::CONFLICT);
    assert!(refused.1.starts_with("The pull request may have been opened already"), "{}", refused.1);

    let cut = verified(&dev, &runner, run, &format!("tests/exploration-{run}-3.e2e.ts")).await;
    app.db
        .write(|tx| {
            tx.execute("UPDATE e2e_job SET state = 'succeeded', step = NULL, finished_at = '2026-01-01T00:00:00.000Z', pull_request_state = 'opening' WHERE id = ?1", [cut])?;
            Ok(())
        })
        .unwrap();
    hub_mod_e2e::scenarios::recover_deliveries(&app).unwrap();
    let cut_short = viewer.get(&format!("/jobs/{cut}/scenarios")).await;
    assert_eq!((cut_short["pullRequestState"].as_str(), cut_short["pullRequestRetry"].as_bool()), (Some("failed"), Some(false)), "{cut_short}");
    assert_eq!(dev.refused(Method::POST, &format!("/jobs/{cut}/scenarios/pull-request"), None).await.0, StatusCode::CONFLICT);
    assert_eq!(opened(&host).len(), 1);
}

/// TEAM-162: a session saved once does not outlive an app's short-lived token, so the tests are
/// verified in batches of the project's size, each a claim and a run of its own that signs in anew.
/// The job goes back to the queue after each batch's report; the last one ends it, and its pull
/// request holds what every batch verified. A test that found itself signed out is to be verified
/// again, neither verified nor left out.
#[tokio::test(flavor = "multi_thread")]
async fn the_tests_are_verified_in_batches_each_a_run_of_its_own_and_one_signed_out_is_to_be_verified_again() {
    let Hub { host, admin, dev, runner, viewer, .. } = hub().await;
    assert_eq!(admin.get("/projects/WEB/settings").await["scenarioBatchSize"], 10, "ten by default");
    assert_eq!(admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "scenarioBatchSize": 0 }))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "scenarioBatchSize": 101 }))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(admin.put_json("/projects/WEB/settings", json!({ "scenarioBatchSize": 2 })).await["scenarioBatchSize"], 2);

    let run = explored(&dev, &runner).await;
    let regression = format!("tests/exploration-{run}.e2e.ts");
    let repro = format!("tests/exploration-{run}.bugbash.e2e.ts");
    let id = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1], "findings": ["finding-1", "finding-2"] })).await["job"]["id"].as_i64().unwrap();

    // Batch 1: the first two tests alone, on the commit the branch is at by then.
    let moved = "fedcba9876543210fedcba9876543210fedcba98";
    let claimed = runner.post("/jobs/claim", claim("cloud")).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    let files = claimed["scenarios"]["files"].as_array().unwrap();
    assert_eq!(files.iter().map(|file| file["path"].as_str().unwrap()).collect::<Vec<_>>(), [regression.as_str(), repro.as_str()]);
    assert!(files[1]["content"].as_str().unwrap().contains("Cart total does not update") && !files[1]["content"].as_str().unwrap().contains("Cart badge"));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": moved })).await;
    let report = || run_report(vec![result(&regression, "Cart quantities", "passed", None), result(&repro, "Cart total does not update", "failed", Some("ASSERTION_FAILED"))]);
    let (status, verified) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=e2e"), Some("application/json"), report()).await;
    assert_eq!((status, verified), (StatusCode::OK, json!({ "verified": 2, "rejected": 0 })));
    // A batch reports once: a second report is not taken for the next batch.
    let (status, _) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=e2e"), Some("application/json"), report()).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Its finish puts the job back in the queue for batch 2, on the commit batch 1 verified on, and
    // nothing is opened yet.
    let queued = runner.post(&format!("/jobs/{id}/finish"), json!({})).await;
    assert_eq!((queued["state"].as_str(), queued["runnerName"].clone(), queued["ref"].as_str()), (Some("queued"), Value::Null, Some(moved)));
    let tests = viewer.get(&format!("/jobs/{id}/scenarios")).await["tests"].clone();
    assert_eq!(tests.as_array().unwrap().iter().map(|test| test["verdict"].as_str().unwrap()).collect::<Vec<_>>(), ["verified", "verified", "pending"]);
    assert!(opened(&host).is_empty());

    // Batch 2: the third test alone, whose run lost its session.
    let claimed = runner.post("/jobs/claim", claim("cloud")).await;
    assert_eq!((claimed["job"]["id"].clone(), claimed["job"]["ref"].as_str()), (json!(id), Some(moved)));
    let files = claimed["scenarios"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0]["content"].as_str().unwrap().contains("Cart badge") && !files[0]["content"].as_str().unwrap().contains("Cart total"));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": moved })).await;
    let report = || run_report(vec![result(&repro, "Cart badge overlaps the logo @everyone", "failed", Some("AUTH_CREDENTIAL_UNAVAILABLE"))]);
    // Every batch in the suite the first one named: the pull request puts them all there.
    let (status, _) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=other"), Some("application/json"), report()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, verified) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=e2e"), Some("application/json"), report()).await;
    assert_eq!((status, verified), (StatusCode::OK, json!({ "verified": 0, "rejected": 1 })));
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    let log = viewer.get(&format!("/jobs/{id}")).await["log"].as_array().unwrap().iter().map(|line| line["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(log.iter().any(|line| line.starts_with("[server] Batch 1 of 2: 2 of the 3 tests")), "{log:?}");
    assert!(log.iter().any(|line| line.starts_with("[server] Batch 2 of 2: 1 of the 3 tests")), "{log:?}");
    assert!(log.iter().any(|line| line.contains("batch 2 of 2 is queued")), "{log:?}");

    let job = delivered(&viewer, id).await;
    assert_eq!(job["pullRequestState"], "opened");
    let last = &job["tests"][2];
    assert_eq!(last["verdict"], "inconclusive");
    assert!(last["reason"].as_str().unwrap().starts_with("The run lost its signed-in session") && last["reason"].as_str().unwrap().contains("AUTH_CREDENTIAL_UNAVAILABLE"), "{last}");
    let requests = opened(&host);
    assert_eq!((requests.len(), requests[0].parent.as_str()), (1, moved));
    assert_eq!(requests[0].files.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), [format!("e2e/{regression}"), format!("e2e/{repro}")]);
    assert!(requests[0].body.contains("### To verify again") && !requests[0].body.contains("### Left out"), "{}", requests[0].body);
}
