//! The tests made from an exploration verified on the requester's own Claude subscription (TEAM-163,
//! `docs/e2e-jobs.md` → "Scenarios from an exploration"): as an exploration on it (TEAM-157), the job
//! goes only to the requester's own desktop app while it verifies on the subscription, every batch
//! (TEAM-162) keeps it, nothing of the organization's key or budget is asked or handed, and a batch the
//! subscription's usage limit cut short is given back (TEAM-156) and handed again.

mod common;

use axum::http::{Method, StatusCode};
use common::Client;
use hub_app::App;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const KEY: &str = "sk-ant-org-model-key-0123456789";
const GOAL: &str = "Explore the cart like a first-time buyer and stop before paying";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const LIMIT_REACHED: &str = "The Claude subscription it explores on reached its usage limit before the exploration could report";

const NOT_YOUR_DESKTOP_TO_VERIFY: &str =
    "Tests verified on your Claude subscription go to your own desktop app: pick it under Where they are verified, or use the organization's key";
const NOT_SIGNED_IN_TO_CLAUDE_TO_VERIFY: &str = "Your desktop app cannot verify tests on a Claude subscription: sign in to Claude Code with your Claude account on that computer and update the app to 0.7.8 or newer, or use the organization's key";
const BAD_MODEL_SOURCE: &str = "Tests made from an exploration are verified on the organization's key (\"org\") or on your own Claude subscription (\"claude-login\")";
const BAD_CLAUDE_MODEL: &str =
    "A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter";
const MODEL_CAP_REACHED: &str =
    "The organization has spent this month's budget for the model, so an exploration cannot use its key: an owner raises the monthly cap in Settings → AI agents";

struct Scene {
    app: App,
    admin: Client,
    /// A member who asks for explorations and the tests made from them.
    dev: Client,
    /// The member's own desktop app, signed in with their API token.
    runner: Client,
}

async fn scene() -> Scene {
    let app = common::test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    admin
        .put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/shop", "ref": "main", "appUrl": "http://127.0.0.1:4173/shop", "ownRunnersOnly": true, "scenarioBatchSize": 1 }))
        .await;
    let (dev, _) = admin.member("Daria Dev", "daria@example.com").await;
    let mut dev = dev;
    let token = dev.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut runner = Client::new(admin.router.clone());
    runner.bearer = Some(token);

    Scene { app, admin, dev, runner }
}

/// The member's desktop app of 0.7.8 while its Claude Code login is their Claude subscription: it
/// explores and verifies the tests made from an exploration on it.
fn desktop() -> Value {
    json!({ "runnerId": "darias-laptop", "runnerName": "Daria's laptop",
            "kinds": ["run", "list", "suites", "explore", "org-model", "own-suite", "scenarios", "explore-claude-login", "scenarios-claude-login"] })
}

