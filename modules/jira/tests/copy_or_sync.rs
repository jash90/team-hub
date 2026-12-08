//! A Jira project is copied once and let go, or kept in sync (TEAM-65): what an import in mode
//! `copy` or `sync` leaves of the tie to Jira, and letting go of an existing tie.
mod common;

use std::collections::HashMap;

use axum::http::{Method, StatusCode};
use common::{connected, small, Setup};
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::{create_issue, update_issue};
use hub_app::{ApiResult, App};
use hub_core::{Id, IssuePatch, NewIssue};
use hub_mod_jira::push;
use serde_json::{json, Value};

/// Every table that ties a project or its issues to Jira, with the rows of project `WEB` in it.
const TIES: &[(&str, &str)] = &[
    ("jira_project", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_issue", "issue_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
    ("jira_item", "issue_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
    ("jira_dirty", "issue_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
    ("jira_conflict", "issue_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
    ("jira_pushed_change", "issue_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
    ("jira_link", "source_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%') OR target_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
    ("jira_sprint", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_version", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_component", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_pending", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_problem", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_creation", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_deleted", "project_id IN (SELECT id FROM project WHERE key = 'WEB')"),
    ("jira_local", "kind = 'issue' AND local_id IN (SELECT id FROM issue WHERE key LIKE 'WEB-%')"),
];

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

/// The tables that still tie project `WEB` to Jira, with how many rows each.
fn ties(app: &App) -> Vec<String> {
    TIES.iter()
        .filter_map(|(table, filter)| {
            let rows = count(app, &format!("SELECT count(*) FROM {table} WHERE {filter}"));

            (rows > 0).then(|| format!("{table}: {rows}"))
        })
        .collect()
}

fn id_of(app: &App, key: &str) -> Id {
    count(app, &format!("SELECT id FROM issue WHERE key = '{key}'"))
}

fn summary(app: &App, key: &str) -> String {
    text(app, &format!("SELECT summary FROM issue WHERE key = '{key}'")).unwrap_or_default()
}

fn titled(summary: &str) -> IssuePatch {
    IssuePatch { summary: Some(summary.to_string()), ..Default::default() }
}

fn change<T>(setup: &Setup, work: impl FnOnce(&hub_app::Tx) -> ApiResult<T>) -> T {
    setup.app.write(setup.admin.user.actor(), work).unwrap()
}

fn edit(setup: &Setup, key: &str, patch: &IssuePatch) {
    let id = id_of(&setup.app, key);

    change(setup, |tx| update_issue(tx, id, patch));
}

/// The changes Jira was asked for since the last call.
fn writes(setup: &Setup) -> Vec<String> {
    setup
        .fake
        .with(|upstream| std::mem::take(&mut upstream.writes))
        .into_iter()
        .map(|(call, _)| call)
        .filter(|call| !call.starts_with("GET") && !call.ends_with("search/jql"))
        .collect()
}

/// A round of the worker; `pulling` also brings Jira's changes. Returns the write-back error.
async fn round(app: &App, pulling: bool) -> Option<String> {
    let app = app.clone();

    tokio::task::spawn_blocking(move || {
        push::round(&app, &mut HashMap::new(), &|_| pulling).unwrap();
        text(&app, "SELECT write_back_error FROM jira_project")
    })
    .await
    .unwrap()
}

/// Every job of the organization has ended; the newest is returned.
async fn settled(setup: &Setup) -> Value {
    let jobs = setup.admin.get("/jira/jobs").await;

    setup.admin.finished(&jobs[0]).await
}

/// The small project imported in the default way: tied to Jira, nothing sent there.
async fn imported() -> Setup {
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    assert!(!ties(&setup.app).is_empty());

    setup
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_leaves_nothing_tied_to_jira_and_sends_nothing_after_a_local_edit() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    let job = setup.admin.import(json!({ "projectKey": "WEB", "mode": "copy" })).await;

    // The issues are here, with their keys, and nothing ties them to Jira any more.
    assert_eq!(job["report"]["created"], 7, "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM issue WHERE key LIKE 'WEB-%'"), 7);
    assert_eq!(ties(app), Vec::<String>::new());
    assert_eq!(setup.admin.get("/jira/write-back").await, json!([]));
    // The project is no longer listed as imported from Jira.
    let listed = setup.admin.get("/jira/projects").await;
    let web = listed.as_array().unwrap().iter().find(|project| project["key"] == "WEB").unwrap();
    assert_eq!((web["exists"].clone(), web["importedAt"].clone()), (json!(true), Value::Null));

    // A local edit goes nowhere, a change in Jira comes from nowhere, and a new issue needs no key from Jira.
    writes(&setup);
    edit(&setup, "WEB-2", &titled("Edited here"));
    setup.fake.with(|upstream| upstream.retitle("WEB-7", "acc-zofia", "From Jira"));
    assert_eq!(round(app, true).await, None);
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(summary(app, "WEB-7"), "Refunds");
    let (app_for_create, actor) = (app.clone(), setup.admin.user.actor());
    tokio::task::spawn_blocking(move || {
        app_for_create.write_creating(actor, |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields: titled("New") })
        })
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(summary(app, "WEB-10"), "New");
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(ties(app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_a_project_already_tied_to_jira_lets_go_of_it() {
    let setup = imported().await;

    setup.admin.import(json!({ "projectKey": "WEB", "mode": "copy" })).await;
    assert_eq!(ties(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_mode_an_import_stays_tied_to_jira_as_before() {
    let setup = imported().await;

    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_project WHERE write_back = 0"), 1);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_issue"), 7);
    assert_eq!(setup.admin.get("/jira/write-back").await[0]["on"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_sends_a_local_edit_and_takes_a_change_made_in_jira() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB", "mode": "sync" })).await;

    // Sending is on in the name of whoever asked, as soon as the import says it is done; the
    // whole project is then read once more, which says what both sides agree on.
    assert_eq!(count(app, "SELECT write_back FROM jira_project"), 1);
    assert_eq!(count(app, "SELECT write_back_by FROM jira_project"), setup.admin.user.id);
    let job = settled(&setup).await;
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM jira_job"), 2);
    assert_eq!(writes(&setup), Vec::<String>::new(), "importing sends nothing");

    edit(&setup, "WEB-7", &titled("Edited here"));
    assert_eq!(round(app, false).await, None);
    assert_eq!(writes(&setup).iter().filter(|call| call.starts_with("PUT")).count(), 1);
    assert_eq!(setup.fake.with(|upstream| upstream.issue("WEB-7").summary.clone()), "Edited here");

    setup.fake.with(|upstream| upstream.retitle("WEB-5", "acc-zofia", "From Jira"));
    assert_eq!(round(app, true).await, None);
    assert_eq!(summary(app, "WEB-5"), "From Jira");
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM jira_dirty"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_conflict"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_is_refused_for_jira_server() {
    let setup = connected(small(false)).await;

    let (status, message) = setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB", "mode": "sync" }))).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Changes can be sent to Jira Cloud only"));
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_job"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_refused_for_a_project_whose_changes_go_to_jira() {
    let setup = imported().await;

    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    settled(&setup).await;

    let (status, message) = setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB", "mode": "copy" }))).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Changes in this project go to Jira; switch that off first"));
    assert_eq!(count(&setup.app, "SELECT write_back FROM jira_project"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_lets_go_of_a_project_tied_to_jira() {
    let setup = imported().await;
    let issues = count(&setup.app, "SELECT count(*) FROM issue");

    assert_eq!(setup.admin.post("/jira/projects/WEB/release", json!({})).await, json!([]));
    assert_eq!(ties(&setup.app), Vec::<String>::new());
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue"), issues, "the issues stay");

    // Nothing is left to let go of.
    let (status, message) = setup.admin.refused(Method::POST, "/jira/projects/WEB/release", Some(json!({}))).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "This project is not tied to Jira"));
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_is_refused_while_changes_go_to_jira() {
    let setup = imported().await;

    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    settled(&setup).await;

    let before = ties(&setup.app);
    let (status, message) = setup.admin.refused(Method::POST, "/jira/projects/WEB/release", Some(json!({}))).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Changes in this project go to Jira; switch that off first"));
    assert_eq!(ties(&setup.app), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_is_refused_while_an_import_of_the_project_runs() {
    let setup = imported().await;
    let (admin, project) = (setup.admin.user.id, count(&setup.app, "SELECT id FROM project WHERE key = 'WEB'"));

    setup
        .app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO jira_job (kind, project_key, state, step, started_by, created_at, org_id, project_id)
                 VALUES ('api', 'WEB', 'running', 'issues', ?1, '2026-01-01T00:00:00.000Z', 1, ?2)",
                [admin, project],
            )?;
            Ok(())
        })
        .unwrap();

    let before = ties(&setup.app);
    let (status, message) = setup.admin.refused(Method::POST, "/jira/projects/WEB/release", Some(json!({}))).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "This project is being imported from Jira; wait until that is done or cancel it"));
    assert_eq!(ties(&setup.app), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn members_cannot_bring_a_project_from_jira_nor_let_go_of_one() {
    let setup = imported().await;
    let before = ties(&setup.app);

    for (method, path, body) in [
        (Method::GET, "/jira/projects", None),
        (Method::GET, "/jira/projects/WEB/preview", None),
        (Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB", "mode": "copy" }))),
        (Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB", "mode": "sync" }))),
        (Method::POST, "/jira/projects/WEB/release", Some(json!({}))),
    ] {
        let (status, message) = setup.member.refused(method.clone(), path, body).await;

        assert_eq!((status, message.as_str()), (StatusCode::FORBIDDEN, "Only an owner of the organization can do that"), "{method} {path}");
    }

    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_job"), 1);
    assert_eq!(ties(&setup.app), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organization_cannot_let_go_of_a_project() {
    let setup = imported().await;
    let other = common::other_company(&setup.app, "Olga Other");
    let before = ties(&setup.app);

    let (status, _) = other.refused(Method::POST, "/jira/projects/WEB/release", Some(json!({}))).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(ties(&setup.app), before);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_project"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_of_one_project_leaves_the_others_tied() {
    let setup = imported().await;
    // A second project, tied to Jira as if imported: one row of each kind is enough.
    let other: Id = change(&setup, |tx| {
        let project = hub_app::services::projects::create_project(
            tx,
            &setup.admin.user,
            &hub_app::services::projects::NewProject {
                key: "OPS".to_string(),
                name: "Operations".to_string(),
                description: String::new(),
                board_mode: Some(hub_core::BoardMode::Kanban),
                is_private: false,
                lead_id: None,
                template: None,
                language: None,
            },
        )?;
        tx.execute("INSERT INTO jira_project (project_id, remote_key) VALUES (?1, 'OPS')", [project.summary.id])?;

        Ok(project.summary.id)
    });

    setup.admin.post("/jira/projects/WEB/release", json!({})).await;

    let left: Vec<Id> = setup.app.read(|connection| query_all(connection, "SELECT project_id FROM jira_project", [], |row| row.get(0))).unwrap();
    assert_eq!(left, vec![other]);
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_after_sending_was_switched_off_leaves_nothing_of_it() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB", "mode": "sync" })).await;
    settled(&setup).await;
    // While it was on, what is only here was written down, and an edit waited to be sent.
    assert!(count(app, "SELECT count(*) FROM jira_local") > 0);
    edit(&setup, "WEB-7", &titled("Edited here"));
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;

    setup.admin.post("/jira/projects/WEB/release", json!({})).await;

    assert_eq!(ties(app), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM jira_local"), 0);
    assert_eq!(summary(app, "WEB-7"), "Edited here");
    writes(&setup);
    assert_eq!(round(app, true).await, None);
    assert_eq!(writes(&setup), Vec::<String>::new());
}
