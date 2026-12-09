//! Findings of an exploration filed as issues (TEAM-28 follow-up, `docs/e2e-jobs.md` → "Exploring
//! the app"): the issue made from a finding is remembered with it and shown by the run instead of
//! "Create issue", and all the findings of an exploration become issues in one request.

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{member, person, person_in, project, test_app, test_app_also, Client};
use hub_app::db::query_one;
use hub_app::services::issues::{delete_issue, issue_id_by_key};
use hub_app::{Actor, ApiError, ApiResult, App, IssueDraft, IssueTicket, KeySource, Module, ModuleMeta, Tx};
use hub_core::{Id, ProjectRole, Role};
use rusqlite::Connection;
use serde_json::{json, Value};

/// An exploration of six findings, `finding-1` to `finding-6` (`explore_api.rs` reads it too).
const FINDINGS_REPORT: &str = include_str!("fixtures/report-explore-findings.json");

struct Hub {
    app: App,
    admin: Client,
    dev: Client,
    viewer: Client,
    /// The run of `FINDINGS_REPORT`.
    run_id: i64,
}

/// Project WEB with the exploration of `FINDINGS_REPORT` posted, an administrator, a member and a viewer.
async fn hub() -> Hub {
    hub_in(test_app()).await
}

async fn hub_in(app: App) -> Hub {
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    project(&app, &admin, "WEB", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);

    let (status, posted) = dev.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), FINDINGS_REPORT.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let run_id = posted["run"]["id"].as_i64().expect("a run");

    Hub { app, admin, dev, viewer, run_id }
}

/// What the dialog sends for a finding.
fn draft(finding: &str, summary: &str) -> Value {
    json!({ "finding": finding, "summary": summary, "description": format!("An exploration of the app found this defect.\n\n**Expected**\n\n{summary}") })
}

fn issue_count(app: &App) -> i64 {
    app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM issue", [], |row| row.get(0))?)).unwrap()
}

