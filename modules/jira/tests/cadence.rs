//! How often the worker reads each project tied to Jira (TEAM-57), against the fake Jira and the
//! stand-in for Atlassian: every tied project, its changes sent to Jira or only read from there,
//! is read when one of its organization's webhooks names it, and on a timer besides: once an hour
//! while the organization's webhooks work (registered, not run out, heard from lately), every 5
//! minutes otherwise and for Jira Server or Data Center. A project that only reads Jira is never
//! sent anything; a deleted issue stays; a project let go of, switched off for Jira, or of an
//! organization that is to be deleted is not read; another organization's projects are not read
//! for this one's delivery.
mod common;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::Utc;
use common::{connected, other_company, small, Setup, CLOUD_ID, SITE};
use hub_app::db::{query_all, query_one};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::services::issues::delete_issue;
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::sprints::delete_sprint;
use hub_app::App;
use hub_core::Id;
use hub_mod_jira::{push, registration, webhook, write_back};
use serde_json::{json, Value};

const OTHER_CLOUD: &str = "cloud-other";
const OTHER_SITE: &str = "https://other.atlassian.net";

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

fn number(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn execute(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap();
}

fn id_of(app: &App, key: &str) -> Id {
    number(app, &format!("SELECT id FROM project WHERE key = '{key}'"))
}

fn issue_event(event: &str, key: &str) -> Value {
    let project = key.split('-').next().unwrap_or_default();

    json!({ "webhookEvent": event, "issue": { "id": "10001", "key": key, "fields": { "project": { "id": "10000", "key": project } } } })
}

/// A delivery from the site `cloud_id` whose token held, as `/hooks/jira/events` takes it on: the
/// projects it marked.
fn deliver(app: &App, cloud_id: &str, body: &Value) -> Vec<Id> {
    webhook::receive(app, cloud_id, body.to_string().as_bytes()).unwrap()
}

/// The projects marked to be read at the next round, by key.
fn marked(app: &App) -> Vec<String> {
    app.read(|connection| {
        query_all(connection, "SELECT p.key FROM jira_project j JOIN project p ON p.id = j.project_id WHERE j.pull_wanted = 1 ORDER BY p.key", [], |row| {
            row.get(0)
        })
    })
    .unwrap()
}

/// The projects due when each was last read `ago`.
fn due_after(app: &App, ago: Duration) -> Vec<Id> {
    let ids: Vec<Id> = app.read(|connection| query_all(connection, "SELECT project_id FROM jira_project", [], |row| row.get(0))).unwrap();
    let pulled: HashMap<Id, Instant> = ids.into_iter().map(|id| (id, Instant::now() - ago)).collect();

    write_back::due_now(app, &pulled)
}

/// A round of the worker reading these projects: the requests it made of Jira.
async fn round_reading(setup: &Setup, reading: Vec<Id>) -> Vec<String> {
    let app = setup.app.clone();

    setup.fake.take_requests();
    tokio::task::spawn_blocking(move || push::round(&app, &mut HashMap::new(), &|id| reading.contains(&id)).unwrap()).await.unwrap();
    setup.fake.take_requests()
}

/// What the fake Jira was asked to change since it was last emptied.
fn changes(setup: &Setup) -> Vec<String> {
    setup.fake.with(|upstream| std::mem::take(&mut upstream.writes).into_iter().map(|(made, _)| made).collect())
}

fn searched_for(requests: &[String], key: &str) -> bool {
    requests.iter().any(|request| request.contains("/search") && request.contains(key))
}

/// The small project's Jira; organization 1 connected to Atlassian by its owner Ada, WEB imported
/// through it without sending its changes to Jira (only read from there), and the organization's
/// webhook registered for it.
async fn registered() -> Setup {
    let setup = connected(small(true)).await;

    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, SITE, "at-1");
    execute(&setup.app, &format!("UPDATE atlassian_connection SET connected_by = {} WHERE org_id = {FIRST_ORG}", setup.admin.user.id));
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let app = setup.app.clone();
    tokio::task::spawn_blocking(move || registration::reconcile(&app, FIRST_ORG, Utc::now()).unwrap()).await.unwrap();

    assert_eq!(number(&setup.app, "SELECT write_back FROM jira_project"), 0);
    assert_eq!(text(&setup.app, "SELECT error FROM jira_webhook"), None);
    assert!(text(&setup.app, "SELECT webhook_ids FROM jira_webhook").is_some_and(|ids| ids != "[]"));
    setup.fake.take_requests();
    changes(&setup);

    setup
}

