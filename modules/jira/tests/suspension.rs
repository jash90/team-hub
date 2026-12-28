//! The instance's administrator suspends an organization (TEAM-178) while something of Jira's is
//! under way for it, against the fake Jira: an import a person started, a read of the worker's, the
//! sending of changes. Each stops, nothing more is stored here nor sent there, and nothing is left
//! that reads as a fault of the project once the organization is restored. Nor does what stopped
//! hold up a deletion its owners may ask for meanwhile. Suspending the account of whoever all that is
//! done in the name of (TEAM-181) stops it too, and the job or the project says why.
mod common;

use std::collections::HashMap;

use axum::http::{Method, StatusCode};
use common::{connected, fake, small, Setup};
use hub_app::access::ProjectAccess;
use hub_app::db::query_one;
use hub_app::services::issues::update_issue;
use hub_app::services::projects::{add_component, ComponentInput};
use hub_app::services::sprints::{complete_sprint, create_sprint, SprintInput};
use hub_app::services::versions::{create_version, VersionInput};
use hub_app::App;
use hub_core::{IssuePatch, ProjectRole};
use hub_mod_jira::{push, write_back};
use serde_json::{json, Value};

const SUSPENDED: &str = "The administrator of this instance suspended this organization: its data can only be read";
const SUSPEND: &str = "UPDATE organization SET suspended_at = '2026-12-22T10:00:00.000Z', suspension_reason = 'Spam' WHERE id = 1";

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

fn execute(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap();
}

fn restore(app: &App) {
    execute(app, "UPDATE organization SET suspended_at = NULL, suspension_reason = NULL WHERE id = 1");
}

/// Has organization 1 suspended the moment Jira is asked for `request`, before it answers.
fn suspend_during(setup: &Setup, request: &str) {
    execute_during(setup, request, SUSPEND.to_string());
}

fn execute_during(setup: &Setup, request: &str, sql: String) {
    let app = setup.app.clone();

    setup.fake.with(|upstream| upstream.meanwhile = Some((request.to_string(), Box::new(move |_| execute(&app, &sql)))));
}

/// The account of the owner everything of Jira's is done in the name of, suspended (TEAM-181).
fn suspend_account(setup: &Setup) -> String {
    format!("UPDATE user SET active = 0 WHERE id = {}", setup.admin.user.id)
}

fn edit(setup: &Setup, key: &str, summary: &str) {
    let id = count(&setup.app, &format!("SELECT id FROM issue WHERE key = '{key}'"));
    let patch = IssuePatch { summary: Some(summary.to_string()), ..Default::default() };

    setup.app.write(setup.admin.user.actor(), |tx| update_issue(tx, id, &patch)).unwrap();
}

/// Project WEB, imported, with its changes going to Jira.
async fn sending(upstream: fake::Upstream) -> Setup {
    let setup = connected(upstream).await;
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    let jobs: Value = setup.admin.get("/jira/jobs").await;
    assert_eq!(setup.admin.finished(&jobs[0]).await["state"], "done");
    writes(&setup);

    setup
}

/// A round of the worker, reading what `pulling` says of each project as its turn comes.
async fn round(setup: &Setup, pulling: impl Fn(i64) -> bool + Send + 'static) {
    let app = setup.app.clone();

    tokio::task::spawn_blocking(move || push::round(&app, &mut HashMap::new(), &pulling).unwrap()).await.unwrap();
}

/// What Jira was asked to change since the last call.
fn writes(setup: &Setup) -> Vec<String> {
    setup.fake.with(|upstream| std::mem::take(&mut upstream.writes)).into_iter().map(|(call, _)| call).filter(|call| !call.starts_with("GET") && !call.ends_with("search/jql")).collect()
}

