//! The automation rules in the whole server: switched on over HTTP and carried out by their own
//! worker, and beside the Jira module, whose changes they leave alone and which hears of theirs.

mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::{other_org, test_app, Client};
use hub_app::services::history::FieldChange;
use hub_app::services::issues::{import_change, import_comment, import_issue, ImportedIssue};
use hub_app::{Actor, App};
use hub_mod_automation::engine::run_due;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

async fn server() -> (App, Client) {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;

    (app, admin)
}

/// With the module switched on. That starts its worker, which is stopped again: these tests carry the
/// rules out themselves (`run_due`), at a moment they choose.
async fn switched_on() -> (App, Client) {
    let (app, mut admin) = server().await;
    admin.put("/api/admin/modules/automation", json!({ "enabled": true })).await;
    app.stop_modules(Duration::from_secs(10));

    (app, admin)
}

fn welcome(kind: &str) -> Value {
    json!({ "name": "Welcome", "trigger": { "kind": kind }, "actions": [{ "kind": "setPriority", "priority": 1 }, { "kind": "addComment", "body": "Welcome" }] })
}

/// Until the module has its screen it is off, routes and all, unless somebody switches it on.
#[tokio::test(flavor = "multi_thread")]
async fn the_module_is_off_until_switched_on_and_then_its_worker_acts() {
    let (app, mut admin) = server().await;
    app.start_modules();
    assert_eq!(admin.refused(Method::GET, "/api/m/automation/projects/WEB/rules", None).await, StatusCode::NOT_FOUND);

    admin.put("/api/admin/modules/automation", json!({ "enabled": true })).await;
    admin.post("/api/m/automation/projects/WEB/rules", welcome("issueCreated")).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;

    // Woken by the event: well before the look the worker takes each minute.
    let deadline = Instant::now() + Duration::from_secs(20);
    while count(&app, "SELECT count(*) FROM automation_run") == 0 {
        assert!(Instant::now() < deadline, "the worker did not act");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    app.stop_modules(Duration::from_secs(10));

    let issue = admin.get("/api/issues/WEB-1").await;
    assert_eq!((&issue["priority"], issue["comments"].as_array().map(Vec::len)), (&json!(1), Some(1)), "{issue}");

    // Stopped, it acts on nothing more; what came meanwhile is for the next start.
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Later" })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM automation_run"), 1);
    run_due(&app).expect("the rules run");
    assert_eq!(count(&app, "SELECT count(*) FROM automation_run"), 2);
}

/// Project WEB with a copy in Jira that TeamHub's changes are sent to.
fn in_jira(app: &App) -> i64 {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO jira_project (project_id, remote_key, base_url, write_back) SELECT id, 'WEB', 'https://acme.atlassian.net', 1 FROM project WHERE key = 'WEB'",
                [],
            )?;
            Ok(())
        })
        .expect("a project in Jira");

    count(app, "SELECT id FROM project WHERE key = 'WEB'")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_automatic_change_goes_to_jira_like_any_other() {
    let (app, mut admin) = switched_on().await;
    admin.post("/api/m/automation/projects/WEB/rules", welcome("issueCreated")).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    in_jira(&app);
    assert_eq!(count(&app, "SELECT count(*) FROM jira_dirty"), 0);

    run_due(&app).expect("the rules run");

    assert_eq!(count(&app, "SELECT count(*) FROM automation_run WHERE state = 'done'"), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.key = 'WEB-1'"), 1);
}

/// What the Jira module writes when it reads an issue: the issue, its history and its comments.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_came_from_jira_sets_off_no_rule() {
    let (app, mut admin) = switched_on().await;
    let web = in_jira(&app);
    let kinds = ["issueCreated", "commentAdded"].map(|kind| json!({ "kind": kind }));
    let changes = [json!({ "kind": "statusChanged", "to": null }), json!({ "kind": "fieldChanged", "fields": ["summary", "priority"] })];

    for trigger in kinds.into_iter().chain(changes) {
        let rule = json!({ "name": "Rule", "trigger": trigger, "actions": [{ "kind": "addLabels", "labels": ["seen"] }] });
        admin.post("/api/m/automation/projects/WEB/rules", rule).await;
    }

    let status = |category: &str| count(&app, &format!("SELECT min(id) FROM status WHERE project_id = {web} AND category = '{category}'"));
    let at = "2026-12-01T10:00:00.000Z".to_string();
    let read = |status_id: i64, summary: &str| {
        let issue = ImportedIssue {
            project_id: web,
            number: 7,
            type_id: count(&app, &format!("SELECT min(id) FROM issue_type WHERE project_id = {web} AND level = 'standard'")),
            status_id,
            priority: 2,
            summary: summary.to_string(),
            created_at: at.clone(),
            updated_at: at.clone(),
            status_since: at.clone(),
            ..Default::default()
        };

        app.write(Actor::system("Jira"), |tx| {
            let id = import_issue(tx, &issue)?;
            import_change(tx, id, &Actor::system("Jan"), &FieldChange::text("status", None, None), &at)?;
            import_comment(tx, id, &Actor::system("Jan"), "From Jira", &at, &at)?;

            tx.emit("jira.issue", Some(web), Some(id), json!({ "key": "WEB-7" }))
        })
        .expect("an import")
    };
    read(status("todo"), "Read for the first time");
    read(status("done"), "Read again");
    run_due(&app).expect("the rules run");

    assert_eq!(count(&app, "SELECT count(*) FROM automation_run"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM issue_label"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rules_of_two_companies_with_the_same_project_key_keep_apart() {
    let (app, mut first) = switched_on().await;
    let (mut second, _) = other_org(&app, &mut first, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "WEB", "name": "Other shop" })).await;
    let ours = first.post("/api/m/automation/projects/WEB/rules", welcome("issueCreated")).await["id"].clone();

    assert_eq!(second.get("/api/m/automation/projects/WEB/rules").await, json!([]));
    assert_eq!(second.refused(Method::GET, &format!("/api/m/automation/rules/{ours}/runs"), None).await, StatusCode::NOT_FOUND);
    assert_eq!(second.refused(Method::PATCH, &format!("/api/m/automation/rules/{ours}"), Some(json!({ "enabled": false }))).await, StatusCode::NOT_FOUND);
    assert_eq!(second.refused(Method::DELETE, &format!("/api/m/automation/rules/{ours}"), None).await, StatusCode::NOT_FOUND);

    first.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Ours" })).await;
    second.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Theirs" })).await;
    run_due(&app).expect("the rules run");

    assert_eq!(first.get("/api/issues/WEB-1").await["priority"], 1);
    assert_eq!(second.get("/api/issues/WEB-1").await["priority"], 3);

    // Switched off for one organization, over there nothing has changed.
    second.post("/api/m/automation/projects/WEB/rules", welcome("issueCreated")).await;
    first.put("/api/admin/orgs/1/modules/automation", json!({ "enabled": false })).await;
    first.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Ours again" })).await;
    second.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Theirs again" })).await;
    run_due(&app).expect("the rules run");

    assert_eq!(first.get("/api/issues/WEB-2").await["priority"], 3);
    assert_eq!(second.get("/api/issues/WEB-2").await["priority"], 1);
}