/// Organization 1's webhooks heard from just now: a delivery for WEB, its mark taken.
fn heard(setup: &Setup) {
    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), vec![id_of(&setup.app, "WEB")]);
    write_back::wanted(&setup.app).unwrap();
}

/// How the Jira settings say WEB is kept in step, and whether the webhooks work.
async fn shown(setup: &Setup) -> (String, bool) {
    let listed = setup.admin.get("/jira/write-back").await;
    let web = listed.as_array().unwrap().iter().find(|project| project["projectKey"] == "WEB").cloned().unwrap();
    let live = setup.admin.get("/jira/settings").await["webhook"]["live"].as_bool().unwrap();

    (web["freshness"].as_str().unwrap().to_string(), live)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_for_a_project_that_only_reads_jira_reads_it_and_sends_nothing() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    // Something here a project that sends its changes would send: an edit, noted as waiting; and
    // the project's sending switched off once, so that whoever switched it on could send it.
    execute(
        &setup.app,
        &format!("UPDATE jira_project SET write_back_by = {} WHERE project_id = {web};", setup.admin.user.id),
    );
    execute(
        &setup.app,
        "UPDATE issue SET summary = 'Edited here' WHERE key = 'WEB-7';
         INSERT INTO jira_dirty (issue_id, since, rank) SELECT id, '2026-01-01T00:00:00.000Z', 1 FROM issue WHERE key = 'WEB-7';",
    );
    // And something changed in Jira.
    setup.fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.summary = "Cart, changed in Jira".to_string();
        issue.updated = common::local("04-02T10:00");
    });

    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), vec![web]);

    // Read by the import a moment ago, yet the delivery makes it due at once.
    let due = due_after(&setup.app, Duration::ZERO);
    assert_eq!(due, vec![web]);

    let requests = round_reading(&setup, due).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");
    assert_eq!(text(&setup.app, "SELECT summary FROM issue WHERE key = 'WEB-2'").as_deref(), Some("Cart, changed in Jira"));
    // Nothing went to Jira: not the edit, not its order.
    assert_eq!(changes(&setup), Vec::<String>::new());
    assert_eq!(text(&setup.app, "SELECT summary FROM issue WHERE key = 'WEB-7'").as_deref(), Some("Edited here"));
    assert_eq!(text(&setup.app, "SELECT write_back_error FROM jira_project"), None);
    assert_eq!(marked(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn while_webhooks_work_the_projects_are_read_hourly_and_otherwise_every_five_minutes() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let ten_minutes = Duration::from_secs(10 * 60);
    let an_hour = Duration::from_secs(61 * 60);

    // Registered, but not heard from yet: a registration proves nothing, the timer stays.
    assert_eq!(due_after(&setup.app, ten_minutes), vec![web]);
    assert_eq!(shown(&setup).await, ("polling".to_string(), false));

    // Heard from: read ten minutes ago, not due; an hour ago, due all the same.
    heard(&setup);
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());
    assert_eq!(due_after(&setup.app, an_hour), vec![web]);
    assert_eq!(shown(&setup).await, ("webhooks".to_string(), true));

    // Just under an hour: not due yet.
    assert_eq!(due_after(&setup.app, Duration::from_secs(59 * 60)), Vec::<Id>::new());

    // Registered long ago and heard from 1 hour 50 minutes ago: they still work.
    execute(
        &setup.app,
        "UPDATE jira_webhook SET registered_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 day');
         UPDATE jira_project SET webhook_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-110 minutes');",
    );
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());

    // Silent for over two hours: every 5 minutes again, until the next delivery.
    execute(&setup.app, "UPDATE jira_project SET webhook_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-3 hours')");
    assert_eq!(due_after(&setup.app, ten_minutes), vec![web]);
    assert_eq!(shown(&setup).await, ("polling".to_string(), false));
    heard(&setup);
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());

    // A delivery from before they were registered (again) says nothing of these.
    execute(&setup.app, "UPDATE jira_webhook SET registered_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+1 minute')");
    assert_eq!(due_after(&setup.app, ten_minutes), vec![web]);
    execute(&setup.app, "UPDATE jira_webhook SET registered_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 day')");
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());

    // A refresh failed for a moment while they have not run out: they still send, still hourly.
    execute(&setup.app, "UPDATE jira_webhook SET error = 'Jira refused the change'");
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());
    assert_eq!(shown(&setup).await, ("webhooks".to_string(), true));

    // Stopped (the connection broke, as stored): every 5 minutes.
    execute(
        &setup.app,
        "UPDATE jira_webhook SET error = 'The connection to Atlassian has stopped working; an owner of the organization connects it again'",
    );
    assert_eq!(due_after(&setup.app, ten_minutes), vec![web]);
    assert_eq!(shown(&setup).await, ("polling".to_string(), false));
    execute(&setup.app, "UPDATE jira_webhook SET error = NULL");
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());

    // Run out: every 5 minutes.
    execute(&setup.app, "UPDATE jira_webhook SET expires_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 minute')");
    assert_eq!(due_after(&setup.app, ten_minutes), vec![web]);
    execute(&setup.app, "UPDATE jira_webhook SET expires_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+20 days')");
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());

    // The connection broke: its webhooks are not trusted, every 5 minutes.
    setup.atlassian_state(FIRST_ORG, "broken");
    assert_eq!(due_after(&setup.app, ten_minutes), vec![web]);
    setup.atlassian_state(FIRST_ORG, "connected");
    assert_eq!(due_after(&setup.app, ten_minutes), Vec::<Id>::new());

    // A failing project is tried again after a minute, webhooks or not.
    execute(&setup.app, "UPDATE jira_project SET write_back_error = 'Jira answered with status 500'");
    assert_eq!(due_after(&setup.app, Duration::from_secs(2 * 60)), vec![web]);
}

