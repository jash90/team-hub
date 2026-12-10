//! What the next exploration starts with (TEAM-29, `docs/e2e-jobs.md` → "What the next exploration
//! starts with"): the runner that claims an exploration is handed what earlier runs of the project
//! left, the titles of its library steps and its known findings, redacted, for the agent's
//! instructions; never another project's, and never in the goal. The job keeps it as handed and the
//! exploration's report shows it. Asked without it, or claimed by a runner that takes none, there is
//! none.

mod common;

use axum::http::{Method, StatusCode};
use common::{connect_repo, person, person_in, project, test_app, with_suite, Client};
use hub_app::App;
use hub_core::Role;
use hub_mod_e2e::brief::{FINDINGS_HEADING, INTRO, PATHS_HEADING};
use hub_mod_e2e::file_chooser::FILE_CHOOSER_HINT;
use serde_json::{json, Value};

/// An exploration of five steps and six findings, `finding-1` to `finding-6`.
const EXPLORATION: &str = include_str!("fixtures/report-explore-findings.json");
const APP_URL: &str = "http://127.0.0.1:4173/shop";
const GOAL: &str = "Explore the checkout and stop before paying";
const PASSWORD: &str = "Tajne-Haslo-42";
const ACCOUNT_PASSWORD: &str = "correct horse battery";
/// What a runner of today says it can do; `explore-brief`: it hands the agent the brief.
const TODAY: [&str; 4] = ["run", "explore", "org-model", "explore-brief"];
const BEFORE: [&str; 3] = ["run", "explore", "org-model"];

struct Hub {
    app: App,
    admin: Client,
    dev: Client,
    runner: Client,
}

/// Projects WEB and APP of one organization with an app to explore; WEB with a secret and a test
/// account; an administrator, a member and a runner's person.
async fn hub() -> Hub {
    let app = test_app();
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);

    for key in ["WEB", "APP"] {
        project(&app, &admin, key, false);
        connect_repo(&app, key, &format!("acme/{}", if key == "WEB" { "shop" } else { "app" }));
    }

    admin
        .put_json(
            "/projects/WEB/settings",
            json!({
                "repo": "acme/shop", "appUrl": APP_URL, "secrets": { "SHOP_PASSWORD": PASSWORD },
                "accounts": [{ "name": "owner", "login": "owner@example.com", "password": ACCOUNT_PASSWORD }],
            }),
        )
        .await;
    admin.put_json("/projects/APP/settings", json!({ "repo": "acme/app", "appUrl": APP_URL })).await;

    for key in ["WEB", "APP"] {
        with_suite(&app, key);
    }

    Hub { app, admin, dev, runner }
}

/// `EXPLORATION` as run `id` of the project at `path`, started at `started_at`, changed by `change`.
async fn exploration(who: &Client, path: &str, id: &str, started_at: &str, change: impl FnOnce(&mut Value)) -> i64 {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!(id);
    report["run"]["startedAt"] = json!(started_at);
    change(&mut report);
    let (status, posted) = who.send_raw(Method::POST, path, Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    posted["run"]["id"].as_i64().expect("a run")
}

fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Cloud runner", "kinds": kinds })
}

fn stored_brief(app: &App, job: i64) -> Option<String> {
    app.read(|connection| Ok(connection.query_row("SELECT brief FROM e2e_job WHERE id = ?1", [job], |row| row.get(0))?)).unwrap()
}