/// The same app of 0.7.7: it explores on the subscription, but would verify the tests with no model.
fn older_desktop() -> Value {
    json!({ "runnerId": "darias-laptop", "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "own-suite", "scenarios", "explore-claude-login"] })
}

/// The same app signed out of the subscription: it verifies with the organization's key only.
fn signed_out_desktop() -> Value {
    json!({ "runnerId": "darias-laptop", "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "own-suite", "scenarios"] })
}

/// What `e2e explore` writes: two steps that worked and a finding, each of which becomes a test.
fn explore_report() -> String {
    json!({ "schemaVersion": "report-1", "run": {
        "id": "explore-run-1", "status": "passed", "startedAt": "2026-12-08T10:00:00.000Z", "finishedAt": "2026-12-08T10:04:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [{ "id": "0123456789abcdef0123456789abcdef", "titlePath": [GOAL], "file": "explore", "targetId": "web", "status": "passed", "attempts": [] }],
        "explore": {
            "goal": GOAL, "budgets": { "maxSteps": 8, "timeoutMs": 600000 }, "ended": "finished", "summary": "The cart total lags.",
            "steps": [
                { "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                  "summary": "The quantities change.", "startedAt": "2026-12-08T10:00:10.000Z", "durationMs": 19470 },
                { "index": 2, "title": "Checkout opens", "instruction": "Open the checkout", "status": "passed",
                  "summary": "It opens.", "startedAt": "2026-12-08T10:00:30.000Z", "durationMs": 9000 }
            ],
            "findings": [
                { "id": "finding-1", "index": 0, "step": 1, "kind": "issue", "severity": 4, "title": "Cart total does not update",
                  "expected": "The total follows the quantity", "actual": "The total stays", "reproduction": ["Open /cart", "Raise the quantity to 3"],
                  "path": "/cart", "reportedAt": "2026-12-08T10:00:20.000Z" }
            ]
        }
    } })
    .to_string()
}

/// An exploration of WEB on the member's subscription, explored on `COMMIT` and reported: its run's id.
async fn explored(dev: &mut Client, runner: &mut Client) -> i64 {
    // The desktop app says it is there, on the subscription, before anything is sent to it.
    runner.post("/api/m/e2e/jobs/claim", desktop()).await;
    let id = dev.post("/api/m/e2e/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "modelSource": "claude-login", "onRunner": "darias-laptop" })).await["id"]
        .as_i64()
        .unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", desktop()).await["job"]["id"], id);
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring", "commit": COMMIT })).await;
    let (status, posted) =
        runner.send_raw(&format!("/api/m/e2e/projects/WEB/runs?job={id}"), &[("content-type", "application/json".to_string())], explore_report().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await;

    posted["run"]["id"].as_i64().unwrap()
}

/// One result of the report of `e2e run --reporter json`.
fn result(file: &str, title: &str, status: &str) -> Value {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(file, title), &mut hasher);
    let id = format!("{:016x}{:016x}", std::hash::Hasher::finish(&hasher), file.len());
    let error = (status == "failed").then(|| json!({ "code": "ASSERTION_FAILED", "message": "ASSERTION_FAILED in the test" }));

    json!({ "id": id, "titlePath": [title], "file": file, "targetId": "web", "status": status,
            "attempts": [{ "index": 0, "status": status, "durationMs": 900, "steps": [], "error": error }] })
}

/// The report of a batch whose one test is in `file`, with its title, as its runner sends it.
async fn report_batch(runner: &mut Client, id: i64, file: &str, title: &str, status: &str) -> (StatusCode, Value) {
    let report = json!({ "schemaVersion": "report-1", "run": {
        "id": "verify-1", "status": "passed", "startedAt": "2026-12-09T10:00:00.000Z", "finishedAt": "2026-12-09T10:02:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [], "results": [result(file, title, status)]
    } });

    runner
        .send_raw(&format!("/api/m/e2e/jobs/{id}/scenarios-report?suite=e2e"), &[("content-type", "application/json".to_string())], report.to_string().into_bytes())
        .await
}

async fn refused(who: &mut Client, run: i64, body: Value) -> (StatusCode, String) {
    let (status, answer) = who.send(Method::POST, &format!("/api/m/e2e/runs/{run}/scenarios"), Some(body)).await;

    (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
}

fn audited(app: &App, kind: &str) -> usize {
    app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM org_audit WHERE kind = ?1", [kind], |row| row.get::<_, i64>(0))?)).unwrap() as usize
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_verified_on_the_requesters_claude_subscription_need_no_budget_and_every_batch_keeps_it() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    let run = explored(&mut dev, &mut runner).await;
    // The organization's key is there, and its month's budget is spent: the organization's key cannot
    // verify the tests, the subscription still can.
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 0.0, "exploreKeyToRunners": true })).await;
    assert_eq!(refused(&mut dev, run, json!({ "steps": [1] })).await, (StatusCode::CONFLICT, MODEL_CAP_REACHED.to_string()));

    let started = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1, 2], "findings": ["finding-1"], "modelSource": "claude-login", "onRunner": "darias-laptop" })).await;
    let id = started["job"]["id"].as_i64().unwrap();
    // No model named: Claude's default.
    assert_eq!(
        (&started["job"]["model"], &started["job"]["modelSource"], &started["job"]["modelProvider"], &started["job"]["onRunner"]),
        (&json!("claude-sonnet-5-5"), &json!("claude-login"), &Value::Null, &json!("darias-laptop")),
        "{started}"
    );

    // An app of 0.7.7 on the subscription would verify the tests with no model: it is not handed them.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", older_desktop()).await, Value::Null);
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", signed_out_desktop()).await, Value::Null);

    // Three batches of one test, each handed with nothing of the organization's, each on the subscription.
    let mut files = Vec::new();

    for batch in 1..=3 {
        let claimed = runner.post("/api/m/e2e/jobs/claim", desktop()).await;
        assert_eq!(claimed["job"]["id"], id, "batch {batch}: {claimed}");
        assert_eq!(claimed.get("model"), Some(&Value::Null), "batch {batch}: {claimed}");
        assert_eq!((&claimed["job"]["model"], &claimed["job"]["modelSource"]), (&json!("claude-sonnet-5-5"), &json!("claude-login")), "batch {batch}");
        assert!(!claimed.to_string().contains(KEY));
        let file = claimed["scenarios"]["files"][0]["path"].as_str().unwrap().to_string();
        let title = ["Cart quantities", "Checkout opens", "Cart total does not update"][batch - 1];
        runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
        let (status, said) = report_batch(&mut runner, id, &file, title, if batch == 3 { "failed" } else { "passed" }).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let finished = runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await;
        assert_eq!(finished["state"], if batch == 3 { "succeeded" } else { "queued" }, "batch {batch}: {finished}");
        assert_eq!((&finished["modelSource"], &finished["modelProvider"]), (&json!("claude-login"), &Value::Null), "batch {batch}");
        files.push(file);
    }

    let verified = dev.get(&format!("/api/m/e2e/jobs/{id}/scenarios")).await;
    assert_eq!(verified["tests"].as_array().unwrap().iter().map(|test| test["verdict"].as_str().unwrap()).collect::<Vec<_>>(), ["verified", "verified", "verified"]);
    assert_eq!(admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64(), Some(0.0));
    assert_eq!(audited(&app, "secret.handed"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_on_the_claude_subscription_go_only_to_the_requesters_own_desktop_app_that_verifies_on_it() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    let run = explored(&mut dev, &mut runner).await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    // The same member's app of 0.7.7, and one of theirs signed out; a service of theirs; the admin's computer.
    runner.post("/api/m/e2e/jobs/claim", json!({ "runnerId": "darias-old-laptop", "kinds": ["run", "explore", "org-model", "own-suite", "scenarios", "explore-claude-login"] })).await;
    runner.post("/api/m/e2e/jobs/claim", json!({ "runnerId": "darias-other-laptop", "kinds": ["run", "explore", "org-model", "own-suite", "scenarios"] })).await;
    runner
        .post("/api/m/e2e/jobs/claim", json!({ "runnerId": "darias-service", "interactive": false, "kinds": ["run", "explore", "own-suite", "scenarios", "explore-claude-login", "scenarios-claude-login"] }))
        .await;
    let admins = admin.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut admins_runner = Client::new(admin.router.clone());
    admins_runner.bearer = Some(admins);
    admins_runner.post("/api/m/e2e/jobs/claim", json!({ "runnerId": "admins-laptop", "kinds": desktop()["kinds"] })).await;
    runner.post("/api/m/e2e/jobs/claim", desktop()).await;

    for (extra, why) in [
        (json!({}), NOT_YOUR_DESKTOP_TO_VERIFY),
        (json!({ "onRunner": "admins-laptop" }), NOT_YOUR_DESKTOP_TO_VERIFY),
        (json!({ "onRunner": "darias-service" }), NOT_YOUR_DESKTOP_TO_VERIFY),
        (json!({ "onRunner": "nobodys-laptop" }), NOT_YOUR_DESKTOP_TO_VERIFY),
        (json!({ "onRunner": "darias-old-laptop" }), NOT_SIGNED_IN_TO_CLAUDE_TO_VERIFY),
        (json!({ "onRunner": "darias-other-laptop" }), NOT_SIGNED_IN_TO_CLAUDE_TO_VERIFY),
        (json!({ "onRunner": "darias-laptop", "model": "Claude Sonnet" }), BAD_CLAUDE_MODEL),
        // A Codex sign-in cannot verify them: only the Claude helper runs their executor.
        (json!({ "onRunner": "darias-laptop", "modelSource": "codex-login" }), BAD_MODEL_SOURCE),
    ] {
        let mut body = json!({ "steps": [1], "modelSource": "claude-login" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert_eq!(refused(&mut dev, run, body).await, (StatusCode::BAD_REQUEST, why.to_string()), "{extra}");
    }

    // A model of its own is kept; on the organization's key, nothing of the subscription is.
    let opus = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1], "modelSource": "claude-login", "model": "claude-opus-5-5", "onRunner": "darias-laptop" })).await;
    assert_eq!((&opus["job"]["model"], &opus["job"]["modelSource"]), (&json!("claude-opus-5-5"), &json!("claude-login")), "{opus}");
    let org = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1], "modelSource": "org", "model": "claude-opus-5-5" })).await;
    assert_eq!((&org["job"]["model"], &org["job"]["modelSource"]), (&Value::Null, &Value::Null), "{org}");

    // The app's runner list says it verifies on the subscription.
    let runners = dev.get("/api/runners").await;
    let laptop = runners.as_array().unwrap().iter().find(|runner| runner["id"] == "darias-laptop").expect("the laptop is listed").clone();
    let engines = laptop["work"].as_array().unwrap().iter().find(|work| work["module"] == "e2e").unwrap()["engines"].clone();
    assert_eq!(engines, json!(["claude-login", "scenarios-claude-login"]), "{laptop}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_the_subscriptions_limit_cut_short_is_given_back_and_handed_again_on_the_same_commit() {
    let Scene { mut dev, mut runner, .. } = scene().await;
    let run = explored(&mut dev, &mut runner).await;
    let id = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1, 2], "modelSource": "claude-login", "onRunner": "darias-laptop" })).await["job"]["id"]
        .as_i64()
        .unwrap();
    let release = format!("/api/m/e2e/jobs/{id}/release");

    // Batch 1 meets the limit once, is handed again and verifies.
    runner.post("/api/m/e2e/jobs/claim", desktop()).await;
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
    assert_eq!(runner.post(&release, json!({ "reason": LIMIT_REACHED })).await["releasedCount"], 1);
    let claimed = runner.post("/api/m/e2e/jobs/claim", desktop()).await;
    let first = claimed["scenarios"]["files"][0]["path"].as_str().unwrap().to_string();
    assert!(claimed["scenarios"]["files"][0]["content"].as_str().unwrap().contains("Cart quantities"));
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
    assert_eq!(report_batch(&mut runner, id, &first, "Cart quantities", "passed").await.0, StatusCode::OK);
    let queued = runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await;
    assert_eq!((&queued["state"], &queued["releasedCount"], &queued["waitingReason"]), (&json!("queued"), &json!(0), &Value::Null), "{queued}");

    // Batch 2 meets it twice: the give-back of batch 1 does not count against it, so it is not failed
    // at what would be the job's third. Each time the same batch is handed again, on the same commit.
    for given_back in 1..=2 {
        let claimed = runner.post("/api/m/e2e/jobs/claim", desktop()).await;
        assert_eq!(claimed["job"]["id"], id);
        let files = claimed["scenarios"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0]["content"].as_str().unwrap().contains("Checkout opens"), "{}", files[0]["content"]);
        assert_eq!(claimed["job"]["ref"], COMMIT, "the commit batch 1 verified on");
        runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
        let given = runner.post(&release, json!({ "reason": LIMIT_REACHED, "until": "2026-12-19T09:20:00Z" })).await;
        assert_eq!((&given["state"], &given["releasedCount"], &given["modelSource"]), (&json!("queued"), &json!(given_back), &json!("claude-login")), "{given}");
    }

    let claimed = runner.post("/api/m/e2e/jobs/claim", desktop()).await;
    let second = claimed["scenarios"]["files"][0]["path"].as_str().unwrap().to_string();
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
    assert_eq!(report_batch(&mut runner, id, &second, "Checkout opens", "passed").await.0, StatusCode::OK);
    assert_eq!(runner.send(Method::POST, &release, Some(json!({ "reason": LIMIT_REACHED }))).await.0, StatusCode::CONFLICT);
    let done = runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await;
    assert_eq!((&done["state"], &done["modelSource"]), (&json!("succeeded"), &json!("claude-login")), "{done}");

    // The tests on the organization's key are not given back: they are finished, with the reason.
    let org = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", desktop()).await["job"]["id"], org);
    assert_eq!(runner.send(Method::POST, &format!("/api/m/e2e/jobs/{org}/release"), Some(json!({ "reason": LIMIT_REACHED }))).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suite_with_a_model_of_its_own_keeps_the_jobs_source_for_its_next_batch() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    let run = explored(&mut dev, &mut runner).await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    let id = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1, 2], "modelSource": "claude-login", "onRunner": "darias-laptop" })).await["job"]["id"]
        .as_i64()
        .unwrap();

    let claimed = runner.post("/api/m/e2e/jobs/claim", desktop()).await;
    let file = claimed["scenarios"]["files"][0]["path"].as_str().unwrap().to_string();
    let told = runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT, "suiteModel": true })).await;
    // It keeps the source, which routes the next batch, but not the model, so its page shows the suite's own.
    assert_eq!((&told["modelSource"], &told["modelProvider"], &told["model"]), (&json!("claude-login"), &Value::Null, &Value::Null), "{told}");
    assert_eq!(report_batch(&mut runner, id, &file, "Cart quantities", "passed").await.0, StatusCode::OK);
    runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await;

    // Batch 2 goes to the subscription's app again, with no key.
    let claimed = runner.post("/api/m/e2e/jobs/claim", desktop()).await;
    assert_eq!((claimed["job"]["id"].as_i64(), claimed.get("model")), (Some(id), Some(&Value::Null)), "{claimed}");
    assert!(!claimed.to_string().contains(KEY));
}
