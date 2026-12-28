//! A Jira project is copied once and let go, or kept in sync (TEAM-65): what an import in mode
//! `copy` or `sync` leaves of the tie to Jira, and letting go of an existing tie.
mod common;

use std::collections::HashMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{connected, small, Setup, CLOUD_ID, SITE};
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::issues::{create_issue, update_issue};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::{ApiResult, App};
use hub_core::{Id, IssuePatch, NewIssue, Role};
use hub_mod_jira::types::JiraImportMode;
use hub_mod_jira::{link, push};
use serde_json::{json, Value};

/// Every table that ties a project or its issues to Jira, with the rows of one project in it:
/// `PROJECT` stands for the project, `ISSUES` for its issues.
const TIES: &[(&str, &str)] = &[
    ("jira_project", "project_id IN PROJECT"),
    ("jira_issue", "issue_id IN ISSUES"),
    ("jira_item", "issue_id IN ISSUES"),
    ("jira_dirty", "issue_id IN ISSUES"),
    ("jira_conflict", "issue_id IN ISSUES"),
    ("jira_pushed_change", "issue_id IN ISSUES"),
    ("jira_link", "source_id IN ISSUES OR target_id IN ISSUES"),
    ("jira_sprint", "project_id IN PROJECT"),
    ("jira_version", "project_id IN PROJECT"),
    ("jira_component", "project_id IN PROJECT"),
    ("jira_pending", "project_id IN PROJECT"),
    ("jira_problem", "project_id IN PROJECT"),
    ("jira_creation", "project_id IN PROJECT"),
    ("jira_deleted", "project_id IN PROJECT"),
    ("jira_local", "kind = 'issue' AND local_id IN ISSUES"),
    ("jira_local", "kind = 'comment' AND local_id IN (SELECT id FROM comment WHERE issue_id IN ISSUES)"),
    ("jira_local", "kind = 'sprint' AND local_id IN (SELECT id FROM sprint WHERE project_id IN PROJECT)"),
    ("jira_local", "kind = 'version' AND local_id IN (SELECT id FROM version WHERE project_id IN PROJECT)"),
    ("jira_local", "kind = 'component' AND local_id IN (SELECT id FROM component WHERE project_id IN PROJECT)"),
];

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

/// The tables that still tie project `key` of the first organization to Jira, with how many rows each.
fn ties_of(app: &App, key: &str) -> Vec<String> {
    let project = format!("(SELECT id FROM project WHERE key = '{key}' AND org_id = 1)");
    let issues = format!("(SELECT id FROM issue WHERE project_id IN {project})");

    TIES.iter()
        .filter_map(|(table, filter)| {
            let filter = filter.replace("ISSUES", &issues).replace("PROJECT", &project);
            let rows = count(app, &format!("SELECT count(*) FROM {table} WHERE {filter}"));

            (rows > 0).then(|| format!("{table} {filter}: {rows}"))
        })
        .collect()
}

fn ties(app: &App) -> Vec<String> {
    ties_of(app, "WEB")
}

/// The entries of the first organization's audit log (TEAM-63) about its Jira settings in project `WEB`.
fn jira_log(app: &App) -> Vec<Value> {
    app.read(|connection| {
        query_all(
            connection,
            "SELECT json_object('kind', kind, 'actorId', actor_id, 'target', target_type || '/' || target_label, 'project', project, 'detail', json(detail))
             FROM org_audit WHERE org_id = ?1 AND project = 'WEB' AND target_label = 'jira' ORDER BY id",
            [FIRST_ORG],
            |row| row.get::<_, String>(0),
        )
    })
    .unwrap()
    .into_iter()
    .map(|text| serde_json::from_str(&text).unwrap())
    .collect()
}

/// The entry that says the administrator let go of the tie of `WEB` to the project `WEB` in Jira.
fn let_go_entry(setup: &Setup) -> Value {
    json!({
        "kind": "settings.changed",
        "actorId": setup.admin.user.id,
        "target": "settings/jira",
        "project": "WEB",
        "detail": { "changes": { "jiraProject": { "from": "WEB", "to": null } } },
    })
}