/// The summary, description and type name of an issue.
fn issue_row(app: &App, key: &str) -> (String, String, String) {
    app.read(|connection| {
        Ok(connection.query_row(
            "SELECT i.summary, i.description, t.name FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.key = ?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?)
    })
    .unwrap()
}

fn delete(app: &App, who: &Client, key: &str) {
    app.write(Actor::user(who.user.id), |tx| {
        let (id, _) = issue_id_by_key(tx, hub_app::services::orgs::FIRST_ORG, key)?.expect("the issue");
        delete_issue(tx, id).map(|_| ())
    })
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_filed_from_a_finding_is_remembered_with_it_and_shown_by_its_run_after_a_reload() {
    let Hub { app, dev, viewer, run_id, .. } = hub().await;
    let path = format!("/runs/{run_id}/finding-issues");
    assert_eq!(viewer.get(&format!("/runs/{run_id}")).await["findingIssues"], json!([]));

    let filed = dev.post(&path, json!({ "findings": [draft("finding-1", "Cart total does not update")] })).await;
    assert_eq!((filed["skipped"].clone(), filed["failed"].clone()), (json!([]), json!([])));
    let created = filed["created"][0].clone();
    let key = created["key"].as_str().expect("the issue made").to_string();
    assert_eq!((created["finding"].as_str(), created["summary"].as_str(), created["category"].as_str()), (Some("finding-1"), Some("Cart total does not update"), Some("todo")));
    let (summary, description, _) = issue_row(&app, &key);
    assert_eq!((summary.as_str(), description.starts_with("An exploration of the app found this defect.")), ("Cart total does not update", true));

    // Anyone who sees the project reads it with the run, as the report shows it in place of the button.
    let shown = viewer.get(&format!("/runs/{run_id}")).await["findingIssues"].clone();
    assert_eq!(shown, json!([created]));
    assert!(created["status"].as_str().is_some_and(|status| !status.is_empty()));

    // Asked again (another tab, a double click): the finding has its issue, and gets no other.
    let again = dev.post(&path, json!({ "findings": [draft("finding-1", "Cart total does not update")] })).await;
    assert_eq!((again["created"].clone(), again["skipped"].clone()), (json!([]), json!(["finding-1"])));
    assert_eq!(issue_count(&app), 1);

    // Open pages hear of it, so the run's page shows the issue without a reload.
    let told: Option<String> = app
        .read(|connection| query_one(connection, "SELECT payload FROM event WHERE kind = 'e2e.run' ORDER BY id DESC LIMIT 1", [], |row| row.get(0)))
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&told.expect("an event")).unwrap(), json!({ "runId": run_id, "finding": "finding-1" }));

    // A deleted issue takes the link with it: the finding can be filed again.
    delete(&app, &dev, &key);
    assert_eq!(viewer.get(&format!("/runs/{run_id}")).await["findingIssues"], json!([]));
    let refiled = dev.post(&path, json!({ "findings": [draft("finding-1", "Cart total does not update")] })).await;
    assert_ne!(refiled["created"][0]["key"].as_str(), Some(key.as_str()));
    assert_eq!(viewer.get(&format!("/runs/{run_id}")).await["findingIssues"].as_array().map(Vec::len), Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn all_findings_become_issues_at_once_and_those_that_have_one_are_skipped() {
    let Hub { app, dev, viewer, run_id, .. } = hub().await;
    let path = format!("/runs/{run_id}/finding-issues");
    dev.post(&path, json!({ "findings": [draft("finding-1", "Cart total does not update")] })).await;
    let bug_type = viewer.get("/projects/WEB").await["bugTypeId"].clone();
    let type_name: Option<String> = match bug_type.as_i64() {
        Some(id) => app.read(|connection| query_one(connection, "SELECT name FROM issue_type WHERE id = ?1", [id], |row| row.get(0))).unwrap(),
        None => None,
    };

    // Every finding, the one already filed among them and one asked for twice.
    let all: Vec<Value> = (1..=6).map(|n| draft(&format!("finding-{n}"), &format!("Finding {n}"))).chain([draft("finding-3", "Finding 3 again")]).collect();
    let mut request = json!({ "findings": all });
    if !bug_type.is_null() {
        request["typeId"] = bug_type.clone();
    }
    let filed = dev.post(&path, request).await;

    let made: Vec<(String, String)> =
        filed["created"].as_array().unwrap().iter().map(|issue| (issue["finding"].as_str().unwrap().to_string(), issue["summary"].as_str().unwrap().to_string())).collect();
    assert_eq!(made, (2..=6).map(|n| (format!("finding-{n}"), format!("Finding {n}"))).collect::<Vec<_>>());
    assert_eq!((filed["skipped"].clone(), filed["failed"].clone()), (json!(["finding-1", "finding-3"]), json!([])));
    assert_eq!(issue_count(&app), 6);

    // Each of the type asked for, and each linked to its finding.
    if let Some(type_name) = type_name {
        for issue in filed["created"].as_array().unwrap() {
            assert_eq!(issue_row(&app, issue["key"].as_str().unwrap()).2, type_name);
        }
    }
    let shown: Vec<String> = viewer.get(&format!("/runs/{run_id}")).await["findingIssues"].as_array().unwrap().iter().map(|issue| issue["finding"].as_str().unwrap().to_string()).collect();
    assert_eq!(shown, (1..=6).map(|n| format!("finding-{n}")).collect::<Vec<_>>());

    // Nothing is left to file: asked again, every finding is skipped.
    let again = dev.post(&path, json!({ "findings": (1..=6).map(|n| draft(&format!("finding-{n}"), "x")).collect::<Vec<_>>() })).await;
    assert_eq!((again["created"].clone(), again["skipped"].as_array().map(Vec::len)), (json!([]), Some(6)));
}

#[tokio::test(flavor = "multi_thread")]
async fn findings_are_filed_by_those_who_may_edit_the_project_and_only_findings_the_run_has() {
    let Hub { app, admin, dev, viewer, run_id } = hub().await;
    let path = format!("/runs/{run_id}/finding-issues");
    let one = json!({ "findings": [draft("finding-1", "Cart total does not update")] });

    // A viewer sees the run but files nothing; another organization does not see it at all.
    assert_eq!(viewer.refused(Method::POST, &path, Some(one.clone())).await.0, StatusCode::FORBIDDEN);
    app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);
    assert_eq!(olga.refused(Method::POST, &path, Some(one.clone())).await.0, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::GET, &format!("/runs/{run_id}"), None).await.0, StatusCode::NOT_FOUND);

    // A finding the run does not have, none at all, one without a summary, a type of another project.
    let refusals = [
        (json!({ "findings": [draft("finding-9", "Made up")] }), "This run has no finding finding-9"),
        (json!({ "findings": [] }), "Pick at least one finding to file"),
        (json!({ "findings": [draft("finding-1", "  ")] }), "Every finding needs a summary"),
    ];
    for (body, message) in refusals {
        assert_eq!(dev.refused(Method::POST, &path, Some(body)).await, (StatusCode::BAD_REQUEST, message.to_string()));
    }
    project(&app, &admin, "OPS", false);
    let foreign_type: i64 = app
        .read(|connection| Ok(connection.query_row("SELECT t.id FROM issue_type t JOIN project p ON p.id = t.project_id WHERE p.key = 'OPS' LIMIT 1", [], |row| row.get(0))?))
        .unwrap();
    let (status, message) = dev.refused(Method::POST, &path, Some(json!({ "typeId": foreign_type, "findings": [draft("finding-1", "x")] }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "That issue type does not belong to this project"));
    let too_many: Vec<Value> = (0..=hub_mod_e2e::findings::MAX_FINDINGS).map(|_| draft("finding-1", "x")).collect();
    assert_eq!(dev.refused(Method::POST, &path, Some(json!({ "findings": too_many }))).await.0, StatusCode::BAD_REQUEST);

    // A run of the suite has no findings to file.
    let suite = r#"{"schemaVersion":"report-1","run":{"id":"suite-1","status":"passed","startedAt":"2026-12-08T09:00:00.000Z","serialGroups":[],"errors":[],
        "results":[{"id":"fedcba9876543210fedcba9876543210","titlePath":["the cart adds a product"],"file":"tests/cart.e2e.ts","targetId":"web","status":"passed","attempts":[]}]}}"#;
    let (_, posted) = dev.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), suite.as_bytes().to_vec()).await;
    let (status, message) = dev.refused(Method::POST, &format!("/runs/{}/finding-issues", posted["run"]["id"]), Some(one)).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "This run has no findings to file"));

    // While the organization is to be deleted (TEAM-63), nothing is filed, as no write is.
    app.db
        .write(|tx| Ok(tx.execute("UPDATE organization SET deletion_requested_at = '2026-01-01T00:00:00.000Z', delete_after = '2026-01-08T00:00:00.000Z' WHERE id = 1", [])?))
        .unwrap();
    let (status, answer) = dev.send(Method::POST, &path, Some(json!({ "findings": [draft("finding-1", "Cart total does not update")] }))).await;
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::LOCKED, Some("org_frozen")), "{answer}");

    assert_eq!(issue_count(&app), 0, "nothing refused made an issue");
}