/// No error noted on the project, none of its issues marked as refused.
fn nothing_wrong(app: &App) {
    assert_eq!(text(app, "SELECT write_back_error FROM jira_project"), None);
    assert_eq!(count(app, "SELECT count(*) FROM jira_problem"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_under_way_stops_says_why_holds_no_deletion_up_and_is_picked_up_once_the_organization_is_restored() {
    let mut upstream = fake::demo(false, common::BEARER);
    upstream.page_size = 2;
    let Setup { app, admin, .. } = connected(upstream).await;
    // The suspension lands as the second page is stored.
    execute(&app, &format!("CREATE TRIGGER suspend AFTER UPDATE ON jira_job WHEN NEW.processed >= 4 BEGIN {SUSPEND}; END"));

    let job = admin.post("/jira/import", json!({ "projectKey": "WEB" })).await;
    let stopped = admin.finished(&job).await;

    assert_eq!((stopped["state"].as_str(), stopped["error"].as_str()), (Some("failed"), Some(SUSPENDED)), "{stopped}");
    assert_eq!(count(&app, "SELECT count(*) FROM issue"), 4, "what was imported stays, and nothing came after it");
    assert_eq!(text(&app, "SELECT cursor FROM jira_project"), None, "the next import reads the rest");
    // Its owners could not have cancelled it, and need not: it no longer holds up a deletion.
    let (status, message) = admin.refused(Method::POST, &format!("/jira/jobs/{}/cancel", job["id"]), None).await;
    assert_eq!((status, message.as_str()), (StatusCode::LOCKED, SUSPENDED));
    app.read(|connection| write_back::org_let_go(&app, connection, 1)).expect("nothing holds the deletion up");
    // Nor is another started.
    assert_eq!(admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB" }))).await.0, StatusCode::LOCKED);

    execute(&app, "DROP TRIGGER suspend");
    restore(&app);
    let done = admin.import(json!({ "projectKey": "WEB" })).await;
    assert_eq!((done["report"]["created"].as_i64(), count(&app, "SELECT count(*) FROM issue")), (Some(56), 60), "{done}");
}

/// The same of the account of whoever started an import (TEAM-181), which works in their name: it stops
/// at its next page, and another owner starts it again.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_stops_and_says_why_once_the_account_of_whoever_started_it_is_suspended() {
    let mut upstream = fake::demo(false, common::BEARER);
    upstream.page_size = 2;
    let Setup { app, admin, .. } = connected(upstream).await;
    execute(&app, "CREATE TRIGGER suspend AFTER UPDATE ON jira_job WHEN NEW.processed >= 4 BEGIN UPDATE user SET active = 0 WHERE id = NEW.started_by; END");

    let job = admin.post("/jira/import", json!({ "projectKey": "WEB" })).await["id"].as_i64().unwrap();
    let state = format!("SELECT state FROM jira_job WHERE id = {job}");
    for _ in 0..600 {
        if text(&app, &state).as_deref() == Some("failed") {
            break;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    assert_eq!(text(&app, &state).as_deref(), Some("failed"));
    assert_eq!(text(&app, &format!("SELECT error FROM jira_job WHERE id = {job}")).as_deref(), Some("The administrator of this instance suspended the account of whoever started this"));
    assert_eq!(count(&app, "SELECT count(*) FROM issue"), 4, "what was imported stays, and nothing came after it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_jira_was_answering_as_the_suspension_came_is_not_stored() {
    let setup = connected(small(true)).await;
    suspend_during(&setup, "GET /rest/api/3/search/jql");

    let job = setup.admin.post("/jira/import", json!({ "projectKey": "WEB" })).await;
    let stopped = setup.admin.finished(&job).await;

    assert_eq!((stopped["state"].as_str(), stopped["error"].as_str()), (Some("failed"), Some(SUSPENDED)), "{stopped}");
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_still_asking_jira_about_the_project_as_the_suspension_came_makes_no_project() {
    let setup = connected(small(true)).await;
    suspend_during(&setup, "GET /rest/api/3/project/WEB");

    let job = setup.admin.post("/jira/import", json!({ "projectKey": "WEB" })).await;
    let stopped = setup.admin.finished(&job).await;

    assert_eq!((stopped["state"].as_str(), stopped["error"].as_str()), (Some("failed"), Some(SUSPENDED)), "{stopped}");
    assert_eq!(count(&setup.app, "SELECT count(*) FROM project"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_jira_was_sending_as_the_suspension_came_is_not_stored_and_comes_with_the_next_import() {
    let mb = 1024 * 1024;
    let mut upstream = small(true);
    // More than is held in memory at once: the third has a write of its own, after the issue's.
    upstream.issue("WEB-2").attachments = ["one.bin", "two.bin", "three.bin"].map(|name| (name.to_string(), 24 * mb)).to_vec();
    let setup = connected(upstream).await;
    suspend_during(&setup, "GET /rest/api/3/attachment/content/100022");

    let job = setup.admin.post("/jira/import", json!({ "projectKey": "WEB" })).await;
    let stopped = setup.admin.finished(&job).await;
    assert_eq!((stopped["state"].as_str(), stopped["error"].as_str()), (Some("failed"), Some(SUSPENDED)), "{stopped}");
    assert_eq!(count(&setup.app, "SELECT count(*) FROM attachment"), 2);

    restore(&setup.app);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    assert_eq!(count(&setup.app, "SELECT count(*) FROM attachment"), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_worker_leaves_a_project_whose_organization_was_suspended_while_others_had_their_turn() {
    let setup = connected(small(true)).await;
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    setup.fake.with(|upstream| upstream.retitle("WEB-7", "acc-ada", "Renamed in Jira"));

    // Only read from Jira: it was chosen for the round, and its organization suspended before its turn.
    let app = setup.app.clone();
    round(&setup, move |_| {
        execute(&app, SUSPEND);
        true
    })
    .await;
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue WHERE summary = 'Renamed in Jira'"), 0);
    nothing_wrong(&setup.app);

    restore(&setup.app);
    round(&setup, |_| true).await;
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue WHERE summary = 'Renamed in Jira'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_not_sent_yet_as_the_suspension_came_wait_and_go_once_the_organization_is_restored() {
    let setup = sending(small(true)).await;
    edit(&setup, "WEB-2", "Cart, renamed here");
    edit(&setup, "WEB-7", "Refunds, renamed here");

    // While the first of the two is being sent.
    suspend_during(&setup, "PUT /rest/api/3/issue/WEB-2");
    round(&setup, |_| false).await;
    assert_eq!(writes(&setup), ["PUT /rest/api/3/issue/WEB-2"], "what Jira was asked for already is finished, and nothing follows it");
    assert_eq!(text(&setup.app, "SELECT group_concat(i.key) FROM jira_dirty d JOIN issue i ON i.id = d.issue_id").as_deref(), Some("WEB-7"));
    nothing_wrong(&setup.app);

    // Suspended, the worker does not look at it at all; and its owners may delete it with this left on.
    round(&setup, |_| true).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    setup.app.read(|connection| write_back::org_let_go(&setup.app, connection, 1)).expect("nothing holds the deletion up");

    restore(&setup.app);
    assert!(setup.app.read(|connection| write_back::org_let_go(&setup.app, connection, 1)).is_err(), "sending holds it up again");
    round(&setup, |_| false).await;
    assert_eq!(writes(&setup), ["PUT /rest/api/3/issue/WEB-7"]);
    nothing_wrong(&setup.app);
}

/// Changes go to Jira in the name of the owner who switched that on: once their account is suspended,
/// nothing more goes there, through a connection kept from an earlier round either, and the project's
/// settings say what is wrong, not that they no longer own the organization.
#[tokio::test(flavor = "multi_thread")]
async fn changes_wait_and_the_settings_say_why_once_the_account_of_whoever_switched_sending_on_is_suspended() {
    const WHY: &str = "The account of whoever switched on sending changes to Jira is suspended; it goes on once the account is restored, or another owner switches it on again";
    let setup = sending(small(true)).await;
    let app = setup.app.clone();
    let error = || text(&setup.app, "SELECT write_back_error FROM jira_project");
    let kept = |mut sessions| {
        let app = app.clone();

        tokio::task::spawn_blocking(move || {
            push::round(&app, &mut sessions, &|_| false).unwrap();
            sessions
        })
    };

    edit(&setup, "WEB-2", "Cart, renamed here");
    let sessions = kept(HashMap::new()).await.unwrap();
    assert_eq!(writes(&setup), ["PUT /rest/api/3/issue/WEB-2"]);
    execute(&setup.app, &suspend_account(&setup));
    edit(&setup, "WEB-7", "Refunds, renamed here");
    kept(sessions).await.unwrap();
    assert_eq!((writes(&setup), error().as_deref()), (Vec::new(), Some(WHY)));
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_problem"), 0, "nothing is wrong with the issue");
    // A round that reads Jira first says the same.
    round(&setup, |_| true).await;
    assert_eq!((writes(&setup), error().as_deref()), (Vec::new(), Some(WHY)));

    // Whoever left the organization is none of its people: it is not told that they are suspended.
    execute(&setup.app, &format!("UPDATE org_member SET active = 0 WHERE user_id = {}", setup.admin.user.id));
    round(&setup, |_| true).await;
    assert_eq!(error().as_deref(), Some("Whoever switched on sending changes to Jira no longer owns the organization; switch it on again"));

    execute(&setup.app, "UPDATE user SET active = 1; UPDATE org_member SET active = 1");
    round(&setup, |_| true).await;
    assert_eq!(writes(&setup), ["PUT /rest/api/3/issue/WEB-7"]);
    nothing_wrong(&setup.app);

    // While the first of several things is being sent, too.
    let access = ProjectAccess { id: 1, key: "WEB".to_string(), role: ProjectRole::Admin };
    let create = |tx: &hub_app::Tx| {
        create_version(tx, &access, &VersionInput { name: Some("2.0".to_string()), ..Default::default() })?;
        add_component(tx, &access, &ComponentInput { name: Some("Search".to_string()), ..Default::default() })
    };
    setup.app.write(setup.admin.user.actor(), create).unwrap();
    execute_during(&setup, "POST /rest/api/3/version", suspend_account(&setup));
    round(&setup, |_| false).await;
    assert_eq!((writes(&setup), error().as_deref()), (vec!["POST /rest/api/3/version".to_string()], Some(WHY)));
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_problem"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_only_read_from_jira_says_that_the_account_it_is_read_in_the_name_of_is_suspended() {
    let setup = connected(small(true)).await;
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    setup.fake.with(|upstream| upstream.retitle("WEB-7", "acc-ada", "Renamed in Jira"));
    let renamed = "SELECT count(*) FROM issue WHERE summary = 'Renamed in Jira'";

    execute(&setup.app, &suspend_account(&setup));
    round(&setup, |_| true).await;
    let why = "The account of the owner this project is read from Jira for is suspended; it is read again once the account is restored, or another owner imports it";
    assert_eq!((text(&setup.app, "SELECT write_back_error FROM jira_project").as_deref(), count(&setup.app, renamed)), (Some(why), 0));

    execute(&setup.app, "UPDATE user SET active = 1");
    round(&setup, |_| true).await;
    assert_eq!(count(&setup.app, renamed), 1);
    nothing_wrong(&setup.app);
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_components_and_sprints_not_sent_yet_wait_and_go_once_the_organization_is_restored() {
    let setup = sending(small(true)).await;
    let access = ProjectAccess { id: 1, key: "WEB".to_string(), role: ProjectRole::Admin };
    let named = |name: &str| Some(name.to_string());
    let create = |tx: &hub_app::Tx| {
        create_version(tx, &access, &VersionInput { name: named("2.0"), ..Default::default() })?;
        add_component(tx, &access, &ComponentInput { name: named("Search"), ..Default::default() })?;
        create_sprint(tx, &access, &SprintInput { name: named("Sprint 4"), ..Default::default() })
    };
    setup.app.write(setup.admin.user.actor(), create).unwrap();

    // While the first of the three is being made.
    suspend_during(&setup, "POST /rest/api/3/version");
    round(&setup, |_| false).await;
    assert_eq!(writes(&setup), ["POST /rest/api/3/version"]);
    nothing_wrong(&setup.app);

    // What Jira answered was kept: the version is not made again.
    restore(&setup.app);
    round(&setup, |_| false).await;
    assert_eq!(writes(&setup), ["POST /rest/api/3/component", "POST /rest/agile/1.0/sprint"]);
    nothing_wrong(&setup.app);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_whose_last_issue_was_sent_as_the_suspension_came_is_completed_in_jira_once_the_organization_is_restored() {
    let setup = sending(small(true)).await;
    let state = || setup.fake.with(|upstream| upstream.projects[0].sprints.iter().find(|sprint| sprint.id == 42).unwrap().state.clone());
    let sprint = count(&setup.app, "SELECT id FROM sprint WHERE name = 'Sprint 2'");
    let access = ProjectAccess { id: 1, key: "WEB".to_string(), role: ProjectRole::Admin };
    let complete = |tx: &hub_app::Tx| {
        // With a version to send as well, the sprint is completed right after its issues, in the same turn.
        create_version(tx, &access, &VersionInput { name: Some("2.0".to_string()), ..Default::default() })?;
        complete_sprint(tx, &setup.admin.user, sprint, None)
    };
    setup.app.write(setup.admin.user.actor(), complete).unwrap();

    // As the last of the issues that move out of it was sent, and before it is completed there.
    execute(
        &setup.app,
        &format!("CREATE TRIGGER suspend AFTER DELETE ON jira_dirty WHEN NOT EXISTS (SELECT 1 FROM jira_dirty) BEGIN {SUSPEND}; END"),
    );
    round(&setup, |_| false).await;
    assert_eq!(writes(&setup), ["POST /rest/api/3/version", "POST /rest/agile/1.0/backlog/issue", "POST /rest/agile/1.0/backlog/issue"]);
    assert_eq!(state(), "active");
    nothing_wrong(&setup.app);

    execute(&setup.app, "DROP TRIGGER suspend");
    restore(&setup.app);
    round(&setup, |_| false).await;
    assert_eq!(state(), "closed");
    nothing_wrong(&setup.app);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_order_of_jira_read_as_the_suspension_came_is_not_taken_over() {
    let setup = sending(small(true)).await;
    let order = || {
        text(
            &setup.app,
            "SELECT group_concat(key) FROM (SELECT i.key FROM issue i JOIN status s ON s.id = i.status_id WHERE s.category != 'done' ORDER BY i.rank)",
        )
        .unwrap()
    };
    round(&setup, |_| true).await;
    let before = order();
    let reversed: Vec<String> = before.split(',').rev().map(String::from).collect();
    setup.fake.with(|upstream| upstream.order = reversed.clone());

    // Once the issues were read, and before their order is.
    execute(&setup.app, &format!("CREATE TRIGGER suspend AFTER UPDATE OF last_import_at ON jira_project BEGIN {SUSPEND}; END"));
    round(&setup, |_| true).await;
    assert_eq!(count(&setup.app, "SELECT count(*) FROM organization WHERE id = 1 AND suspended_at IS NOT NULL"), 1);
    assert_eq!(order(), before);
    nothing_wrong(&setup.app);

    execute(&setup.app, "DROP TRIGGER suspend");
    restore(&setup.app);
    round(&setup, |_| true).await;
    assert_eq!(order(), reversed.join(","));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_read_as_the_suspension_came_is_neither_split_nor_joined_and_is_no_problem() {
    let mut upstream = small(true);
    upstream.team_managed = true;
    upstream.features = vec!["jsw.agility.board".to_string(), "jsw.agility.backlog".to_string()];
    upstream.backlog = vec!["WEB-5".to_string(), "WEB-7".to_string()];
    let setup = sending(upstream).await;
    let board = setup.fake.with(|upstream| upstream.projects[0].boards[0].id);
    let is_split = || count(&setup.app, "SELECT kanban_backlog FROM project") == 1;
    let on_board = || count(&setup.app, "SELECT count(*) FROM issue WHERE on_board = 1");
    execute(&setup.app, "UPDATE project SET board_mode = 'kanban', kanban_backlog = 0");

    suspend_during(&setup, &format!("GET /rest/agile/1.0/board/{board}/backlog"));
    round(&setup, |_| true).await;
    assert_eq!((is_split(), on_board()), (false, 0));
    nothing_wrong(&setup.app);
    restore(&setup.app);
    round(&setup, |_| true).await;
    assert!(is_split() && on_board() > 0);

    // Its backlog is switched off in Jira.
    setup.fake.with(|upstream| upstream.features.clear());
    suspend_during(&setup, &format!("GET /rest/agile/1.0/board/{board}/features"));
    round(&setup, |_| true).await;
    assert!(is_split());
    nothing_wrong(&setup.app);
    restore(&setup.app);
    round(&setup, |_| true).await;
    assert!(!is_split());
}