#[tokio::test(flavor = "multi_thread")]
async fn data_center_reads_every_tied_project_every_five_minutes_and_sends_nothing_from_one_that_only_reads() {
    let setup = connected(small(false)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let web = id_of(&setup.app, "WEB");

    assert_eq!(number(&setup.app, "SELECT write_back FROM jira_project"), 0);
    assert_eq!(due_after(&setup.app, Duration::from_secs(60)), Vec::<Id>::new());
    assert_eq!(due_after(&setup.app, Duration::from_secs(6 * 60)), vec![web]);
    assert_eq!(shown_data_center(&setup).await, "polling");

    changes(&setup);
    let requests = round_reading(&setup, vec![web]).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");
    assert_eq!(changes(&setup), Vec::<String>::new());
    assert_eq!(text(&setup.app, "SELECT write_back_error FROM jira_project"), None);
}

async fn shown_data_center(setup: &Setup) -> String {
    let settings = setup.admin.get("/jira/settings").await;

    assert_eq!((settings["source"].as_str(), settings["webhook"]["live"].as_bool()), (Some("server"), Some(false)));
    setup.admin.get("/jira/write-back").await[0]["freshness"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_deleted_in_jira_stays_here() {
    let setup = registered().await;

    setup.fake.with(|upstream| upstream.issues.retain(|issue| issue.key != "WEB-5"));

    // Acknowledged and ignored: nothing is marked.
    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_deleted", "WEB-5")), Vec::<Id>::new());
    assert_eq!(marked(&setup.app), Vec::<String>::new());

    // Nor does a read of the project delete it.
    let requests = round_reading(&setup, vec![id_of(&setup.app, "WEB")]).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");
    assert_eq!(number(&setup.app, "SELECT count(*) FROM issue WHERE key = 'WEB-5'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_switched_off_for_jira_or_let_go_of_is_not_read() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    // The module switched off for the project: the settings do not say how it is kept in step.
    execute(&setup.app, &format!("INSERT INTO project_module_off (project_id, module_id) VALUES ({web}, 'jira')"));
    assert_eq!(setup.admin.get("/jira/write-back").await[0]["freshness"], Value::Null);
    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), Vec::<Id>::new());
    // Never read since the start, it would be due at once.
    assert_eq!(write_back::due_now(&setup.app, &HashMap::new()), Vec::<Id>::new());
    assert_eq!(round_reading(&setup, vec![web]).await, Vec::<String>::new());
    execute(&setup.app, &format!("DELETE FROM project_module_off WHERE project_id = {web}"));
    assert_eq!(write_back::due_now(&setup.app, &HashMap::new()), vec![web]);

    // Let go of.
    setup.admin.post("/jira/projects/WEB/release", json!({})).await;
    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), Vec::<Id>::new());
    assert_eq!(write_back::due_now(&setup.app, &HashMap::new()), Vec::<Id>::new());
    assert_eq!(round_reading(&setup, vec![web]).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_waiting_to_be_deleted_is_not_read() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    execute(&setup.app, &format!("UPDATE organization SET delete_after = '2099-01-01T00:00:00.000Z' WHERE id = {FIRST_ORG}"));

    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), Vec::<Id>::new());
    assert_eq!(write_back::due_now(&setup.app, &HashMap::new()), Vec::<Id>::new());
    assert_eq!(round_reading(&setup, vec![web]).await, Vec::<String>::new());
}