/// Runs `statement` with `id` as its one parameter.
fn sql(setup: &Setup, statement: &str, id: Id) {
    setup.app.db.write(|tx| Ok(tx.execute(statement, [id])?)).unwrap();
}

/// Adds a row to every table of `TIES` for project `key` and its first issue, as if all that ties
/// a project to Jira had happened to it, and checks that none is left empty.
fn tie_everything(setup: &Setup, key: &str) {
    setup
        .app
        .db
        .write(|tx| {
            let (project, issue): (Id, Id) = tx.query_row(
                "SELECT p.id, min(i.id) FROM project p JOIN issue i ON i.project_id = p.id WHERE p.key = ?1 AND p.org_id = 1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let at = "2026-01-01T00:00:00.000Z";
            let remote = format!("{key}-99999");
            // Says which statement failed, which the error of the application would not.
            let run = |statement: &str, params: &[&dyn rusqlite::ToSql]| {
                tx.execute(statement, params).unwrap_or_else(|error| panic!("{statement}: {error}"));
                tx.last_insert_rowid()
            };

            let comment = run("INSERT INTO comment (issue_id, body, created_at, updated_at) VALUES (?1, 'Tied', ?2, ?2)", &[&issue, &at]);
            let sprint = run("INSERT INTO sprint (project_id, name) VALUES (?1, 'Tied')", &[&project]);
            let version = run("INSERT INTO version (project_id, name) VALUES (?1, 'Tied')", &[&project]);
            let component = run("INSERT INTO component (project_id, name) VALUES (?1, 'Tied')", &[&project]);

            run("INSERT OR IGNORE INTO jira_project (project_id, remote_key) VALUES (?1, ?2)", &[&project, &key]);
            run("INSERT OR IGNORE INTO jira_issue (issue_id, remote_id, remote_key, imported_at) VALUES (?1, ?2, ?2, ?3)", &[&issue, &remote, &at]);
            run("INSERT INTO jira_item (issue_id, kind, remote_id, local_id) VALUES (?1, 'comment', 'tied', ?2)", &[&issue, &comment]);
            run("INSERT OR IGNORE INTO jira_dirty (issue_id, since) VALUES (?1, ?2)", &[&issue, &at]);
            run("INSERT INTO jira_conflict (issue_id, field, local, remote, since) VALUES (?1, 'tied', '', '', ?2)", &[&issue, &at]);
            run("INSERT INTO jira_pushed_change (issue_id, history_id) VALUES (?1, 999999)", &[&issue]);
            run("INSERT INTO jira_link (source_id, target_id, type) VALUES (?1, ?1, 'tied')", &[&issue]);
            run("INSERT INTO jira_sprint (project_id, remote_id, sprint_id) VALUES (?1, 'tied', ?2)", &[&project, &sprint]);
            run("INSERT INTO jira_version (project_id, remote_id, version_id, snapshot) VALUES (?1, 'tied', ?2, '')", &[&project, &version]);
            run("INSERT INTO jira_component (project_id, remote_id, component_id, snapshot) VALUES (?1, 'tied', ?2, '')", &[&project, &component]);
            run("INSERT INTO jira_pending (project_id, remote_key, reason, since) VALUES (?1, ?2, 'tied', ?3)", &[&project, &remote, &at]);
            run("INSERT INTO jira_problem (project_id, issue_id, subject, reason, since) VALUES (?1, ?2, 'tied', 'tied', ?3)", &[&project, &issue, &at]);
            run("INSERT INTO jira_creation (reference, project_id, created_at) VALUES (?1, ?2, ?3)", &[&remote, &project, &at]);
            run("INSERT INTO jira_deleted (project_id, remote_key) VALUES (?1, ?2)", &[&project, &remote]);
            for (kind, id) in [("issue", issue), ("comment", comment), ("sprint", sprint), ("version", version), ("component", component)] {
                run("INSERT OR IGNORE INTO jira_local (kind, local_id) VALUES (?1, ?2)", &[&kind, &id]);
            }

            Ok(())
        })
        .unwrap();

    let tied = ties_of(&setup.app, key);
    assert_eq!(tied.len(), TIES.len(), "{tied:#?}");
}

/// An import job of project `WEB` whose reading is done, about to be ended with `link::finish`.
fn read_through(setup: &Setup) -> Id {
    setup
        .app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO jira_job (kind, project_key, state, step, started_by, created_at, org_id, project_id)
                 VALUES ('api', 'WEB', 'running', 'issues', ?1, '2026-01-01T00:00:00.000Z', 1, (SELECT id FROM project WHERE key = 'WEB'))",
                [setup.admin.user.id],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .unwrap()
}

/// Ends job `job` the way `mode` asks, as the import asked for by the administrator does.
async fn finish(setup: &Setup, job: Id, mode: JiraImportMode) -> Result<(), String> {
    let (app, requester) = (setup.app.clone(), setup.admin.user.clone());

    tokio::task::spawn_blocking(move || link::finish(&app, job, &requester, mode).map_err(|error| error.message)).await.unwrap()
}

/// Runs `statements` as they are.
fn batch(setup: &Setup, statements: &str) {
    setup.app.db.write(|tx| Ok(tx.execute_batch(statements)?)).unwrap();
}

/// Has `work` (SQL) done once the import has read everything, before it ends.
fn before_the_end(setup: &Setup, work: &str) {
    batch(setup, &format!("CREATE TRIGGER before_the_end AFTER UPDATE ON jira_job WHEN NEW.step = 'relations' AND OLD.step != 'relations' BEGIN {work}; END"));
}

/// Waits for job `job` to end, and says how: read from the database, as whoever started it may
/// no longer be allowed to ask.
async fn ended(app: &App, job: Id) -> (String, Option<String>) {
    for _ in 0..3000 {
        let state = state(app, job);

        if !matches!(state.as_str(), "queued" | "running") {
            return (state, text(app, &format!("SELECT error FROM jira_job WHERE id = {job}")));
        }

        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    panic!("the import job {job} did not end");
}

/// Why a copy that left an issue behind keeps the tie.
const INCOMPLETE: &str =
    "Not every issue came through whole, so the project stays tied to Jira: import it again to bring the rest, or let go of Jira in the Jira settings";

fn state(app: &App, job: Id) -> String {
    text(app, &format!("SELECT state FROM jira_job WHERE id = {job}")).unwrap_or_default()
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

/// The requests the fake Jira got since the last call, as `METHOD path`, each with the
/// `Authorization` header it came with.
fn calls(setup: &Setup) -> Vec<(String, String)> {
    setup.fake.with(|upstream| {
        let requests = std::mem::take(&mut upstream.requests);
        let signed = std::mem::take(&mut upstream.signed);

        requests.into_iter().zip(signed).collect()
    })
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
async fn a_copy_leaves_nothing_tied_to_jira_and_cannot_be_sent_to_it() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    let job = setup.admin.import(json!({ "projectKey": "WEB", "mode": "copy" })).await;

    // The issues are here, with their keys, and nothing ties them to Jira any more.
    assert_eq!(job["report"]["created"], 7, "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM issue WHERE key LIKE 'WEB-%'"), 7);
    assert_eq!(ties(app), Vec::<String>::new());
    assert_eq!(jira_log(app), vec![let_go_entry(&setup)], "letting go is in the audit log");
    assert_eq!(setup.admin.get("/jira/write-back").await, json!([]));
    // The project is no longer listed as imported from Jira.
    let listed = setup.admin.get("/jira/projects").await;
    let web = listed.as_array().unwrap().iter().find(|project| project["key"] == "WEB").unwrap();
    assert_eq!((web["exists"].clone(), web["importedAt"].clone()), (json!(true), Value::Null));

    // Sending cannot be switched on, as for a project never imported, and a new issue needs no key from Jira.
    let (status, message) = setup.admin.refused(Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": true }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Import the project from Jira first"));
    writes(&setup);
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
    assert_eq!(jira_log(&setup.app), vec![let_go_entry(&setup)]);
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
    // In the audit log as when an owner switches sending on by hand, in the name of whoever asked.
    let switched_on = json!({
        "kind": "settings.changed",
        "actorId": setup.admin.user.id,
        "target": "settings/jira",
        "project": "WEB",
        "detail": { "changes": { "writeBack": { "from": false, "to": true }, "writeBackBy": { "from": null, "to": setup.admin.user.name } } },
    });
    assert_eq!(jira_log(app), vec![switched_on]);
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
async fn sync_goes_to_jira_cloud_through_the_organizations_atlassian_connection() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    // Connected to Atlassian, with the API token still stored from before: only the connection counts.
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, SITE, "at-1");
    calls(&setup);

    setup.admin.import(json!({ "projectKey": "WEB", "mode": "sync" })).await;

    let job = settled(&setup).await;

    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(count(app, "SELECT write_back FROM jira_project"), 1);
    assert_eq!(count(app, "SELECT write_back_by FROM jira_project"), setup.admin.user.id);
    assert_eq!(text(app, "SELECT base_url FROM jira_project").as_deref(), Some(SITE));

    edit(&setup, "WEB-7", &titled("Edited here"));
    assert_eq!(round(app, false).await, None);
    assert_eq!(setup.fake.with(|upstream| upstream.issue("WEB-7").summary.clone()), "Edited here");

    let calls = calls(&setup);
    let through = format!("/ex/jira/{CLOUD_ID}/");

    assert!(calls.len() > 10, "{calls:?}");
    assert!(calls.iter().all(|(call, signed)| call.split(' ').nth(1).is_some_and(|path| path.starts_with(&through)) && signed == "Bearer at-1"), "{calls:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_is_refused_for_jira_data_center_whatever_the_atlassian_connection() {
    let setup = connected(small(false)).await;

    // Connected to Atlassian Cloud (for Confluence, say), the organization's Jira stays Data Center.
    setup
        .app
        .db
        .write(|tx| {
            Ok(tx.execute(
                "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, site_name, expires_at, connected_at)
                 VALUES (?1, 'connected', ?2, ?3, 'Acme', ?4, ?5)",
                (FIRST_ORG, CLOUD_ID, SITE, (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339(), now_iso()),
            )?)
        })
        .unwrap();

    let (status, message) = setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB", "mode": "sync" }))).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Changes can be sent to Jira Cloud only"));
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_job"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_is_not_switched_on_toward_another_site_than_the_project_came_from() {
    let setup = imported().await;
    let app = &setup.app;
    let before = ties(app);

    // The organization was connected to another site while the project was read.
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, "https://other.atlassian.net", "at-1");

    let job = read_through(&setup);
    let jobs = count(app, "SELECT count(*) FROM jira_job");
    let refused = format!(
        "This project came from {}, and the organization's Jira is now https://other.atlassian.net; its changes are not sent to another site. Connect the organization to {} again, or switch sending off",
        setup.fake.base_url, setup.fake.base_url
    );

    assert_eq!(finish(&setup, job, JiraImportMode::Sync).await, Err(refused));
    assert_eq!(count(app, "SELECT write_back FROM jira_project"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_job"), jobs);
    assert_eq!(state(app, job), "running");
    assert_eq!(ties(app), before);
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
    // It cannot be undone: the audit log says who let go, and of which project in Jira.
    assert_eq!(jira_log(&setup.app), vec![let_go_entry(&setup)]);

    // Nothing is left to let go of.
    let (status, message) = setup.admin.refused(Method::POST, "/jira/projects/WEB/release", Some(json!({}))).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "This project is not tied to Jira"));
    assert_eq!(jira_log(&setup.app), vec![let_go_entry(&setup)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_is_refused_while_changes_go_to_jira() {
    let setup = imported().await;

    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    settled(&setup).await;

    let (before, log) = (ties(&setup.app), jira_log(&setup.app));
    let (status, message) = setup.admin.refused(Method::POST, "/jira/projects/WEB/release", Some(json!({}))).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Changes in this project go to Jira; switch that off first"));
    assert_eq!(ties(&setup.app), before);
    assert_eq!(jira_log(&setup.app), log, "refused, it is not in the audit log");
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

/// Project `OPS` of the first organization, with two issues, nothing tied to Jira yet.
fn operations(setup: &Setup) {
    change(setup, |tx| {
        hub_app::services::projects::create_project(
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
        for title in ["Backups", "Monitoring"] {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "OPS".to_string(), fields: titled(title) })?;
        }

        Ok(())
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_of_one_project_leaves_the_others_tied() {
    let setup = imported().await;
    let app = &setup.app;
    // A second project with a row in every table that ties a project to Jira.
    operations(&setup);
    tie_everything(&setup, "OPS");
    let others = ties_of(app, "OPS");
    // A link within OPS and one between the two projects are tied to Jira too.
    let (web, ops, ops_too) = (id_of(app, "WEB-2"), id_of(app, "OPS-1"), id_of(app, "OPS-2"));
    let within: Id = setup
        .app
        .db
        .write(|tx| {
            tx.execute("INSERT INTO issue_link (source_id, target_id, type, created_at) VALUES (?1, ?2, 'blocks', '2026-01-01')", [ops, ops_too])?;
            let within = tx.last_insert_rowid();
            tx.execute("INSERT INTO jira_local (kind, local_id) VALUES ('link', ?1)", [within])?;
            tx.execute("INSERT INTO issue_link (source_id, target_id, type, created_at) VALUES (?1, ?2, 'blocks', '2026-01-01')", [web, ops])?;
            tx.execute("INSERT INTO jira_local (kind, local_id) VALUES ('link', ?1)", [tx.last_insert_rowid()])?;
            tx.execute("INSERT INTO jira_link (source_id, target_id, type) VALUES (?1, ?2, 'Blocks')", [web, ops])?;
            Ok(within)
        })
        .unwrap();

    setup.admin.post("/jira/projects/WEB/release", json!({})).await;

    assert_eq!(ties(app), Vec::<String>::new());
    assert_eq!(ties_of(app, "OPS"), others);
    // The link goes with the project let go of: one of its ends is no longer Jira's.
    assert_eq!(count(app, &format!("SELECT count(*) FROM jira_link WHERE source_id = {web}")), 0);
    let links: Vec<Id> = app.read(|connection| query_all(connection, "SELECT local_id FROM jira_local WHERE kind = 'link'", [], |row| row.get(0))).unwrap();
    assert_eq!(links, vec![within], "the link within OPS stays tied");
    assert_eq!(count(app, &format!("SELECT count(*) FROM issue_link WHERE source_id = {web} AND target_id = {ops}")), 1, "the link itself stays");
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
    // Switching off clears much of it; whatever is still there goes with the tie.
    tie_everything(&setup, "WEB");

    setup.admin.post("/jira/projects/WEB/release", json!({})).await;

    assert_eq!(ties(app), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM jira_local"), 0);
    assert_eq!(summary(app, "WEB-7"), "Edited here");
    let (status, message) = setup.admin.refused(Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": true }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Import the project from Jira first"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_refused_for_the_project_tied_to_that_jira_key_under_another_key() {
    let setup = imported().await;

    // Project WEB here sends its changes to Jira's project OLD.
    sql(&setup, "UPDATE jira_project SET remote_key = 'OLD', write_back = 1, write_back_by = ?1", setup.admin.user.id);

    for key in ["OLD", "WEB"] {
        let (status, message) = setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": key, "mode": "copy" }))).await;

        assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "Changes in this project go to Jira; switch that off first"), "{key}");
    }

    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_job"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_not_refused_for_a_project_of_that_key_sending_in_another_organization() {
    let setup = connected(small(true)).await;
    let other = common::other_company(&setup.app, "Olga Other");
    let tied_in = |org: Id| count(&setup.app, &format!("SELECT count(*) FROM jira_project j JOIN project p ON p.id = j.project_id WHERE p.org_id = {org} AND j.write_back = 1"));

    // The other company has its own WEB, whose changes go to its own Jira.
    setup
        .app
        .write(other.user.actor(), |tx| {
            let project = hub_app::services::projects::create_project(
                tx,
                &other.user,
                &hub_app::services::projects::NewProject {
                    key: "WEB".to_string(),
                    name: "Their web".to_string(),
                    description: String::new(),
                    board_mode: Some(hub_core::BoardMode::Kanban),
                    is_private: false,
                    lead_id: None,
                    template: None,
                    language: None,
                },
            )?;
            tx.execute("INSERT INTO jira_project (project_id, remote_key, write_back, write_back_by) VALUES (?1, 'WEB', 1, ?2)", [project.summary.id, other.user.id])?;

            Ok(())
        })
        .unwrap();

    setup.admin.import(json!({ "projectKey": "WEB", "mode": "copy" })).await;

    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 1 AND p.key = 'WEB'"), 7);
    assert_eq!(ties(&setup.app), Vec::<String>::new());
    assert_eq!((tied_in(1), tied_in(2)), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_import_of_a_project_already_sending_keeps_who_answers_for_it_and_reads_nothing_more() {
    let setup = imported().await;
    let app = &setup.app;

    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    settled(&setup).await;
    let jobs = count(app, "SELECT count(*) FROM jira_job");

    let owner = common::person(app, "Olivia Owner", Role::Admin);
    owner.import(json!({ "projectKey": "WEB", "mode": "sync" })).await;

    assert_eq!(count(app, "SELECT count(*) FROM jira_job"), jobs + 1, "the import, and no full read after it");
    assert_eq!(count(app, "SELECT write_back FROM jira_project"), 1);
    assert_eq!(count(app, "SELECT write_back_by FROM jira_project"), setup.admin.user.id);
    assert_eq!(jira_log(app).len(), 1, "switched on once, by hand");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_an_import_with_a_mode_is_refused_once_its_requester_no_longer_owns_the_organization() {
    let setup = imported().await;
    let (app, admin) = (&setup.app, setup.admin.user.id);
    let before = ties(app);
    let no_owner = "Whoever started the import no longer owns the organization";

    for (lost, given_back, said) in [
        ("UPDATE org_member SET role = 'member' WHERE user_id = ?1", "UPDATE org_member SET role = 'owner' WHERE user_id = ?1", no_owner),
        ("UPDATE org_member SET active = 0 WHERE user_id = ?1", "UPDATE org_member SET active = 1 WHERE user_id = ?1", no_owner),
        // The account suspended (TEAM-181): refused before that is looked at, as each page of it is.
        (
            "UPDATE user SET active = 0 WHERE id = ?1",
            "UPDATE user SET active = 1 WHERE id = ?1",
            "The administrator of this instance suspended the account of whoever started this",
        ),
    ] {
        sql(&setup, lost, admin);

        for mode in [JiraImportMode::Copy, JiraImportMode::Sync] {
            let job = read_through(&setup);
            let jobs = count(app, "SELECT count(*) FROM jira_job");

            assert_eq!(finish(&setup, job, mode).await, Err(said.to_string()), "{lost} {mode:?}");
            assert_eq!(ties(app), before, "{lost} {mode:?}");
            assert_eq!(count(app, "SELECT write_back FROM jira_project"), 0, "{lost} {mode:?}");
            assert_eq!(count(app, "SELECT count(*) FROM jira_job"), jobs, "{lost} {mode:?}");
            sql(&setup, "UPDATE jira_job SET state = 'failed' WHERE id = ?1", job);
        }

        sql(&setup, given_back, admin);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_cancelled_as_its_reading_ends_neither_lets_go_nor_switches_sending_on() {
    let setup = imported().await;
    let app = &setup.app;
    let before = ties(app);

    for mode in [JiraImportMode::Copy, JiraImportMode::Sync] {
        let job = read_through(&setup);
        let jobs = count(app, "SELECT count(*) FROM jira_job");
        sql(&setup, "UPDATE jira_job SET cancel = 1 WHERE id = ?1", job);

        assert_eq!(finish(&setup, job, mode).await, Ok(()), "{mode:?}");
        assert_eq!(state(app, job), "cancelled", "{mode:?}");
        assert_eq!(ties(app), before, "{mode:?}");
        assert_eq!(count(app, "SELECT write_back FROM jira_project"), 0, "{mode:?}");
        assert_eq!(count(app, "SELECT count(*) FROM jira_job"), jobs, "{mode:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suspension_that_comes_as_its_reading_ends_neither_lets_go_nor_switches_sending_on() {
    let setup = imported().await;
    let app = &setup.app;
    let before = ties(app);
    let job = read_through(&setup);
    sql(&setup, "UPDATE organization SET suspended_at = '2026-12-22T10:00:00.000Z', suspension_reason = 'Spam' WHERE id = ?1", FIRST_ORG);

    for mode in [JiraImportMode::Copy, JiraImportMode::Sync] {
        let refused = finish(&setup, job, mode).await.expect_err("an organization that can only be read");
        assert!(refused.contains("suspended this organization"), "{mode:?}: {refused}");
        assert_eq!(ties(app), before, "{mode:?}");
        assert_eq!(count(app, "SELECT write_back FROM jira_project"), 0, "{mode:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_does_not_let_go_of_a_project_whose_sending_was_switched_on_while_it_ran() {
    let setup = imported().await;
    let app = &setup.app;
    let job = read_through(&setup);
    sql(&setup, "UPDATE jira_project SET write_back = 1, write_back_by = ?1", setup.admin.user.id);
    let before = ties(app);

    assert_eq!(finish(&setup, job, JiraImportMode::Copy).await, Err("Changes in this project go to Jira; switch that off first".to_string()));
    assert_eq!(ties(app), before);
    assert_eq!(count(app, "SELECT write_back FROM jira_project"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_whose_issue_did_not_come_through_whole_keeps_the_tie_until_it_does() {
    let mut upstream = small(true);

    // WEB-2 has two comments, and Jira will not give the second.
    upstream.embedded_comments = 1;
    upstream.forbidden = vec!["/comment".into()];

    let setup = connected(upstream).await;
    let app = &setup.app;

    let job = setup.admin.finished(&setup.admin.post("/jira/import", json!({ "projectKey": "WEB", "mode": "copy" })).await).await;

    assert_eq!((job["state"].as_str(), job["error"].as_str()), (Some("failed"), Some(INCOMPLETE)), "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM issue WHERE key LIKE 'WEB-%'"), 7, "what came is kept");
    assert_eq!(text(app, "SELECT remote_key FROM jira_pending").as_deref(), Some("WEB-2"), "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM jira_project"), 1);
    assert_eq!(jira_log(app), Vec::<Value>::new(), "refused, it is not in the audit log");

    // Once Jira gives it, a copy brings the rest and lets go.
    setup.fake.with(|upstream| upstream.forbidden.clear());
    setup.admin.import(json!({ "projectKey": "WEB", "mode": "copy" })).await;

    assert_eq!(ties(app), Vec::<String>::new());
    assert_eq!(jira_log(app), vec![let_go_entry(&setup)]);
    assert_eq!(count(app, "SELECT count(*) FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = 'WEB-2'"), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_with_an_issue_that_failed_without_a_key_keeps_the_tie() {
    let mut upstream = small(true);

    // Nothing to ask for it by, so it is on no list: only the next import of the project reads it.
    upstream.overrides.insert("WEB-3".into(), json!({ "created": null, "updated": null }));
    upstream.keyless = vec!["WEB-3".to_string()];

    let setup = connected(upstream).await;
    let app = &setup.app;

    let job = setup.admin.finished(&setup.admin.post("/jira/import", json!({ "projectKey": "WEB", "mode": "copy" })).await).await;

    assert_eq!((job["state"].as_str(), job["error"].as_str()), (Some("failed"), Some(INCOMPLETE)), "{job}");
    assert_eq!(job["report"]["failed"][0]["key"], "?", "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending"), 0, "{job}");
    assert_eq!(count(app, "SELECT count(*) FROM jira_project"), 1);
    assert_eq!(jira_log(app), Vec::<Value>::new(), "refused, it is not in the audit log");

    setup.fake.with(|upstream| {
        upstream.overrides.clear();
        upstream.keyless.clear();
    });
    setup.admin.import(json!({ "projectKey": "WEB", "mode": "copy" })).await;

    assert_eq!(summary(app, "WEB-3"), "Cart API");
    assert_eq!(ties(app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_with_a_mode_whose_end_is_refused_ends_failed_and_keeps_the_tie() {
    let setup = imported().await;
    let (app, admin) = (&setup.app, setup.admin.user.id);
    let before = ties(app);
    let demoted = format!("UPDATE org_member SET role = 'member' WHERE user_id = {admin}");
    let sending = format!("UPDATE jira_project SET write_back = 1, write_back_by = {admin}");
    let lost = "Whoever started the import no longer owns the organization";

    for (mode, work, refusal) in [
        ("copy", demoted.as_str(), lost),
        ("sync", demoted.as_str(), lost),
        ("copy", sending.as_str(), "Changes in this project go to Jira; switch that off first"),
    ] {
        let jobs = count(app, "SELECT count(*) FROM jira_job");

        before_the_end(&setup, work);
        let job = setup.admin.post("/jira/import", json!({ "projectKey": "WEB", "mode": mode })).await;
        let end = ended(app, job["id"].as_i64().unwrap()).await;
        batch(&setup, &format!("DROP TRIGGER before_the_end; UPDATE org_member SET role = 'owner' WHERE user_id = {admin}; UPDATE jira_project SET write_back = 0"));

        assert_eq!(end, ("failed".to_string(), Some(refusal.to_string())), "{mode}, {work}");
        assert_eq!(ties(app), before, "{mode}, {work}");
        assert_eq!(count(app, "SELECT count(*) FROM jira_job"), jobs + 1, "{mode}, {work}: nothing is read after it");
        assert_eq!(jira_log(app), Vec::<Value>::new(), "{mode}, {work}: nothing in the audit log");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_with_a_mode_that_fails_neither_lets_go_nor_switches_sending_on() {
    let setup = imported().await;
    let app = &setup.app;
    let before = ties(app);

    for mode in ["copy", "sync"] {
        // Jira stops answering once the import has the project and asks for its issues.
        setup.fake.with(|upstream| {
            upstream.meanwhile = Some(("GET /rest/api/3/search/jql".to_string(), Box::new(|upstream| upstream.failures = vec![(503, Some(0)); 4])));
        });

        let job = setup.admin.finished(&setup.admin.post("/jira/import", json!({ "projectKey": "WEB", "mode": mode })).await).await;

        assert_eq!(job["state"], "failed", "{mode}: {job}");
        assert!(job["error"].as_str().is_some_and(|error| error.contains("status 503")), "{mode}: {job}");
        assert_eq!(count(app, &format!("SELECT count(*) FROM jira_job WHERE id = {} AND project_id IS NOT NULL", job["id"])), 1, "{mode}: {job}");
        assert_eq!(ties(app), before, "{mode}");
        assert_eq!(count(app, "SELECT write_back FROM jira_project"), 0, "{mode}");
        assert_eq!(count(app, "SELECT count(*) FROM jira_job WHERE state NOT IN ('done', 'failed')"), 0, "{mode}");
    }
}