/// Queues an exploration of WEB with `extra` in its request; its id.
async fn explore(dev: &Client, extra: Value) -> i64 {
    let mut body = json!({ "kind": "explore", "goal": GOAL });
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());

    dev.post("/projects/WEB/jobs", body).await["id"].as_i64().expect("a job")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_exploration_starts_with_the_projects_library_steps_and_known_findings_redacted_and_the_report_shows_them() {
    let Hub { app, admin, dev, runner } = hub().await;

    // An older exploration of WEB, and a newer one that found the cart total again, with the
    // project's password in a finding's title and path.
    exploration(&dev, "/projects/WEB/runs", "older", "2026-12-08T09:00:00.000Z", |_| {}).await;
    exploration(&dev, "/projects/WEB/runs", "newer", "2026-12-09T09:00:00.000Z", |report| {
        report["run"]["explore"]["findings"] = json!([
            { "id": "f-1", "kind": "issue", "severity": 5, "title": format!("Sign-in refuses {PASSWORD}"), "path": format!("/login?p={PASSWORD}") },
            { "id": "f-2", "kind": "issue", "severity": 4, "title": "Cart total does not update", "path": "/cart" },
        ]);
    })
    .await;
    // Steps of WEB's library, beside the sign-in step its test account brings.
    dev.post("/projects/WEB/library/steps", json!({ "title": "Open the cart", "instruction": "Open /cart from the header" })).await;
    dev.post("/projects/WEB/library/steps", json!({ "title": "Apply a discount code", "instruction": "Type SAVE10 into the discount field" })).await;
    dev.post("/projects/WEB/library/steps", json!({ "title": "Pay at checkout", "instruction": "Pay with the test card" })).await;
    // Another project's steps and findings.
    dev.post("/projects/APP/library/steps", json!({ "title": "A step of another project", "instruction": "Somewhere else" })).await;
    exploration(&dev, "/projects/APP/runs", "app-run", "2026-12-09T10:00:00.000Z", |report| {
        report["run"]["explore"]["findings"] = json!([{ "id": "a-1", "kind": "issue", "title": "A finding of another project", "path": "/app" }]);
    })
    .await;
    // Another organization's project of the same key.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);
    project(&app, &olga, "WEB", false);
    exploration(&olga, "/projects/WEB/runs", "olga-run", "2026-12-09T11:00:00.000Z", |report| {
        report["run"]["explore"]["findings"] = json!([{ "id": "o-1", "kind": "issue", "title": "A finding of another organization", "path": "/olga" }]);
    })
    .await;
    olga.post("/projects/WEB/library/steps", json!({ "title": "A step of another organization", "instruction": "Elsewhere" })).await;
    // "Apply a discount code", the middle one written, is changed last: it comes first, then the
    // other two, which share a date, the later written first. Neither the order written nor its
    // reverse gives that. All are dated back, so that the change is the newest whatever the
    // clock's resolution.
    let discount: i64 = app.read(|connection| Ok(connection.query_row("SELECT id FROM e2e_library_step WHERE title = 'Apply a discount code'", [], |row| row.get(0))?)).unwrap();
    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_library_step SET updated_at = '2026-12-01T09:00:00.000Z' WHERE kind = 'act'", [])?)).unwrap();
    dev.put_json(&format!("/library/steps/{discount}"), json!({ "title": "Apply a discount code", "instruction": "Type SAVE10 into the discount field, then press Apply" })).await;

    let id = explore(&dev, json!({})).await;
    // Nothing is made before a runner claims it.
    assert_eq!(stored_brief(&app, id), None);

    let claimed = runner.post("/jobs/claim", claim("explorer", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    let brief = claimed["brief"].as_str().expect("a brief").to_string();

    assert!(brief.starts_with(INTRO), "{brief}");
    // The known paths: the project's library steps, the most recently changed first; not the
    // built-in login and upload steps, which no run learned.
    let paths = brief.split(PATHS_HEADING).nth(1).expect("the paths").split(FINDINGS_HEADING).next().unwrap();
    let titles: Vec<&str> = paths.lines().filter_map(|line| line.strip_prefix("- ")).collect();
    let built_in: Vec<String> = admin.get("/projects/WEB/library/steps").await["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|step| step["kind"] != "act")
        .map(|step| step["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(built_in.len(), 2, "the library has its login and upload steps");
    assert_eq!(titles, ["Apply a discount code", "Pay at checkout", "Open the cart"], "{brief}");
    // The known findings: the newest exploration's first, each once, with where it was found.
    let findings: Vec<&str> = brief.split(FINDINGS_HEADING).nth(1).expect("the findings").lines().filter_map(|line| line.strip_prefix("- ")).collect();
    assert_eq!(
        findings,
        [
            "Sign-in refuses {{SHOP_PASSWORD}} (at /login?p={{SHOP_PASSWORD}})",
            "Cart total does not update (at /cart)",
            "A valid discount code is refused (at /cart)",
            "Shipping cost appears only after a reload (at /checkout/shipping)",
            "The quantity field accepts letters",
            "Cart badge overlaps the logo (at /cart)",
            "The payment page title is lower case (at /checkout/payment)",
        ],
        "{brief}"
    );
    // Never a secret's value, nor what another project or organization knows.
    assert!(!brief.to_lowercase().contains(&PASSWORD.to_lowercase()) && !brief.contains(ACCOUNT_PASSWORD), "{brief}");
    assert!(!brief.contains("another project") && !brief.contains("another organization"), "{brief}");
    // The goal stays the person's: the hint about the file chooser after it, and nothing of the brief.
    assert_eq!(claimed["job"]["goal"].as_str(), Some(format!("{GOAL}\n\n{FILE_CHOOSER_HINT}").as_str()));
    assert!(!claimed["job"].to_string().contains("Known findings"), "{}", claimed["job"]);
    // Kept with the job as handed, and in no answer about the job.
    assert_eq!(stored_brief(&app, id).as_deref(), Some(brief.as_str()));
    assert!(!dev.get(&format!("/jobs/{id}")).await.to_string().contains("Known findings"));
    assert!(!dev.get("/projects/WEB/jobs").await.to_string().contains("Known findings"));

    // The exploration's report shows it, to anyone who sees the project.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    let run = exploration(&runner, &format!("/projects/WEB/runs?job={id}"), "briefed", "2026-12-10T09:00:00.000Z", |_| {}).await;
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");
    assert_eq!(dev.get(&format!("/runs/{run}")).await["brief"].as_str(), Some(brief.as_str()));
    // A run posted without a job was handed nothing.
    let posted = exploration(&dev, "/projects/WEB/runs", "no-job", "2026-12-10T10:00:00.000Z", |_| {}).await;
    assert_eq!(dev.get(&format!("/runs/{posted}")).await["brief"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_brief_the_suites_agent_explored_without_is_not_kept_for_the_report() {
    let Hub { app, dev, runner, .. } = hub().await;
    exploration(&dev, "/projects/WEB/runs", "known", "2026-12-08T09:00:00.000Z", |_| {}).await;

    let id = explore(&dev, json!({})).await;
    let claimed = runner.post("/jobs/claim", claim("explorer", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    assert!(claimed["brief"].as_str().is_some(), "{claimed}");
    assert!(stored_brief(&app, id).is_some());

    // The suite's default agent has an executor of its own, which takes no instructions: the
    // runner says the agent explored without the brief.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    runner.patch(&format!("/jobs/{id}"), json!({ "step": "uploading", "briefDropped": true })).await;
    assert_eq!(stored_brief(&app, id), None);

    let run = exploration(&runner, &format!("/projects/WEB/runs?job={id}"), "unbriefed", "2026-12-10T09:00:00.000Z", |_| {}).await;
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");
    assert_eq!(dev.get(&format!("/runs/{run}")).await["brief"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn asked_without_it_or_claimed_by_an_older_runner_an_exploration_has_no_brief_and_still_runs() {
    let Hub { app, dev, runner, .. } = hub().await;
    exploration(&dev, "/projects/WEB/runs", "known", "2026-12-08T09:00:00.000Z", |_| {}).await;

    // "Bez wiedzy z poprzednich przebiegów".
    let without = explore(&dev, json!({ "withoutBrief": true })).await;
    let claimed = runner.post("/jobs/claim", claim("explorer", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(without));
    assert!(claimed.get("brief").is_none(), "{claimed}");
    assert_eq!(stored_brief(&app, without), None);

    // A runner from before TEAM-29 still explores, and the job keeps no brief it never handed on.
    let older = explore(&dev, json!({})).await;
    let claimed = runner.post("/jobs/claim", claim("older", &BEFORE)).await;
    assert_eq!(claimed["job"]["id"], json!(older));
    assert!(claimed.get("brief").is_none(), "{claimed}");
    assert_eq!(stored_brief(&app, older), None);

    // Only an exploration takes it: a run of the suite asked "without" is a run like any other.
    let run = dev.post("/projects/WEB/jobs", json!({ "withoutBrief": true })).await;
    let flag: bool = app.read(|connection| Ok(connection.query_row("SELECT without_brief FROM e2e_job WHERE id = ?1", [run["id"].as_i64().unwrap()], |row| row.get(0))?)).unwrap();
    assert!(!flag);
    let claimed = runner.post("/jobs/claim", claim("explorer", &TODAY)).await;
    assert_eq!((claimed["job"]["id"].clone(), claimed.get("brief")), (run["id"].clone(), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_nothing_is_known_of_yet_hands_no_brief_and_a_new_claim_makes_it_anew() {
    let Hub { app, admin, dev, runner } = hub().await;
    // APP has no test account, hence no sign-in step, no steps and no explorations.
    let first = dev.post("/projects/APP/jobs", json!({ "kind": "explore", "goal": GOAL })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/jobs/claim", claim("explorer", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(first));
    assert!(claimed.get("brief").is_none(), "{claimed}");

    // Once there is something to know, a claim of the same job after its runner went quiet makes it
    // anew, with the project as it is then.
    dev.post("/projects/APP/library/steps", json!({ "title": "Open the dashboard", "instruction": "Open /dashboard" })).await;
    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_job SET state = 'queued', runner_id = NULL WHERE id = ?1", [first])?)).unwrap();
    let again = runner.post("/jobs/claim", claim("explorer", &TODAY)).await;
    assert_eq!(again["job"]["id"], json!(first));
    assert!(again["brief"].as_str().is_some_and(|brief| brief.contains("- Open the dashboard")), "{again}");
    assert_eq!(stored_brief(&app, first), again["brief"].as_str().map(str::to_string));
    let _ = admin;
}

/// Made in the claim's write transaction, the brief reads each record's `$.findings` alone
/// (TEAM-101): never the rest of a record, which holds up to 2 MB of steps and summaries.
#[tokio::test(flavor = "multi_thread")]
async fn the_brief_reads_only_the_findings_of_each_record() {
    let Hub { app, dev, .. } = hub().await;
    let run = exploration(&dev, "/projects/WEB/runs", "deep", "2026-12-08T10:00:00.000Z", |_| {}).await;
    let marker = "only-in-a-step-summary";
    // Steps nested deeper than a whole record could be read as JSON in the server (128 levels):
    // only SQLite, reading the findings out of it, goes through them.
    app.db
        .write(|tx| {
            let record: String = tx.query_row("SELECT explore FROM e2e_run WHERE id = ?1", [run], |row| row.get(0))?;
            let mut record: Value = serde_json::from_str(&record).unwrap();
            let mut deep = json!({ "summary": marker });
            for _ in 0..200 {
                deep = json!([deep]);
            }
            record["steps"] = deep;
            tx.execute("UPDATE e2e_run SET explore = ?1 WHERE id = ?2", (record.to_string(), run))?;
            Ok(())
        })
        .unwrap();
    let project_id: i64 = app.read(|connection| Ok(connection.query_row("SELECT project_id FROM e2e_run WHERE id = ?1", [run], |row| row.get(0))?)).unwrap();

    let findings = app.read(|connection| hub_mod_e2e::brief::recent_findings(connection, project_id)).unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].as_array().map(Vec::len), Some(6), "{findings:?}");
    assert!(!findings[0].to_string().contains(marker), "{findings:?}");

    let brief = app.read(|connection| hub_mod_e2e::brief::for_project(&app, connection, project_id)).unwrap().expect("a brief");
    assert!(brief.contains("- Cart total does not update (at /cart)"), "{brief}");
    assert!(!brief.contains(marker), "{brief}");
}