/// Plays the part of the Jira module: the keys of project WEB come from it, so an issue of WEB is
/// created there before it is here. The first creation waits for a second one to start, a second
/// at most, so that a second request filing the same finding has its chance to get there too.
struct Tracker {
    calls: AtomicI64,
    created: Mutex<Vec<Value>>,
    abandoned: Mutex<Vec<i64>>,
    /// Told of each creation as it starts.
    started: Mutex<mpsc::Sender<()>>,
    second: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
}

impl Module for Tracker {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "tracker", name: "Tracker", description: "", version: "1", depends_on: &[], default_enabled: true }
    }

    fn key_source(&self) -> Option<&dyn KeySource> {
        Some(self)
    }
}

impl KeySource for Tracker {
    fn gives_keys(&self, connection: &Connection, project_id: Id) -> ApiResult<bool> {
        Ok(connection.query_row("SELECT key FROM project WHERE id = ?1", [project_id], |row| row.get::<_, String>(0))? == "WEB")
    }

    fn draft(&self, connection: &Connection, issue_id: Id) -> ApiResult<Value> {
        Ok(json!({ "summary": connection.query_row("SELECT summary FROM issue WHERE id = ?1", [issue_id], |row| row.get::<_, String>(0))? }))
    }

    fn create(&self, _app: &App, _actor: &Actor, drafts: &[IssueDraft]) -> ApiResult<Vec<IssueTicket>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.started.lock().unwrap().send(());

        if call == 0 {
            let _ = self.second.1.lock().unwrap().recv_timeout(Duration::from_secs(1));
        } else {
            let _ = self.second.0.lock().unwrap().send(());
        }

        let mut created = self.created.lock().unwrap();
        let tickets = drafts.iter().map(|draft| {
            created.push(draft.body.clone());

            IssueTicket { number: 100 + created.len() as i64, data: Value::Null }
        });

        Ok(tickets.collect())
    }

    fn settle(&self, _tx: &Tx, _issue_id: Id, _ticket: &IssueTicket) -> ApiResult<()> {
        Ok(())
    }

    fn abandon(&self, _app: &App, tickets: &[IssueTicket], error: ApiError) -> ApiError {
        self.abandoned.lock().unwrap().extend(tickets.iter().map(|ticket| ticket.number));

        error
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_requests_filing_one_finding_at_once_where_another_system_gives_the_keys_make_one_issue_there() {
    let (started, starts) = mpsc::channel();
    let second = mpsc::channel();
    let tracker = Arc::new(Tracker {
        calls: AtomicI64::new(0),
        created: Mutex::new(Vec::new()),
        abandoned: Mutex::new(Vec::new()),
        started: Mutex::new(started),
        second: (Mutex::new(second.0), Mutex::new(second.1)),
    });
    let Hub { app, admin, dev, run_id, .. } = hub_in(test_app_also(tracker.clone())).await;
    let path = format!("/runs/{run_id}/finding-issues");
    let one = json!({ "findings": [draft("finding-1", "Cart total does not update")] });

    // Two people at once (or the single dialog and the bulk one): the first has the issue made in
    // the other system, and not yet linked here, when the second asks.
    let first = tokio::spawn({
        let (path, one) = (path.clone(), one.clone());
        async move { dev.post(&path, one).await }
    });
    tokio::task::spawn_blocking(move || starts.recv_timeout(Duration::from_secs(30)).expect("the first request reaches the other system")).await.unwrap();
    let second = admin.post(&path, one).await;
    let first = first.await.unwrap();

    assert_eq!(tracker.created.lock().unwrap().len(), 1, "the other system was asked for one issue");
    assert_eq!(*tracker.abandoned.lock().unwrap(), Vec::<i64>::new());
    assert_eq!((first["created"].as_array().map(Vec::len), first["failed"].clone()), (Some(1), json!([])), "{first}");
    assert_eq!((second["created"].clone(), second["skipped"].clone(), second["failed"].clone()), (json!([]), json!(["finding-1"]), json!([])), "{second}");
    assert_eq!(issue_count(&app), 1);
}