/// Organization 2, connected to its own site, which only reads its own Jira's WEB into THEIRS.
fn their_project(setup: &Setup) -> Id {
    let other = other_company(&setup.app, "Olga Other");
    let new = NewProject {
        key: "THEIRS".to_string(),
        name: "Theirs".to_string(),
        description: String::new(),
        board_mode: None,
        is_private: false,
        lead_id: None,
        template: None,
        language: None,
    };

    setup
        .app
        .write(other.user.actor(), |tx| {
            let id = create_project(tx, &other.user, &new)?.summary.id;

            tx.execute("INSERT INTO jira_project (project_id, remote_key, base_url) VALUES (?1, 'WEB', ?2)", (id, OTHER_SITE))?;
            tx.execute(
                "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, connected_at) VALUES (?1, 'connected', ?2, ?3, '2026-01-01')",
                (other.user.org, OTHER_CLOUD, OTHER_SITE),
            )?;

            Ok(id)
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organizations_projects_are_not_read_for_this_ones_delivery() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let theirs = their_project(&setup);

    // Organization 1's site names its WEB: only its own project is marked and due.
    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), vec![web]);
    assert_eq!(marked(&setup.app), vec!["WEB".to_string()]);

    let just_now: HashMap<Id, Instant> = [(web, Instant::now()), (theirs, Instant::now())].into_iter().collect();
    assert_eq!(write_back::due_now(&setup.app, &just_now), vec![web]);

    // And the other way round.
    assert_eq!(deliver(&setup.app, OTHER_CLOUD, &issue_event("jira:issue_updated", "WEB-2")), vec![theirs]);
    assert_eq!(write_back::due_now(&setup.app, &just_now), vec![theirs]);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organizations_deliveries_do_not_make_this_ones_silent_webhooks_work() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let theirs = their_project(&setup);

    // Organization 1's webhooks are registered but were never heard from; organization 2's
    // project was named just now.
    execute(&setup.app, &format!("UPDATE jira_project SET webhook_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE project_id = {theirs}"));

    assert!(due_after(&setup.app, Duration::from_secs(10 * 60)).contains(&web));
    assert_eq!(shown(&setup).await, ("polling".to_string(), false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_the_working_webhooks_do_not_cover_stays_on_the_five_minute_timer() {
    let setup = registered().await;
    // Tied after the webhooks were registered: their filter does not name it.
    let ops = setup
        .app
        .write(setup.admin.user.actor(), |tx| {
            let new = NewProject {
                key: "OPS".to_string(),
                name: "Operations".to_string(),
                description: String::new(),
                board_mode: None,
                is_private: false,
                lead_id: None,
                template: None,
                language: None,
            };
            let id = create_project(tx, &setup.admin.user, &new)?.summary.id;

            tx.execute("INSERT INTO jira_project (project_id, remote_key, base_url) VALUES (?1, 'OPS', ?2)", (id, SITE))?;

            Ok(id)
        })
        .unwrap();

    heard(&setup);

    assert_eq!(due_after(&setup.app, Duration::from_secs(10 * 60)), vec![ops]);
    assert_eq!(shown(&setup).await, ("webhooks".to_string(), true));

    let listed = setup.admin.get("/jira/write-back").await;
    let ops_shown = listed.as_array().unwrap().iter().find(|project| project["projectKey"] == "OPS").cloned().unwrap();

    assert_eq!(ops_shown["freshness"], "polling");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_during_an_import_of_the_project_asks_again_for_the_round_after() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    execute(
        &setup.app,
        &format!(
            "INSERT INTO jira_job (kind, project_key, state, org_id, project_id, started_by, created_at)
             VALUES ('api', 'WEB', 'running', {FIRST_ORG}, {web}, {}, '2026-01-01T00:00:00.000Z')",
            setup.admin.user.id
        ),
    );

    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_updated", "WEB-2")), vec![web]);

    let due = due_after(&setup.app, Duration::ZERO);
    assert_eq!(due, vec![web]);

    // The import reads it anyway: not read alongside it, but asked for again.
    let requests = round_reading(&setup, due).await;

    assert!(!searched_for(&requests, "WEB"), "WEB was read during its import: {requests:?}");
    assert_eq!(marked(&setup.app), vec!["WEB".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_only_reads_jira_is_not_read_from_a_file_or_another_site() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    for (base_url, refusal) in [("", "came from a file"), (OTHER_SITE, "is not read from another site")] {
        execute(&setup.app, &format!("UPDATE jira_project SET base_url = '{base_url}', write_back_error = NULL"));

        let requests = round_reading(&setup, vec![web]).await;

        assert!(!searched_for(&requests, "WEB"), "WEB was read from {base_url:?}: {requests:?}");
        assert!(
            text(&setup.app, "SELECT write_back_error FROM jira_project").is_some_and(|error| error.contains(refusal)),
            "{base_url:?}: {:?}",
            text(&setup.app, "SELECT write_back_error FROM jira_project")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_is_not_read_does_not_show_why_its_last_read_failed() {
    let setup = registered().await;

    execute(&setup.app, &format!("UPDATE jira_project SET base_url = '{OTHER_SITE}', write_back_error = 'Jira answered with status 500'"));

    let listed = setup.admin.get("/jira/write-back").await;

    assert_eq!(listed[0]["freshness"], "never");
    assert_eq!(listed[0]["error"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_of_a_project_that_only_reads_jira_keeps_its_order_here() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let order = |app: &App| -> Vec<String> {
        app.read(|connection| {
            query_all(
                connection,
                &format!("SELECT key FROM issue WHERE project_id = {web} ORDER BY rank, number"),
                [],
                |row| row.get(0),
            )
        })
        .unwrap()
    };
    let before = order(&setup.app);

    // Jira's order is another one, and nothing here is waiting to be sent.
    setup.fake.with(|upstream| upstream.order = before.iter().rev().cloned().collect());
    assert_eq!(number(&setup.app, "SELECT count(*) FROM jira_dirty"), 0);

    let requests = round_reading(&setup, vec![web]).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");
    // Read through the one client whose site was checked.
    assert_eq!(requests.iter().filter(|request| request.contains("/serverInfo")).count(), 1, "{requests:?}");
    assert_eq!(order(&setup.app), before);
    assert_eq!(text(&setup.app, "SELECT write_back_error FROM jira_project"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_deleted_here_of_a_project_that_only_reads_jira_does_not_come_back() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let issue = number(&setup.app, "SELECT id FROM issue WHERE key = 'WEB-5'");
    let sprint = number(&setup.app, &format!("SELECT id FROM sprint WHERE project_id = {web} AND name = 'Sprint 3'"));
    let admin = setup.admin.user.clone();

    setup
        .app
        .write(admin.actor(), |tx| {
            delete_issue(tx, issue)?;
            delete_sprint(tx, &admin, sprint)
        })
        .unwrap();
    // And both changed in Jira since.
    setup.fake.with(|upstream| {
        let issue = upstream.issue("WEB-5");

        issue.summary = "Changed in Jira".to_string();
        issue.updated = common::local("04-02T10:00");
        upstream.projects[0].sprints.iter_mut().find(|sprint| sprint.name == "Sprint 3").unwrap().goal = "Changed in Jira".to_string();
    });

    let requests = round_reading(&setup, vec![web]).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");

    let gone = |setup: &Setup| {
        assert_eq!(number(&setup.app, "SELECT count(*) FROM issue WHERE key = 'WEB-5'"), 0);
        assert_eq!(number(&setup.app, &format!("SELECT count(*) FROM sprint WHERE project_id = {web} AND name = 'Sprint 3'")), 0);
        assert_eq!(text(&setup.app, "SELECT write_back_error FROM jira_project"), None);
    };

    gone(&setup);
    // Nor at the next round.
    round_reading(&setup, vec![web]).await;
    gone(&setup);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_of_a_project_let_go_of_or_now_sending_its_changes_does_not_start() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let pull = || async {
        let app = setup.app.clone();

        setup.fake.take_requests();
        let pulled = tokio::task::spawn_blocking(move || push::pull_only(&app, web, "WEB").unwrap()).await.unwrap();

        (pulled, setup.fake.take_requests())
    };

    // Its changes go to Jira now: the round that sends them reads it.
    execute(&setup.app, "UPDATE jira_project SET write_back = 1");
    assert_eq!(pull().await, (false, Vec::<String>::new()));

    // Let go of.
    execute(&setup.app, "UPDATE jira_project SET write_back = 0");
    execute(&setup.app, &format!("DELETE FROM jira_project WHERE project_id = {web}"));
    assert_eq!(pull().await, (false, Vec::<String>::new()));
    assert_eq!(number(&setup.app, "SELECT count(*) FROM jira_project"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_only_reads_jira_is_read_in_the_name_of_whoever_of_its_people_still_owns_the_organization() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let (admin, member) = (setup.admin.user.id, setup.member.user.id);

    // Whoever switched its sending on once and whoever imported it last are members only now;
    // whoever connected the organization owns it.
    execute(
        &setup.app,
        &format!(
            "UPDATE jira_project SET write_back_by = {member};
             UPDATE jira_job SET started_by = {member};
             UPDATE atlassian_connection SET connected_by = {admin};"
        ),
    );
    // Something new in Jira, made here in the name of whoever the project is read as.
    setup.fake.with(|upstream| {
        upstream.projects[0].versions.push(common::fake::FakeVersion { name: "9.9".to_string(), ..Default::default() })
    });

    let requests = round_reading(&setup, vec![web]).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");
    assert_eq!(text(&setup.app, "SELECT write_back_error FROM jira_project"), None);
    assert_eq!(
        number(&setup.app, &format!("SELECT actor_id FROM event WHERE kind = 'version.created' AND project_id = {web} ORDER BY id DESC LIMIT 1")),
        admin
    );

    // Nobody of them owns it any more: the read is refused, and says why.
    execute(&setup.app, &format!("UPDATE org_member SET role = 'member' WHERE org_id = {FIRST_ORG}"));

    let requests = round_reading(&setup, vec![web]).await;

    assert!(!searched_for(&requests, "WEB"), "WEB was read: {requests:?}");
    assert!(
        text(&setup.app, "SELECT write_back_error FROM jira_project").is_some_and(|error| error.contains("owns it any more")),
        "{:?}",
        text(&setup.app, "SELECT write_back_error FROM jira_project")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_started_while_the_worker_reads_a_project_that_only_reads_jira_waits_for_that_read() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    // The worker is reading WEB, which only reads Jira; an owner starts an import of it meanwhile.
    let reading = write_back::start_reading(web, || Ok(true)).unwrap().expect("a read");
    let job = setup.admin.post("/jira/import", json!({ "projectKey": "WEB" })).await;

    tokio::time::sleep(Duration::from_millis(300)).await;
    let requests = setup.fake.take_requests();
    assert!(!searched_for(&requests, "WEB"), "WEB was imported while the worker read it: {requests:?}");
    assert_eq!(setup.admin.get(&format!("/jira/jobs/{}", job["id"])).await["state"], "queued");

    // And the read that comes while the import waits or runs does not start: the round after reads it.
    drop(reading);
    let finished = setup.admin.finished(&job).await;
    assert_eq!(finished["state"], "done", "{finished}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_import_that_switching_sending_on_starts_waits_for_a_read_of_the_project_under_way() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    // The worker is reading WEB; an owner switches sending its changes to Jira on meanwhile. That
    // import's job names the project, not only its key in Jira.
    let reading = write_back::start_reading(web, || Ok(true)).unwrap().expect("a read");
    setup.fake.take_requests();
    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    let job = setup.admin.get("/jira/jobs").await[0].clone();
    assert_eq!(number(&setup.app, &format!("SELECT project_id FROM jira_job WHERE id = {}", job["id"])), web);

    tokio::time::sleep(Duration::from_millis(300)).await;
    let requests = setup.fake.take_requests();
    assert!(!searched_for(&requests, "WEB"), "WEB was imported while the worker read it: {requests:?}");
    assert_eq!(setup.admin.get(&format!("/jira/jobs/{}", job["id"])).await["state"], "queued");

    drop(reading);
    let finished = setup.admin.finished(&job).await;
    assert_eq!(finished["state"], "done", "{finished}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_waits_to_start_while_an_import_of_the_project_is_queued_does_not_start() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");

    // Nothing can start reading while this is held; the read is asked for meanwhile.
    let held = write_back::letting_go(web);
    let app = setup.app.clone();
    setup.fake.take_requests();
    let pulling = tokio::task::spawn_blocking(move || push::pull_only(&app, web, "WEB").unwrap());

    tokio::time::sleep(Duration::from_millis(200)).await;
    // An import is queued before the read starts: it sees the job, which an import that waited
    // for nobody reading would not stop once it runs.
    execute(
        &setup.app,
        &format!(
            "INSERT INTO jira_job (kind, project_key, state, org_id, project_id, started_by, created_at)
             VALUES ('api', 'WEB', 'queued', {FIRST_ORG}, NULL, {}, '2026-01-01T00:00:00.000Z')",
            setup.admin.user.id
        ),
    );
    drop(held);

    assert!(!pulling.await.unwrap());
    let requests = setup.fake.take_requests();
    assert!(!searched_for(&requests, "WEB"), "WEB was read with an import of it queued: {requests:?}");
    assert_eq!(marked(&setup.app), vec!["WEB".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_clash_a_delivery_leads_to_shows_in_the_sync_status_without_a_job() {
    let setup = registered().await;
    let web = id_of(&setup.app, "WEB");
    let jobs = number(&setup.app, "SELECT count(*) FROM jira_job");
    let admin = setup.admin.user.clone();

    // An issue made here before TEAM-85 holds the key Jira gives its next issue, WEB-10.
    let made = setup
        .app
        .write(admin.actor(), |tx| {
            hub_app::services::issues::create_issue(
                tx,
                FIRST_ORG,
                &hub_core::NewIssue {
                    project_key: "WEB".to_string(),
                    fields: hub_core::IssuePatch { summary: Some("Made here".to_string()), ..Default::default() },
                },
            )
        })
        .unwrap();

    assert_eq!(text(&setup.app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100000"));
    common::numbered_the_old_way(&setup.app, made, 10);
    setup.fake.with(|upstream| {
        upstream.issues.push(common::fake::FakeIssue {
            key: "WEB-10".to_string(),
            kind: "Story".to_string(),
            status: "Open".to_string(),
            summary: "Jira's own".to_string(),
            priority: Some("Medium".to_string()),
            created: common::local("04-02T10:00"),
            updated: common::local("04-02T10:00"),
            ..Default::default()
        });
    });

    // Jira's webhook names it; the worker's next round reads the project, as nobody watches.
    assert_eq!(deliver(&setup.app, CLOUD_ID, &issue_event("jira:issue_created", "WEB-10")), vec![web]);

    let requests = round_reading(&setup, due_after(&setup.app, Duration::ZERO)).await;

    assert!(searched_for(&requests, "WEB"), "WEB was not read: {requests:?}");
    assert_eq!(text(&setup.app, "SELECT summary FROM issue WHERE key = 'WEB-10'").as_deref(), Some("Made here"));
    assert_eq!(number(&setup.app, "SELECT count(*) FROM jira_job"), jobs);

    let listed = setup.admin.get("/jira/write-back").await;

    assert_eq!(
        listed[0]["clashes"].as_array().map(|clashes| clashes.iter().map(|clash| (clash["remoteKey"].clone(), clash["issueKey"].clone(), clash["summary"].clone())).collect::<Vec<_>>()),
        Some(vec![(json!("WEB-10"), json!("WEB-10"), json!("Made here"))]),
        "{listed}"
    );
}
