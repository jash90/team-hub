//! What changes here goes to Jira: every kind of change, once, and only where it was asked for.
mod common;

use common::{connected, fake, small, Setup};
use fake::OWN;
use hub_app::access::ProjectAccess;
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::{
    add_attachment, add_comment, add_link, add_worklog, create_issue, delete_comment, delete_issue, delete_link, move_issue, update_comment,
    update_issue, MoveRequest,
};
use hub_app::services::account_deletion;
use hub_app::services::projects::{add_component, update_component, ComponentInput};
use hub_app::services::sprints::{complete_sprint, create_sprint, start_sprint, update_sprint, SprintInput};
use hub_app::services::versions::{create_version, delete_version, update_version, VersionInput};
use hub_app::{Actor, ApiResult, App};
use hub_core::{Id, IssuePatch, LinkType, NewIssue, ProjectRole};
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::users::{create_user, NewUser};
use hub_mod_jira::push;
use serde_json::{json, Value};
use std::collections::HashMap;

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn list(app: &App, sql: &str) -> Vec<String> {
    app.read(|connection| query_all(connection, sql, [], |row| row.get(0))).unwrap()
}

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

fn id_of(app: &App, key: &str) -> Id {
    count(app, &format!("SELECT id FROM issue WHERE key = '{key}'"))
}

fn named(app: &App, table: &str, name: &str) -> Id {
    count(app, &format!("SELECT id FROM {table} WHERE name = '{name}'"))
}

fn summary(app: &App, key: &str) -> String {
    text(app, &format!("SELECT summary FROM issue WHERE key = '{key}'")).unwrap_or_default()
}

fn problems(app: &App) -> Vec<String> {
    list(app, "SELECT subject || ': ' || reason FROM jira_problem ORDER BY id")
}

fn conflicts(app: &App) -> Vec<String> {
    list(app, "SELECT i.key || ' ' || c.field || ' ' || c.local || ' ' || c.remote FROM jira_conflict c JOIN issue i ON i.id = c.issue_id ORDER BY 1")
}

fn access(app: &App) -> ProjectAccess {
    let (id, key): (i64, String) =
        app.read(|connection| Ok(connection.query_row("SELECT id, key FROM project", [], |row| Ok((row.get(0)?, row.get(1)?)))?)).unwrap();

    ProjectAccess { id, key, role: ProjectRole::Admin }
}

fn titled(summary: &str) -> IssuePatch {
    IssuePatch { summary: Some(summary.to_string()), ..Default::default() }
}

/// A round of the worker, with its sessions made anew; `pulling` also brings Jira's changes.
async fn round(app: &App, pulling: bool) -> Option<String> {
    let app = app.clone();

    tokio::task::spawn_blocking(move || {
        push::round(&app, &mut HashMap::new(), &|_| pulling).unwrap();
        text(&app, "SELECT write_back_error FROM jira_project")
    })
    .await
    .unwrap()
}

async fn sent(app: &App) {
    assert_eq!(round(app, false).await, None);
}

async fn last_job(setup: &Setup) -> Value {
    let jobs = setup.admin.get("/jira/jobs").await;

    setup.admin.finished(&jobs[0]).await
}

/// The small project, imported, with its changes going to Jira.
async fn on() -> Setup {
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(conflicts(&setup.app), Vec::<String>::new());
    assert_eq!(problems(&setup.app), Vec::<String>::new());

    setup
}

async fn switch_on(setup: &Setup) {
    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;

    let job = last_job(setup).await;

    assert_eq!(job["state"], "done", "{job}");
}

/// The changes Jira was asked for since the last call.
fn writes(setup: &Setup) -> Vec<String> {
    bodies(setup).into_iter().map(|(call, _)| call).filter(|call| !call.starts_with("GET") && !call.ends_with("search/jql")).collect()
}

fn bodies(setup: &Setup) -> Vec<(String, Value)> {
    setup.fake.with(|upstream| std::mem::take(&mut upstream.writes))
}

fn there<T>(setup: &Setup, key: &str, read: impl FnOnce(&fake::FakeIssue) -> T) -> T {
    setup.fake.with(|upstream| read(upstream.issue(key)))
}

fn change<T>(setup: &Setup, work: impl FnOnce(&hub_app::Tx) -> ApiResult<T>) -> T {
    setup.app.write(setup.admin.user.actor(), work).unwrap()
}

fn edit(setup: &Setup, key: &str, patch: &IssuePatch) {
    let id = id_of(&setup.app, key);

    change(setup, |tx| update_issue(tx, id, patch));
}

async fn create(setup: &Setup, fields: IssuePatch) -> ApiResult<Id> {
    let (app, actor) = (setup.app.clone(), setup.admin.user.actor());

    tokio::task::spawn_blocking(move || {
        app.write_creating(actor, |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields: fields.clone() })
        })
    })
    .await
    .unwrap()
}

/// Nothing is left to send, and neither side has anything the other does not.
async fn in_step(setup: &Setup) {
    writes(setup);
    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(writes(setup), Vec::<String>::new());
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_dirty"), 0);
    assert_eq!(conflicts(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_to_jira_unless_it_is_switched_on() {
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    edit(&setup, "WEB-2", &titled("Edited here"));
    change(&setup, |tx| add_comment(tx, id_of(&setup.app, "WEB-2"), "Only here"));
    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(writes(&setup), Vec::<String>::new());

    // A new issue needs no key from Jira: it takes one of the separate range, which Jira does not
    // give (TEAM-85).
    create(&setup, titled("New")).await.unwrap();
    assert_eq!(summary(&setup.app, "WEB-100000"), "New");
    assert_eq!(writes(&setup), Vec::<String>::new());
}

/// Changes go to Jira in the name of the owner who switched sending on, while they own the
/// organization (TEAM-62); being the instance's administrator is not enough.
#[tokio::test(flavor = "multi_thread")]
async fn changes_go_to_jira_only_while_whoever_switched_it_on_owns_the_organization() {
    let setup = on().await;
    let ada = setup.admin.user.id;

    setup.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'member' WHERE user_id = ?1", [ada])?)).unwrap();
    edit(&setup, "WEB-2", &titled("Edited here"));
    assert_eq!(
        round(&setup.app, false).await.as_deref(),
        Some("Whoever switched on sending changes to Jira no longer owns the organization; switch it on again"),
        "the instance's administrator who no longer owns the organization sends nothing"
    );
    assert_eq!(writes(&setup), Vec::<String>::new());

    // An owner again, who switches it on again, as the message says.
    setup.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'owner' WHERE user_id = ?1", [ada])?)).unwrap();
    switch_on(&setup).await;
    sent(&setup.app).await;
}

/// Whoever switched sending on must still be in the organization (TEAM-62): one who left it, or
/// was taken out of it, sends nothing in its name.
#[tokio::test(flavor = "multi_thread")]
async fn changes_go_to_jira_only_while_whoever_switched_it_on_is_in_the_organization() {
    let setup = on().await;
    let ada = setup.admin.user.id;

    setup.app.db.write(|tx| Ok(tx.execute("DELETE FROM org_member WHERE user_id = ?1", [ada])?)).unwrap();
    edit(&setup, "WEB-2", &titled("Edited here"));
    assert_eq!(
        round(&setup.app, false).await.as_deref(),
        Some("Whoever switched on sending changes to Jira no longer owns the organization; switch it on again")
    );
    assert_eq!(writes(&setup), Vec::<String>::new());
}

/// Jira is asked for a person's account by address only while they are one of the organization's
/// people (TEAM-62). Somebody taken out of it is not looked up in its Jira; one whose account it
/// knew stays on the issue there too, as here.
#[tokio::test(flavor = "multi_thread")]
async fn somebody_taken_out_of_the_organization_is_not_looked_up_in_jira_but_keeps_the_account_it_knew() {
    let setup = on().await;
    let app = &setup.app;
    setup.fake.with(|upstream| {
        // First, so that the first page of a search finds her.
        upstream.users.insert(0, fake::FakeUser { account: "acc-nina".to_string(), name: "Nina New".to_string(), email: Some("nina@example.com".to_string()) })
    });
    let new = NewUser { name: "Nina New".to_string(), email: "nina@example.com".to_string(), password: None, role: None };
    let nina = change(&setup, |tx| create_user(tx, FIRST_ORG, OrgRole::Member, &new)).id;
    let marek = setup.member.user.id;
    let out = |user_id: Id| app.db.write(|tx| Ok(tx.execute("DELETE FROM org_member WHERE user_id = ?1", [user_id])?)).unwrap();

    // Given WEB-7 while a member, taken out before the change went out.
    edit(&setup, "WEB-7", &IssuePatch { assignee_id: Some(Some(nina)), ..Default::default() });
    out(nina);
    round(app, false).await;
    assert_ne!(there(&setup, "WEB-7", |issue| issue.assignee.clone()).as_deref(), Some("acc-nina"));
    assert_eq!(problems(app), ["assignee: Nina New has no account in Jira that is known here"]);
    assert_eq!(count(app, &format!("SELECT count(*) FROM jira_user WHERE user_id = {nina}")), 0, "nothing learnt of her");

    // Her account deleted (TEAM-184), what is said of the issue does not name her any more, nor after the next round.
    account_deletion::delete_for(app, "nina@example.com", &[]).expect("she has no password, so the administrator deletes it");
    assert_eq!(problems(app), ["assignee: Deleted account has no account in Jira that is known here"]);
    round(app, false).await;
    assert_eq!(problems(app), ["assignee: Deleted account has no account in Jira that is known here"]);

    edit(&setup, "WEB-7", &IssuePatch { assignee_id: Some(Some(marek)), ..Default::default() });
    out(marek);
    round(app, false).await;
    assert_eq!(there(&setup, "WEB-7", |issue| issue.assignee.clone()).as_deref(), Some("acc-marek"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_of_a_project_whose_changes_go_to_jira_sends_nothing() {
    let setup = on().await;

    for full in [true, false] {
        setup.admin.import(json!({ "projectKey": "WEB", "full": full })).await;
    }

    sent(&setup.app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_dirty"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_field_of_an_issue_goes_to_jira() {
    let setup = on().await;
    let app = &setup.app;
    let type_id = named(app, "issue_type", "Bug");
    let patch = IssuePatch {
        summary: Some("Cart, again".to_string()),
        description: Some("## Goal\n\nA **worse** cart".to_string()),
        type_id: Some(type_id),
        priority: Some(1),
        assignee_id: Some(Some(setup.admin.user.id)),
        parent_key: Some(Some("WEB-9".to_string())),
        sprint_id: Some(Some(named(app, "sprint", "Sprint 3"))),
        version_id: Some(Some(named(app, "version", "1.1"))),
        points: Some(Some(8.0)),
        due_date: Some(Some("2024-05-01".to_string())),
        estimate_minutes: Some(Some(90)),
        labels: Some(vec!["mvp".to_string(), "new".to_string()]),
        component_ids: Some(vec![named(app, "component", "Payments")]),
        ..Default::default()
    };

    edit(&setup, "WEB-7", &patch);
    sent(app).await;
    assert_eq!(problems(app), Vec::<String>::new());
    there(&setup, "WEB-7", |issue| {
        assert_eq!(issue.summary, "Cart, again");
        assert_eq!(issue.description.as_ref().unwrap().adf["content"][0]["type"], "heading");
        assert_eq!(issue.kind, "Bug");
        assert_eq!(issue.assignee.as_deref(), Some("acc-ada"));
        assert_eq!(issue.parent.as_deref(), Some("WEB-9"));
        assert_eq!(issue.sprints, vec![43]);
        assert_eq!(issue.versions, vec!["1.1"]);
        assert_eq!(issue.points, Some(8.0));
        assert_eq!(issue.due.as_deref(), Some("2024-05-01"));
        assert_eq!(issue.estimate, Some(5400));
        assert_eq!(issue.labels, vec!["mvp", "new"]);
        assert_eq!(issue.components, vec!["Payments"]);
        assert_ne!(issue.priority.as_deref(), Some("Low"));
    });
    in_step(&setup).await;

    // And all of it away again.
    let none = IssuePatch {
        description: Some(String::new()),
        assignee_id: Some(None),
        parent_key: Some(None),
        sprint_id: Some(None),
        version_id: Some(None),
        points: Some(None),
        due_date: Some(None),
        estimate_minutes: Some(None),
        labels: Some(vec![]),
        component_ids: Some(vec![]),
        ..Default::default()
    };

    edit(&setup, "WEB-7", &none);
    sent(app).await;
    assert_eq!(problems(app), Vec::<String>::new());
    there(&setup, "WEB-7", |issue| {
        assert!(issue.description.is_none());
        assert_eq!((issue.assignee.as_ref(), issue.parent.as_ref(), issue.points, issue.due.as_ref()), (None, None, None, None));
        assert!(issue.sprints.is_empty() && issue.versions.is_empty() && issue.labels.is_empty() && issue.components.is_empty());
        assert_eq!(issue.estimate.unwrap_or(0), 0);
    });
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_changed_is_sent_and_what_jira_changed_meanwhile_is_kept() {
    let setup = on().await;

    setup.fake.with(|upstream| {
        let issue = upstream.issue("WEB-7");

        issue.labels.push("from-jira".to_string());
        issue.due = Some("2024-06-01".to_string());
        issue.updated = common::local("04-02T10:00");
    });
    edit(&setup, "WEB-7", &titled("Edited here"));
    sent(&setup.app).await;

    let edits: Vec<(String, Value)> = bodies(&setup).into_iter().filter(|(call, _)| call.starts_with("PUT")).collect();

    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].1["fields"], json!({ "summary": "Edited here" }));
    there(&setup, "WEB-7", |issue| assert_eq!((issue.summary.as_str(), issue.labels.len()), ("Edited here", 1)));
    assert_eq!(text(&setup.app, "SELECT due_date FROM issue WHERE key = 'WEB-7'").as_deref(), Some("2024-06-01"));
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_goes_through_jiras_workflow() {
    let setup = on().await;
    let app = &setup.app;

    edit(&setup, "WEB-7", &IssuePatch { status_id: Some(named(app, "status", "In Review")), ..Default::default() });
    sent(app).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.status, "In Review"));
    assert_eq!(problems(app), Vec::<String>::new());
    // One change of status, not one of ours and one brought back from Jira.
    assert_eq!(count(app, &format!("SELECT count(*) FROM change WHERE field = 'status' AND issue_id = {}", id_of(app, "WEB-7"))), 1);
    in_step(&setup).await;

    // A step the workflow does not have is a person's matter, and said once.
    setup.fake.with(|upstream| upstream.unreachable.push("Done".to_string()));
    edit(
        &setup,
        "WEB-7",
        &IssuePatch { status_id: Some(named(app, "status", "Done")), summary: Some("Also this".to_string()), ..Default::default() },
    );
    sent(app).await;
    there(&setup, "WEB-7", |issue| assert_eq!((issue.status.as_str(), issue.summary.as_str()), ("In Review", "Also this")));
    assert_eq!(problems(app).len(), 1, "{:?}", problems(app));
    assert_eq!(text(app, "SELECT s.name FROM issue i JOIN status s ON s.id = i.status_id WHERE i.key = 'WEB-7'").as_deref(), Some("Done"));
    writes(&setup);
    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());

    // Once there is a way, it can be tried again.
    setup.fake.with(|upstream| upstream.unreachable.clear());

    let problem = count(app, "SELECT id FROM jira_problem");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    sent(app).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.status, "Done"));
    assert_eq!(problems(app), Vec::<String>::new());
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_jira_refuses_does_not_hold_up_the_others() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.refused_fields.push("duedate".to_string()));
    edit(&setup, "WEB-7", &IssuePatch { due_date: Some(Some("2024-05-01".to_string())), points: Some(Some(3.0)), ..titled("Edited here") });
    sent(&setup.app).await;
    there(&setup, "WEB-7", |issue| assert_eq!((issue.summary.as_str(), issue.points, issue.due.as_ref()), ("Edited here", Some(3.0), None)));

    let said = problems(&setup.app);

    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("due: "), "{said:?}");
    // The value stays here: an import does not take it back.
    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(text(&setup.app, "SELECT due_date FROM issue WHERE key = 'WEB-7'").as_deref(), Some("2024-05-01"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_description_with_what_markdown_cannot_hold_is_left_alone() {
    let setup = on().await;

    setup.fake.with(|upstream| {
        upstream.issue("WEB-7").description = Some(fake::Text::new(
            json!({ "type": "doc", "version": 1, "content": [
                { "type": "expand", "attrs": { "title": "More" }, "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Inside" }] }] },
                { "type": "paragraph", "content": [{ "type": "text", "text": "Text" }] },
            ] }),
            "",
        ));
        upstream.issue("WEB-7").updated = common::local("04-02T10:00");
    });
    assert_eq!(round(&setup.app, true).await, None);
    edit(&setup, "WEB-7", &IssuePatch { description: Some("Another text".to_string()), ..Default::default() });
    sent(&setup.app).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.description.as_ref().unwrap().adf["content"][0]["type"], "expand"));
    assert_eq!(problems(&setup.app).len(), 1, "{:?}", problems(&setup.app));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_issue_has_the_key_jira_gave_it_and_then_all_its_fields() {
    let setup = on().await;
    let app = &setup.app;
    let fields = IssuePatch {
        description: Some("A text".to_string()),
        type_id: Some(named(app, "issue_type", "Story")),
        parent_key: Some(Some("WEB-9".to_string())),
        points: Some(Some(2.0)),
        sprint_id: Some(Some(named(app, "sprint", "Sprint 2"))),
        status_id: Some(named(app, "status", "In Progress")),
        labels: Some(vec!["fresh".to_string()]),
        ..titled("Made here")
    };

    // Jira is ahead of what is known here.
    setup.fake.with(|upstream| {
        let mut other = upstream.issue("WEB-9").clone();

        other.key = "WEB-30".to_string();
        upstream.issues.push(other);
    });

    let id = create(&setup, fields).await.unwrap();

    assert_eq!(id, id_of(app, "WEB-31"));
    there(&setup, "WEB-31", |issue| assert_eq!((issue.summary.as_str(), issue.status.as_str()), ("Made here", "Open")));
    sent(app).await;
    there(&setup, "WEB-31", |issue| {
        assert_eq!((issue.status.as_str(), issue.points, issue.sprints.as_slice()), ("In Progress", Some(2.0), [42].as_slice()));
        assert_eq!((issue.parent.as_deref(), issue.labels.as_slice()), (Some("WEB-9"), ["fresh".to_string()].as_slice()));
    });
    assert_eq!(problems(app), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM jira_creation"), 0);
    in_step(&setup).await;
    assert_eq!(count(app, "SELECT count(*) FROM issue WHERE summary = 'Made here'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_creation_jira_refuses_makes_nothing_anywhere() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.refused_fields.push("labels".to_string()));

    let error = create(&setup, IssuePatch { labels: Some(vec!["fresh".to_string()]), ..titled("Made here") }).await.unwrap_err();

    assert!(error.message.contains("appropriate screen"), "{}", error.message);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue"), 7);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_creation"), 0);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_creation_whose_answer_is_lost_makes_one_issue() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.lost_answers.push("/issue".to_string()));
    create(&setup, titled("Made here")).await.unwrap();
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 8);
    assert_eq!(summary(&setup.app, "WEB-10"), "Made here");
    sent(&setup.app).await;
    in_step(&setup).await;
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue"), 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_creation_without_jira_is_refused() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.failures = vec![(503, None); 12]);
    assert!(create(&setup, titled("Made here")).await.is_err());
    setup.fake.with(|upstream| upstream.failures.clear());
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue"), 7);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 7);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_creation"), 0);

    // And by a way that cannot ask Jira.
    let project = NewIssue { project_key: "WEB".to_string(), fields: titled("Made here") };

    assert!(setup.app.write(setup.admin.user.actor(), |tx| create_issue(tx, hub_app::services::orgs::FIRST_ORG, &project)).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_go_to_jira_once() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");
    let comment = change(&setup, |tx| add_comment(tx, id, "Written **here**"));

    sent(app).await;
    sent(app).await;
    there(&setup, "WEB-7", |issue| {
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].author, OWN);
        // The account is not the author's: the text says whose it is.
        assert!(issue.comments[0].body.adf.to_string().contains("Ada Admin"), "{}", issue.comments[0].body.adf);
    });
    in_step(&setup).await;
    assert_eq!(list(app, &format!("SELECT body FROM comment WHERE issue_id = {id}")), vec!["Written **here**"]);

    change(&setup, |tx| update_comment(tx, &setup.admin.user, comment.id, "Written anew"));
    sent(app).await;
    there(&setup, "WEB-7", |issue| {
        assert_eq!(issue.comments.len(), 1);
        assert!(issue.comments[0].body.adf.to_string().contains("Written anew"));
    });
    in_step(&setup).await;
    assert_eq!(list(app, &format!("SELECT body FROM comment WHERE issue_id = {id}")), vec!["Written anew"]);

    // What is deleted here stays in Jira, and does not come back.
    change(&setup, |tx| delete_comment(tx, &setup.admin.user, comment.id));
    sent(app).await;
    in_step(&setup).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.comments.len(), 1));
    assert_eq!(count(app, &format!("SELECT count(*) FROM comment WHERE issue_id = {id}")), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_sent_without_an_answer_is_not_sent_again() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");

    change(&setup, |tx| add_comment(tx, id, "A comment"));
    setup.fake.with(|upstream| upstream.lost_answers.push("/comment".to_string()));
    assert!(round(app, false).await.is_some());
    change(&setup, |tx| add_worklog(tx, id, 30, Some("2024-04-02T10:00:00.000Z"), "Work"));
    setup.fake.with(|upstream| upstream.lost_answers.push("/worklog".to_string()));
    assert!(round(app, false).await.is_some());
    change(&setup, |tx| add_attachment(app, tx, id, "notes.txt", "text/plain", b"some notes"));
    setup.fake.with(|upstream| upstream.lost_answers.push("/attachments".to_string()));
    assert!(round(app, false).await.is_some());
    // All is well again only once Jira was read.
    assert!(round(app, false).await.is_some());
    there(&setup, "WEB-7", |issue| assert_eq!((issue.comments.len(), issue.worklogs.len(), issue.attachments.len()), (1, 1, 1)));
    setup.fake.take_requests();
    assert_eq!(round(app, true).await, None);
    // The file Jira has is the one sent from here: it is not downloaded, nor listed as Jira's.
    assert_eq!(
        setup.fake.take_requests().into_iter().filter(|request| request.contains("/attachment/content/")).collect::<Vec<_>>(),
        Vec::<String>::new()
    );
    in_step(&setup).await;
    assert_eq!(count(app, &format!("SELECT count(*) FROM comment WHERE issue_id = {id}")), 1);
    assert_eq!(count(app, &format!("SELECT count(*) FROM worklog WHERE issue_id = {id}")), 1);
    assert_eq!(count(app, &format!("SELECT count(*) FROM attachment WHERE issue_id = {id}")), 1);
    assert_eq!(count(app, &format!("SELECT count(*) FROM issue WHERE id = {id} AND description LIKE '%Attachments in Jira%'")), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_item WHERE remote_id LIKE 'sending:%'"), 0);

    // An edit can be sent again: it says what there is to be.
    setup.fake.with(|upstream| upstream.lost_answers.push("/issue/WEB-7".to_string()));
    edit(&setup, "WEB-7", &titled("Edited here"));
    sent(app).await;
    in_step(&setup).await;
    assert_eq!(summary(app, "WEB-7"), "Edited here");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_calendar_day_worklog_is_sent_once_at_utc_midnight() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");
    change(&setup, |tx| add_worklog(tx, id, 45, Some("2024-04-02"), "Reading"));
    sent(app).await;
    in_step(&setup).await;
    there(&setup, "WEB-7", |issue| {
        assert_eq!(issue.worklogs.len(), 1);
        assert_eq!(issue.worklogs[0].started, "2024-04-02T00:00:00.000+0000");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn work_files_and_links_go_to_jira() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");

    change(&setup, |tx| add_worklog(tx, id, 45, Some("2024-04-02T10:00:00.000Z"), "Reading"));
    change(&setup, |tx| add_attachment(app, tx, id, "notes.txt", "text/plain", b"some notes"));
    change(&setup, |tx| add_link(tx, &setup.admin.user, id, LinkType::Blocks, "WEB-9"));
    sent(app).await;
    assert_eq!(problems(app), Vec::<String>::new());
    there(&setup, "WEB-7", |issue| {
        assert_eq!(issue.worklogs.iter().map(|worklog| worklog.seconds).collect::<Vec<_>>(), vec![2700]);
        assert_eq!(issue.worklogs[0].started, "2024-04-02T10:00:00.000+0000");
        assert_eq!(issue.attachments, vec![("notes.txt".to_string(), 10)]);
        assert!(issue.links.contains(&("Blocks".to_string(), true, "WEB-9".to_string())), "{:?}", issue.links);
    });
    in_step(&setup).await;
    assert_eq!(count(app, &format!("SELECT count(*) FROM worklog WHERE issue_id = {id}")), 1);
    assert_eq!(count(app, &format!("SELECT count(*) FROM attachment WHERE issue_id = {id}")), 1);
    // The file is here: the description does not name it as one that is only in Jira.
    assert!(!text(app, "SELECT description FROM issue WHERE key = 'WEB-7'").unwrap().contains("notes.txt"));

    // A link taken away here goes in Jira too; one only Jira could have stays.
    let link = count(app, &format!("SELECT id FROM issue_link WHERE source_id = {id} AND type = 'blocks'"));

    change(&setup, |tx| delete_link(tx, &setup.admin.user, link));
    sent(app).await;
    there(&setup, "WEB-7", |issue| {
        assert!(!issue.links.iter().any(|(_, _, other)| other == "WEB-9"), "{:?}", issue.links);
        assert_eq!(issue.links.len(), 3);
    });
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sprints_versions_and_components_go_to_jira() {
    let setup = on().await;
    let app = &setup.app;
    let access = access(app);
    let day = |text: &str| Some(text.to_string());

    let sprint = change(&setup, |tx| create_sprint(tx, &access, &SprintInput { name: day("Sprint 4"), goal: day("More"), ..Default::default() }));
    change(&setup, |tx| create_version(tx, &access, &VersionInput { name: day("2.0"), release_date: day("2024-09-01"), ..Default::default() }));
    change(&setup, |tx| add_component(tx, &access, &ComponentInput { name: day("Search"), description: day("Finding"), ..Default::default() }));
    edit(
        &setup,
        "WEB-7",
        &IssuePatch {
            sprint_id: Some(Some(sprint.id)),
            version_id: Some(Some(named(app, "version", "2.0"))),
            component_ids: Some(vec![named(app, "component", "Search")]),
            ..Default::default()
        },
    );
    sent(app).await;
    assert_eq!(problems(app), Vec::<String>::new());

    let made = setup.fake.with(|upstream| upstream.projects[0].sprints.last().cloned().unwrap());

    assert_eq!((made.name.as_str(), made.state.as_str(), made.goal.as_str()), ("Sprint 4", "future", "More"));
    there(&setup, "WEB-7", |issue| {
        assert_eq!((issue.sprints.as_slice(), issue.versions.as_slice()), ([made.id].as_slice(), ["2.0".to_string()].as_slice()));
        assert_eq!(issue.components, vec!["Search"]);
    });
    in_step(&setup).await;

    // Renamed, described, ended and started here.
    change(&setup, |tx| {
        update_version(tx, &setup.admin.user, named(app, "version", "2.0"), &VersionInput { name: day("2.1"), ..Default::default() })
    });
    change(&setup, |tx| {
        update_component(tx, &access, named(app, "component", "Search"), &ComponentInput { description: day("Finding it"), ..Default::default() })
    });
    change(&setup, |tx| update_sprint(tx, &setup.admin.user, sprint.id, &SprintInput { name: day("Sprint four"), ..Default::default() }));
    change(&setup, |tx| complete_sprint(tx, &setup.admin.user, named(app, "sprint", "Sprint 2"), Some(sprint.id)));
    change(&setup, |tx| {
        start_sprint(
            tx,
            &setup.admin.user,
            sprint.id,
            &SprintInput { start_date: day("2024-04-02"), end_date: day("2024-04-16"), ..Default::default() },
        )
    });
    sent(app).await;
    assert_eq!(problems(app), Vec::<String>::new());
    setup.fake.with(|upstream| {
        let project = &upstream.projects[0];
        let state = |id: i64| project.sprints.iter().find(|sprint| sprint.id == id).unwrap();

        assert_eq!((state(42).state.as_str(), state(made.id).state.as_str(), state(made.id).name.as_str()), ("closed", "active", "Sprint four"));
        assert_eq!(project.versions.last().unwrap().name, "2.1");
        assert_eq!(upstream.described["Search"], "Finding it");
    });
    // The issues the end of the sprint moved.
    there(&setup, "WEB-3", |issue| assert!(issue.sprints.contains(&made.id), "{:?}", issue.sprints));
    in_step(&setup).await;
    assert_eq!(count(app, "SELECT count(*) FROM sprint"), 4);
    assert_eq!(count(app, "SELECT count(*) FROM version"), 3);
    assert_eq!(count(app, "SELECT count(*) FROM component"), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_order_goes_to_jira() {
    let setup = on().await;
    let request = MoveRequest { before_key: Some("WEB-1".to_string()), ..Default::default() };

    change(&setup, |tx| move_issue(tx, id_of(&setup.app, "WEB-7"), &request));
    sent(&setup.app).await;

    let ranks: Vec<Value> = bodies(&setup).into_iter().filter(|(call, _)| call.ends_with("/rank")).map(|(_, body)| body).collect();

    assert_eq!(ranks, vec![json!({ "issues": ["WEB-7"], "rankBeforeIssue": "WEB-1" })]);
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_changed_on_both_sides_is_decided_by_a_person() {
    let setup = on().await;
    let app = &setup.app;

    for (key, here, jira) in [("WEB-7", "Here 7", "Jira 7"), ("WEB-9", "Here 9", "Jira 9")] {
        edit(&setup, key, &titled(here));
        setup.fake.with(|upstream| upstream.retitle(key, "acc-zofia", jira));
    }

    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(conflicts(app), vec!["WEB-7 summary \"Here 7\" \"Jira 7\"", "WEB-9 summary \"Here 9\" \"Jira 9\""]);

    let shown = setup.admin.get("/jira/write-back").await;

    assert_eq!(shown[0]["conflicts"][0]["here"], "Here 7");
    assert_eq!(shown[0]["conflicts"][0]["inJira"], "Jira 7");
    setup.admin.post("/jira/write-back/conflicts/decide", json!({ "issueKey": "WEB-7", "field": "summary", "keepHere": true })).await;
    setup.admin.post("/jira/write-back/conflicts/decide", json!({ "issueKey": "WEB-9", "field": "summary", "keepHere": false })).await;
    sent(app).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.summary, "Here 7"));
    there(&setup, "WEB-9", |issue| assert_eq!(issue.summary, "Jira 9"));
    assert_eq!((summary(app, "WEB-7"), summary(app, "WEB-9")), ("Here 7".to_string(), "Jira 9".to_string()));
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_in_jira_at_the_moment_of_sending_is_not_lost_silently() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.meddle = Some(("acc-zofia".to_string(), "Theirs".to_string())));
    edit(&setup, "WEB-7", &titled("Ours"));
    sent(&setup.app).await;
    // Theirs came after ours: both are there to choose from.
    assert_eq!(conflicts(&setup.app), vec!["WEB-7 summary \"Ours\" \"Theirs\""]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_changes_in_jira_comes_here_by_itself() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.retitle("WEB-7", "acc-zofia", "From Jira"));
    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(summary(&setup.app, "WEB-7"), "From Jira");
    assert_eq!(writes(&setup), Vec::<String>::new());
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn open_pages_hear_of_what_changed_in_jira_and_of_nothing_else() {
    let setup = on().await;
    let project = count(&setup.app, "SELECT id FROM project WHERE key = 'WEB'");
    let mut events = setup.app.subscribe();
    let mut announced = || {
        let mut issues = Vec::new();

        while let Ok(event) = events.try_recv() {
            if event.issue_id.is_some() {
                issues.push((event.project_id, event.issue_id, event.kind));
            }
        }

        issues
    };

    setup.fake.with(|upstream| upstream.retitle("WEB-7", "acc-zofia", "From Jira"));
    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(announced(), vec![(Some(project), Some(id_of(&setup.app, "WEB-7")), "jira.issue".to_string())]);

    // Nothing new in Jira: nothing to show. And it is no change to send back.
    in_step(&setup).await;
    assert_eq!(announced(), Vec::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_changed_on_both_sides_is_decided_by_a_person() {
    for keep_here in [true, false] {
        let setup = on().await;
        let app = &setup.app;
        let id = count(app, "SELECT id FROM comment WHERE body = 'Merged.'");

        change(&setup, |tx| update_comment(tx, &setup.admin.user, id, "Merged here"));
        setup.fake.with(|upstream| {
            let issue = upstream.issue("WEB-2");

            issue.comments[1].body = fake::Text::plain("Merged there");
            issue.comments[1].updated = common::local("04-02T10:00");
            issue.updated = common::local("04-02T10:00");
        });
        sent(app).await;
        assert_eq!(conflicts(app).len(), 1, "{:?}", conflicts(app));
        assert_eq!(writes(&setup), Vec::<String>::new());

        let field = format!("comment:{id}");

        setup.admin.post("/jira/write-back/conflicts/decide", json!({ "issueKey": "WEB-2", "field": field, "keepHere": keep_here })).await;
        sent(app).await;

        let wanted = if keep_here { "Merged here" } else { "Merged there" };

        there(&setup, "WEB-2", |issue| assert!(issue.comments[1].body.adf.to_string().contains(wanted)));
        assert_eq!(text(app, &format!("SELECT body FROM comment WHERE id = {id}")).as_deref(), Some(wanted));
        in_step(&setup).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_here_before_stays_here_and_edits_made_before_are_decided_by_a_person() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    edit(&setup, "WEB-7", &titled("Edited before"));
    change(&setup, |tx| add_comment(tx, id_of(app, "WEB-7"), "Said before"));
    change(&setup, |tx| add_worklog(tx, id_of(app, "WEB-7"), 10, None, ""));
    change(&setup, |tx| add_link(tx, &setup.admin.user, id_of(app, "WEB-7"), LinkType::Blocks, "WEB-9"));
    change(&setup, |tx| create_version(tx, &access(app), &VersionInput { name: Some("0.1".to_string()), ..Default::default() }));
    change(&setup, |tx| create_sprint(tx, &access(app), &SprintInput { name: Some("Own".to_string()), ..Default::default() }));
    switch_on(&setup).await;
    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(conflicts(app), vec!["WEB-7 summary \"Edited before\" \"Refunds\""]);
    assert_eq!(summary(app, "WEB-7"), "Edited before");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_only_here_stays_here_and_its_key_is_not_given_to_another() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    // Made before TEAM-85, with the next of Jira's numbers.
    let made = create(&setup, titled("Only here")).await.unwrap();
    common::numbered_the_old_way(app, made, 10);
    switch_on(&setup).await;
    edit(&setup, "WEB-10", &titled("Only here, edited"));
    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());

    // Jira would call the next one WEB-10.
    let error = create(&setup, titled("New")).await.unwrap_err();

    assert!(error.message.contains("WEB-10"), "{}", error.message);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 7);
    assert_eq!(setup.admin.get("/jira/write-back").await[0]["localIssues"], json!(["WEB-10"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_made_while_the_project_only_read_jira_keeps_its_key_once_changes_go_there_and_new_ones_take_jiras() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let made = create(&setup, titled("Only here")).await.unwrap();

    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100000"));
    assert_eq!(writes(&setup), Vec::<String>::new());

    switch_on(&setup).await;
    sent(app).await;

    // It stays only here, under its key; Jira gives the next one its own next number.
    let theirs = create(&setup, titled("New")).await.unwrap();

    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100000"));
    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {theirs}")).as_deref(), Some("WEB-10"));
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 8);
    assert!(setup.fake.with(|upstream| !upstream.issues.iter().any(|issue| issue.key == "WEB-100000")));
    let listed = setup.admin.get("/jira/write-back").await;

    assert_eq!((listed[0]["localIssues"].clone(), listed[0]["clashes"].clone()), (json!(["WEB-100000"]), json!([])), "{listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_made_while_the_module_is_switched_off_for_a_project_synced_both_ways_takes_a_key_jira_does_not_give() {
    let setup = on().await;
    let app = &setup.app;

    // Jira does not make issues for the project now, and goes on numbering its own.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'jira' FROM project WHERE key = 'WEB'", [])?)).unwrap();

    let made = create(&setup, titled("While switched off")).await.unwrap();

    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100000"));
    assert_eq!(writes(&setup), Vec::<String>::new());

    // Switched back on: Jira gives the next one its own next number, and nothing stands in its way.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM project_module_off", [])?)).unwrap();

    let theirs = create(&setup, titled("New")).await.unwrap();

    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {theirs}")).as_deref(), Some("WEB-10"));
    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100000"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_numbered_the_old_way_stops_new_ones_though_one_of_the_separate_range_is_there_too() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let old = create(&setup, titled("Old way")).await.unwrap();

    common::numbered_the_old_way(app, old, 10);
    create(&setup, titled("Separate range")).await.unwrap();
    assert_eq!(
        list(app, "SELECT key FROM issue WHERE id NOT IN (SELECT issue_id FROM jira_issue) ORDER BY number"),
        ["WEB-10", "WEB-100001"]
    );
    switch_on(&setup).await;

    let error = create(&setup, titled("New")).await.unwrap_err();

    assert!(error.message.contains("WEB-10 exists only here") && !error.message.contains("WEB-1000"), "{}", error.message);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn once_jiras_own_numbers_reach_the_separate_range_an_issue_of_it_only_here_stops_new_ones() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    // Jira's numbers are past the range already: the range keeps nothing apart.
    setup.fake.with(|upstream| {
        let mut far = upstream.issue("WEB-9").clone();

        far.key = "WEB-100005".to_string();
        upstream.issues.push(far);
    });
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let made = create(&setup, titled("Only here")).await.unwrap();

    assert_eq!(text(app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100006"));
    switch_on(&setup).await;

    // Jira would call the next one WEB-100006.
    let error = create(&setup, titled("New")).await.unwrap_err();

    assert!(error.message.contains("WEB-100006 exists only here"), "{}", error.message);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_deleted_here_stays_in_jira_and_does_not_come_back() {
    let setup = on().await;
    let app = &setup.app;

    change(&setup, |tx| delete_issue(tx, id_of(app, "WEB-7")));
    sent(app).await;
    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM issue WHERE key = 'WEB-7'"), 0);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 7);

    // The whole project can still be deleted.
    let id = access(app).id;

    change(&setup, |tx| Ok(tx.execute("DELETE FROM project WHERE id = ?1", [id])?));
    assert_eq!(count(app, "SELECT count(*) FROM jira_deleted"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_dirty"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_deleted_here_stays_deleted_once_sending_is_switched_off() {
    let setup = on().await;
    let app = &setup.app;

    let version = count(app, "SELECT version_id FROM jira_version ORDER BY version_id LIMIT 1");
    let admin = setup.admin.user.clone();

    change(&setup, |tx| {
        delete_issue(tx, id_of(app, "WEB-7"))?;
        delete_version(tx, &admin, version)
    });
    sent(app).await;
    assert_eq!(count(app, "SELECT count(*) FROM jira_deleted WHERE remote_key LIKE 'version:%'"), 1);
    // The project still reads Jira (TEAM-57): a read of it does not bring the issue back.
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;
    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(count(app, "SELECT count(*) FROM issue WHERE key = 'WEB-7'"), 0);
    assert_eq!(writes(&setup), Vec::<String>::new());
    // The version is made again by name, unpaired: switched on again, it is not taken for deleted.
    assert_eq!(count(app, "SELECT count(*) FROM jira_deleted WHERE remote_key LIKE 'version:%'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_made_while_jira_does_not_answer_go_there_later() {
    let setup = on().await;
    let app = &setup.app;

    setup.fake.with(|upstream| upstream.failures = vec![(503, None); 50]);
    edit(&setup, "WEB-7", &titled("Edited here"));
    assert!(round(app, false).await.is_some());
    assert_eq!(count(app, "SELECT count(*) FROM jira_dirty"), 1);
    assert_eq!(problems(app), Vec::<String>::new());
    setup.fake.with(|upstream| upstream.failures.clear());
    round(app, false).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.summary, "Edited here"));
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_no_event_spoke_of_is_found() {
    let setup = on().await;

    // As if the process had ended between the change and the note of it.
    change(&setup, |tx| Ok(tx.execute("UPDATE issue SET summary = 'Unheard' WHERE key = 'WEB-7'", [])?));
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_dirty"), 0);
    sent(&setup.app).await;
    there(&setup, "WEB-7", |issue| assert_eq!(issue.summary, "Unheard"));
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_nothing_is_sent_and_an_import_works_as_before() {
    let setup = on().await;

    edit(&setup, "WEB-7", &titled("Edited here"));
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;
    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_dirty"), 0);
    create(&setup, titled("New")).await.unwrap();
    assert_eq!(writes(&setup), Vec::<String>::new());
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    assert_eq!(summary(&setup.app, "WEB-7"), "Edited here");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_administrator_decides_and_only_for_a_project_from_jira_cloud() {
    let setup = connected(small(true)).await;
    let (status, _) = setup.member.refused(axum::http::Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": true }))).await;

    assert_eq!(status, 403);

    let (status, _) = setup.admin.refused(axum::http::Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": true }))).await;

    assert_eq!(status, 409);

    let server = connected(small(false)).await;

    server.admin.import(json!({ "projectKey": "WEB" })).await;

    let (status, message) = server.admin.refused(axum::http::Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": true }))).await;

    assert_eq!(status, 409);
    assert!(message.contains("Cloud"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_write_back_is_in_the_organizations_audit_log_when_it_changes_something() {
    let setup = off().await;
    let entries = |setup: &Setup| -> Vec<Value> {
        setup
            .app
            .read(|connection| {
                query_all(
                    connection,
                    "SELECT json_object('kind', kind, 'actorId', actor_id, 'target', target_label, 'detail', json(detail))
                     FROM org_audit WHERE org_id = ?1 AND project = 'WEB' ORDER BY id",
                    [FIRST_ORG],
                    |row| row.get::<_, String>(0),
                )
            })
            .unwrap()
            .into_iter()
            .map(|text| serde_json::from_str(&text).unwrap())
            .collect()
    };

    switch_on(&setup).await;
    let log = entries(&setup);
    assert_eq!(log.len(), 1, "{log:#?}");
    assert_eq!((log[0]["kind"].clone(), log[0]["actorId"].clone(), log[0]["target"].clone()), (json!("settings.changed"), json!(setup.admin.user.id), json!("jira")));
    assert_eq!(
        log[0]["detail"],
        json!({ "changes": { "writeBack": { "from": false, "to": true }, "writeBackBy": { "from": null, "to": setup.admin.user.name } } })
    );

    // Switched on again by the same owner: nothing changed.
    switch_on(&setup).await;
    assert_eq!(entries(&setup).len(), 1);

    switch_off(&setup).await;
    let log = entries(&setup);
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(log[1]["detail"], json!({ "changes": { "writeBack": { "from": true, "to": false } } }));
    switch_off(&setup).await;
    assert_eq!(entries(&setup).len(), 2);
}

/// The small project, imported, with changes still staying here.
async fn off() -> Setup {
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    setup
}

async fn switch_off(setup: &Setup) {
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_completed_before_the_switch_is_not_completed_in_jira() {
    let setup = off().await;
    let (sprint, user) = (named(&setup.app, "sprint", "Sprint 2"), setup.admin.user.clone());

    change(&setup, |tx| complete_sprint(tx, &user, sprint, None));
    switch_on(&setup).await;
    round(&setup.app, true).await;

    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(problems(&setup.app), [format!("sprint:{sprint}: Sprint “Sprint 2” differs from Jira's; make them the same on either side")]);
    assert_eq!(conflicts(&setup.app), ["WEB-3 sprint null 2", "WEB-5 sprint null 2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_edited_before_the_switch_is_decided_by_a_person() {
    let setup = off().await;

    change(&setup, |tx| Ok(tx.execute("UPDATE comment SET body = 'Edited before' WHERE body = 'Merged.'", [])?));
    switch_on(&setup).await;
    edit(&setup, "WEB-2", &titled("After"));
    round(&setup.app, true).await;

    assert_eq!(writes(&setup), ["PUT /rest/api/3/issue/WEB-2"]);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_conflict WHERE field LIKE 'comment:%'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_changed_while_it_was_off_is_not_sent_once_it_is_on_again() {
    let setup = on().await;

    switch_off(&setup).await;

    let user = setup.admin.user.clone();
    let link = count(&setup.app, "SELECT id FROM issue_link WHERE type = 'blocks'");
    let version = named(&setup.app, "version", "1.1");

    change(&setup, |tx| delete_link(tx, &user, link));
    change(&setup, |tx| update_version(tx, &user, version, &VersionInput { name: Some("Renamed".to_string()), ..Default::default() }));
    switch_on(&setup).await;
    round(&setup.app, true).await;

    for key in ["WEB-3", "WEB-5", "WEB-7"] {
        edit(&setup, key, &titled(&format!("{key} after")));
    }

    round(&setup.app, true).await;

    assert!(writes(&setup).iter().all(|call| call.starts_with("PUT /rest/api/3/issue/WEB-")));
    assert_eq!(setup.fake.with(|upstream| upstream.projects[0].versions[1].name.clone()), "1.1");
    assert_eq!(problems(&setup.app).len(), 1);
    assert!(problems(&setup.app)[0].starts_with(&format!("version:{version}:name: “Renamed” differs from Jira's")));

    // Made the same, it follows again.
    change(&setup, |tx| update_version(tx, &user, version, &VersionInput { name: Some("1.1".to_string()), ..Default::default() }));
    round(&setup.app, true).await;
    change(&setup, |tx| update_version(tx, &user, version, &VersionInput { name: Some("1.2".to_string()), ..Default::default() }));
    round(&setup.app, true).await;

    assert_eq!(setup.fake.with(|upstream| upstream.projects[0].versions[1].name.clone()), "1.2");
    assert_eq!(problems(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_it_on_while_it_is_on_forgets_nothing_that_waits() {
    let setup = on().await;
    let id = id_of(&setup.app, "WEB-2");

    change(&setup, |tx| add_comment(tx, id, "Waiting to be sent"));
    change(&setup, |tx| add_worklog(tx, id, 30, None, "Work"));
    edit(&setup, "WEB-2", &titled("Waiting title"));
    switch_on(&setup).await;
    round(&setup.app, true).await;

    assert_eq!(writes(&setup), ["PUT /rest/api/3/issue/WEB-2", "POST /rest/api/3/issue/WEB-2/comment", "POST /rest/api/3/issue/WEB-2/worklog"]);
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_creation_that_jira_may_have_made_says_so() {
    let setup = on().await;

    setup.fake.with(|upstream| {
        upstream.lost_answers.push("3/issue".to_string());
        upstream.down_after_lost = true;
    });

    let error = create(&setup, titled("Perhaps")).await.unwrap_err();

    assert!(error.message.starts_with("Jira did not say whether it created the issue"), "{}", error.message);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_creation"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_created_before_a_refusal_is_named() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.refused_fields.push("duedate".to_string()));

    let (app, actor) = (setup.app.clone(), setup.admin.user.actor());
    let error = tokio::task::spawn_blocking(move || {
        app.write_creating(actor, |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields: titled("First") })?;
            create_issue(
                tx,
                hub_app::services::orgs::FIRST_ORG,
                &NewIssue {
                    project_key: "WEB".to_string(),
                    fields: IssuePatch { due_date: Some(Some("2026-01-01".to_string())), ..titled("Second") },
                },
            )
        })
    })
    .await
    .unwrap()
    .unwrap_err();

    assert!(error.message.ends_with("(already created in Jira, and here with the next import: WEB-10)"), "{}", error.message);
    round(&setup.app, true).await;
    assert_eq!(list(&setup.app, "SELECT summary FROM issue WHERE key = 'WEB-10'"), ["First"]);
}

/// An issue and one under it, made in one go: the second names the first as its parent.
async fn create_with_child(setup: &Setup, parent_type: &str, child_type: &str) -> ApiResult<()> {
    let (app, actor) = (setup.app.clone(), setup.admin.user.actor());
    let (parent_type, child_type) = (named(&app, "issue_type", parent_type), named(&app, "issue_type", child_type));

    tokio::task::spawn_blocking(move || {
        app.write_creating(actor, |tx| {
            let parent = create_issue(
                tx,
                hub_app::services::orgs::FIRST_ORG,
                &NewIssue { project_key: "WEB".to_string(), fields: IssuePatch { type_id: Some(parent_type), ..titled("Payments") } },
            )?;
            let key: String = tx.query_row("SELECT key FROM issue WHERE id = ?1", [parent], |row| row.get(0))?;
            let fields = IssuePatch { type_id: Some(child_type), parent_key: Some(Some(key)), ..titled("Card payments") };

            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields }).map(|_| ())
        })
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_epic_and_its_issues_made_together_get_their_parent_in_jira() {
    let setup = on().await;
    let app = &setup.app;

    create_with_child(&setup, "Epic", "Story").await.unwrap();

    assert_eq!((summary(app, "WEB-10"), summary(app, "WEB-11")), ("Payments".to_string(), "Card payments".to_string()));
    assert_eq!(text(app, "SELECT p.key FROM issue c JOIN issue p ON p.id = c.parent_id WHERE c.key = 'WEB-11'").as_deref(), Some("WEB-10"));
    // Jira made the story before it knew the epic's key: the parent follows in an edit.
    assert_eq!(there(&setup, "WEB-11", |issue| issue.parent.clone()), None);
    sent(app).await;
    there(&setup, "WEB-11", |issue| assert_eq!(issue.parent.as_deref(), Some("WEB-10")));
    assert_eq!(problems(app), Vec::<String>::new());
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtask_cannot_be_made_together_with_its_parent() {
    let setup = on().await;
    let error = create_with_child(&setup, "Story", "Subtask").await.unwrap_err();

    assert_eq!(error.message, "Jira makes a subtask only under a parent it has; create the parent first");
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue"), 7);
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), 7, "nothing was made in Jira either");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_jira_gives_a_new_issue_by_itself_is_kept() {
    let setup = on().await;

    setup.fake.with(|upstream| upstream.default_assignee = Some("acc-marek".to_string()));
    create(&setup, titled("New one")).await.unwrap();
    setup.fake.with(|upstream| upstream.retitle("WEB-10", "acc-ada", "By a rule"));
    round(&setup.app, true).await;

    assert_eq!(there(&setup, "WEB-10", |issue| issue.assignee.clone()), Some("acc-marek".to_string()));
    assert_eq!(list(&setup.app, "SELECT u.name FROM issue i JOIN user u ON u.id = i.assignee_id WHERE i.key = 'WEB-10'"), ["Marek Member"]);
    assert_eq!((summary(&setup.app, "WEB-10").as_str(), there(&setup, "WEB-10", |issue| issue.summary.clone()).as_str()), ("By a rule", "By a rule"));
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_with_what_markdown_cannot_hold_is_left_alone() {
    let mut upstream = small(true);

    upstream.issue("WEB-2").comments[1].body = fake::Text::new(
        json!({ "type": "doc", "version": 1, "content": [
            { "type": "paragraph", "content": [{ "type": "text", "text": "See" }] },
            { "type": "expand", "attrs": { "title": "abc" }, "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "in" }] }] },
        ] }),
        "See",
    );

    let setup = connected(upstream).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;

    let comment = count(&setup.app, "SELECT id FROM comment WHERE body LIKE 'See%'");
    let user = setup.admin.user.clone();

    change(&setup, |tx| update_comment(tx, &user, comment, "See it"));
    sent(&setup.app).await;

    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(
        problems(&setup.app),
        [format!("comment:{comment}: The comment in Jira holds pictures, macros or formatting that would be lost; change the text in Jira")]
    );

    // Put back as it was, there is nothing to say of it.
    let before = list(&setup.app, "SELECT body_digest FROM jira_item WHERE kind = 'comment'");
    change(&setup, |tx| {
        Ok(tx.execute(
            "UPDATE comment SET body = 'See' || char(10) || char(10) || '**abc**' || char(10) || char(10) || 'in' WHERE id = ?1",
            [comment],
        )?)
    });
    edit(&setup, "WEB-2", &titled("Touched"));
    sent(&setup.app).await;
    assert_eq!(problems(&setup.app), Vec::<String>::new());
    assert_eq!(list(&setup.app, "SELECT body_digest FROM jira_item WHERE kind = 'comment'"), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_changed_in_jira_right_after_it_was_sent_is_decided_by_a_person() {
    let setup = on().await;
    let (id, status) = (id_of(&setup.app, "WEB-2"), named(&setup.app, "status", "Open"));

    // By somebody else, between the edit and the step of the workflow.
    setup.fake.with(|upstream| upstream.stubborn = Some(("acc-ada".to_string(), "Theirs".to_string())));
    edit(&setup, "WEB-2", &titled("Ours"));
    change(&setup, |tx| move_issue(tx, id, &MoveRequest { status_id: Some(status), ..Default::default() }));

    for _ in 0..3 {
        round(&setup.app, true).await;
    }

    assert_eq!(writes(&setup).iter().filter(|call| call.starts_with("PUT")).count(), 1);
    assert_eq!(conflicts(&setup.app), ["WEB-2 summary \"Ours\" \"Theirs\""]);
    assert_eq!(problems(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_sent_without_an_answer_is_known_again_whatever_became_of_it_here() {
    for (body, edited) in
        [("Regretted", None), ("First words", Some("First words, corrected")), ("Ping @Ada.Admin please", Some("Ping @ada.admin please"))]
    {
        let setup = on().await;
        let (id, user) = (id_of(&setup.app, "WEB-2"), setup.admin.user.clone());

        setup.fake.with(|upstream| upstream.lost_answers.push("/comment".to_string()));

        let made = change(&setup, |tx| add_comment(tx, id, body));

        assert!(round(&setup.app, false).await.is_some());

        match edited {
            Some(text) => {
                change(&setup, |tx| update_comment(tx, &user, made.id, text));
            }
            None => change(&setup, |tx| delete_comment(tx, &user, made.id)),
        }

        for _ in 0..3 {
            round(&setup.app, true).await;
        }

        let here = if edited.is_some() { 3 } else { 2 };

        assert_eq!(there(&setup, "WEB-2", |issue| issue.comments.len()), 3, "{body}");
        assert_eq!(count(&setup.app, &format!("SELECT count(*) FROM comment WHERE issue_id = {id}")), here, "{body}");
        assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_item WHERE remote_id LIKE 'sending:%'"), 0);
        in_step(&setup).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_problem_does_not_hold_up_what_a_completed_sprint_moves() {
    let setup = on().await;
    let (sprint, user, id) = (named(&setup.app, "sprint", "Sprint 2"), setup.admin.user.clone(), id_of(&setup.app, "WEB-5"));

    change(&setup, |tx| {
        Ok(tx.execute(
            "INSERT INTO jira_problem (project_id, issue_id, subject, reason, since) SELECT id, ?1, 'overwritten', 'x', '2026' FROM project",
            [id],
        )?)
    });
    change(&setup, |tx| complete_sprint(tx, &user, sprint, None));
    sent(&setup.app).await;

    assert_eq!(writes(&setup), ["POST /rest/agile/1.0/backlog/issue", "POST /rest/agile/1.0/backlog/issue", "POST /rest/agile/1.0/sprint/42"]);
    assert_eq!(there(&setup, "WEB-5", |issue| issue.sprints.contains(&42)), false);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_is_not_completed_in_jira_before_its_issues_are_moved() {
    let setup = on().await;
    let (sprint, user) = (named(&setup.app, "sprint", "Sprint 2"), setup.admin.user.clone());
    let state = |setup: &Setup| setup.fake.with(|upstream| upstream.projects[0].sprints.iter().find(|known| known.id == 42).unwrap().state.clone());

    // Moved in Jira as well, to another sprint: that is for a person, and the sprint waits.
    setup.fake.with(|upstream| upstream.issue("WEB-5").sprints = vec![43]);
    change(&setup, |tx| complete_sprint(tx, &user, sprint, None));

    for _ in 0..2 {
        sent(&setup.app).await;
    }

    assert_eq!(state(&setup), "active");
    assert_eq!(
        problems(&setup.app),
        [format!("sprint:{sprint}:issues: Sprint “Sprint 2” is completed in Jira once the issues moved out of it here are moved there")]
    );

    setup.admin.post("/jira/write-back/conflicts/decide", json!({ "issueKey": "WEB-5", "field": "sprint", "keepHere": false })).await;

    for _ in 0..2 {
        sent(&setup.app).await;
    }

    assert_eq!(state(&setup), "closed");
    assert_eq!(problems(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_renamed_in_jira_to_a_name_taken_here_stays_renamed_there() {
    let setup = on().await;

    change(&setup, |tx| create_version(tx, &access(&setup.app), &VersionInput { name: Some("2.0".to_string()), ..Default::default() }));
    setup.fake.with(|upstream| upstream.projects[0].versions[1].name = "2.0".to_string());

    for _ in 0..2 {
        round(&setup.app, true).await;
    }

    assert!(writes(&setup).iter().all(|call| !call.starts_with("PUT")));
    assert_eq!(setup.fake.with(|upstream| upstream.projects[0].versions[1].name.clone()), "2.0");
    assert!(problems(&setup.app).iter().any(|problem| problem.contains("Jira renamed “1.1” to “2.0”")), "{:?}", problems(&setup.app));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_of_a_type_only_jira_has_does_not_come_back() {
    let mut upstream = small(true);

    upstream.issue("WEB-2").links.push(("Cloners".to_string(), false, "WEB-7".to_string()));

    let setup = connected(upstream).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;

    let (link, user) = (count(&setup.app, "SELECT id FROM issue_link WHERE type = 'relates'"), setup.admin.user.clone());

    change(&setup, |tx| delete_link(tx, &user, link));
    round(&setup.app, true).await;
    setup.fake.with(|upstream| upstream.retitle("WEB-7", "acc-ada", "Touched"));
    round(&setup.app, true).await;

    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(count(&setup.app, "SELECT count(*) FROM issue_link WHERE type = 'relates'"), 0);
    assert!(problems(&setup.app).iter().all(|problem| problem.contains("is of the type “Cloners”, which only Jira has")));
    assert_eq!(problems(&setup.app).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_stays_until_jira_was_read_again() {
    let setup = on().await;
    let accepts = setup.fake.with(|upstream| std::mem::replace(&mut upstream.accepts, "changed".to_string()));

    for pulling in [true, false] {
        assert_eq!(round(&setup.app, pulling).await.as_deref(), Some("Jira rejected the token"));
    }

    setup.fake.with(|upstream| upstream.accepts = accepts);
    assert!(round(&setup.app, false).await.is_some());
    assert_eq!(round(&setup.app, true).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_renamed_and_completed_at_once_is_completed_in_jira() {
    let setup = on().await;
    let (sprint, user) = (named(&setup.app, "sprint", "Sprint 2"), setup.admin.user.clone());

    change(&setup, |tx| update_sprint(tx, &user, sprint, &SprintInput { name: Some("Renamed".to_string()), ..Default::default() }));
    change(&setup, |tx| complete_sprint(tx, &user, sprint, None));
    sent(&setup.app).await;

    let state = setup
        .fake
        .with(|upstream| upstream.projects[0].sprints.iter().find(|known| known.id == 42).map(|known| format!("{} {}", known.name, known.state)));

    assert_eq!(state.as_deref(), Some("Renamed closed"));
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_changed_right_after_an_issue_was_made_goes_to_jira_too() {
    let setup = on().await;
    let id = create(&setup, titled("New one")).await.unwrap();
    let (marek, status) = (count(&setup.app, "SELECT id FROM user WHERE name = 'Marek Member'"), named(&setup.app, "status", "In Progress"));
    let version = named(&setup.app, "version", "1.1");

    writes(&setup);
    edit(
        &setup,
        "WEB-10",
        &IssuePatch {
            labels: Some(vec!["fresh".to_string()]),
            points: Some(Some(3.0)),
            assignee_id: Some(Some(marek)),
            version_id: Some(Some(version)),
            due_date: Some(Some("2026-12-24".to_string())),
            ..titled("Renamed at once")
        },
    );
    change(&setup, |tx| move_issue(tx, id, &MoveRequest { status_id: Some(status), ..Default::default() }));
    sent(&setup.app).await;

    assert_eq!(conflicts(&setup.app), Vec::<String>::new());
    assert_eq!(problems(&setup.app), Vec::<String>::new());
    there(&setup, "WEB-10", |issue| {
        assert_eq!((issue.summary.as_str(), issue.status.as_str()), ("Renamed at once", "In Progress"));
        assert_eq!((issue.labels.clone(), issue.assignee.as_deref()), (vec!["fresh".to_string()], Some("acc-marek")));
        assert_eq!((issue.versions.clone(), issue.due.as_deref()), (vec!["1.1".to_string()], Some("2026-12-24")));
        assert_eq!(issue.points, Some(3.0));
    });
    in_step(&setup).await;
}

fn steps(app: &App, key: &str) -> Vec<String> {
    list(
        app,
        &format!(
            "SELECT coalesce(c.old_value, '') || '>' || coalesce(c.new_value, '') FROM change c JOIN issue i ON i.id = c.issue_id WHERE i.key = '{key}' ORDER BY c.id"
        ),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_sent_is_history_once_and_an_older_answer_does_not_undo_it() {
    let setup = on().await;
    let app = &setup.app;
    let before = there(&setup, "WEB-2", |issue| (issue.summary.clone(), issue.updated.clone()));
    let imported = steps(app, "WEB-2").len();
    let remote_updated = |app: &App| text(app, "SELECT j.remote_updated FROM jira_issue j JOIN issue i ON i.id = j.issue_id WHERE i.key = 'WEB-2'");

    edit(&setup, "WEB-2", &titled("Sent from here"));
    sent(app).await;

    let version = remote_updated(app);

    assert!(there(&setup, "WEB-2", |issue| issue.history.iter().any(|entry| entry.items.iter().any(|item| item.0 == "summary"))));

    for options in [json!({ "projectKey": "WEB" }), json!({ "projectKey": "WEB", "full": true })] {
        setup.admin.import(options).await;
        assert_eq!(steps(app, "WEB-2").len(), imported + 1, "the edit made here, and not Jira's entry of it");
    }

    // Jira's search has not caught up: it answers with the version from before.
    let after = setup.fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");
        let after = (issue.summary.clone(), issue.updated.clone());

        (issue.summary, issue.updated) = before;
        after
    });

    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!((summary(app, "WEB-2").as_str(), remote_updated(app)), ("Sent from here", version));

    setup.fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        (issue.summary, issue.updated) = after;
        upstream.retitle("WEB-2", "acc-ada", "Changed there later");
    });
    round(app, true).await;
    assert_eq!((summary(app, "WEB-2").as_str(), steps(app, "WEB-2").len()), ("Changed there later", imported + 2));
    in_step(&setup).await;
    assert_eq!(steps(app, "WEB-2").len(), imported + 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_does_not_come_through_whole_is_sent_once_it_does() {
    for (forbidden, history) in [("/comment", 0), ("/changelog", 100)] {
        let mut upstream = small(true);

        upstream.embedded_comments = 1;

        if history > 0 {
            upstream.embedded_comments = 100;
            upstream.issue("WEB-2").history = (1..=history)
                .map(|step| fake::FakeHistory {
                    id: 1000 + step,
                    author: "acc-ada".into(),
                    created: format!("2024-03-{:02}T{:02}:00:00.000+0000", 1 + (step - 1) / 12, ((step - 1) % 12) * 2),
                    items: vec![(
                        "status".to_string(),
                        None,
                        Some(if step % 2 == 1 { "Open" } else { "In Progress" }.to_string()),
                        None,
                        Some(if step % 2 == 1 { "In Progress" } else { "Open" }.to_string()),
                    )],
                })
                .collect();
        }

        upstream.forbidden = vec![forbidden.into()];

        let setup = connected(upstream).await;
        let app = &setup.app;

        setup.admin.import(json!({ "projectKey": "WEB" })).await;
        switch_on(&setup).await;
        edit(&setup, "WEB-2", &titled("Edited here"));

        // What is not known to be in Jira would be sent once more, so nothing is.
        assert!(round(app, true).await.is_some(), "{forbidden}");
        assert_eq!(writes(&setup), Vec::<String>::new(), "{forbidden}");

        // Nor by a round that only sends.
        round(app, false).await;
        assert_eq!(writes(&setup), Vec::<String>::new(), "{forbidden}");
        assert_eq!(
            count(app, "SELECT count(*) FROM jira_issue j JOIN issue i ON i.id = j.issue_id WHERE i.key = 'WEB-2' AND j.remote_updated IS NOT NULL"),
            0,
            "{forbidden}"
        );
        assert_eq!(list(app, "SELECT remote_key FROM jira_pending"), ["WEB-2"], "{forbidden}");

        setup.fake.with(|upstream| upstream.forbidden.clear());
        round(app, true).await;
        round(app, true).await;
        assert_eq!(there(&setup, "WEB-2", |issue| issue.summary.clone()), "Edited here", "{forbidden}");
        assert_eq!(count(app, "SELECT count(*) FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = 'WEB-2'"), 2, "{forbidden}");

        let flips = steps(app, "WEB-2").iter().filter(|step| ["Open>In Progress", "In Progress>Open"].contains(&step.as_str())).count();

        assert!(history == 0 || flips == 100, "{forbidden}: {flips}");
        assert_eq!(steps(app, "WEB-2").iter().filter(|step| step.ends_with(">Edited here")).count(), 1, "{forbidden}");
        assert_eq!(count(app, "SELECT count(*) FROM jira_pending"), 0, "{forbidden}");
        in_step(&setup).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_stay_in_a_text_edited_here() {
    let picture = json!({ "type": "mediaSingle", "attrs": { "layout": "center" }, "content": [{ "type": "media", "attrs": { "type": "file", "id": "abc", "collection": "", "alt": "shot.png" } }] });
    let said = || {
        fake::Text::new(
            json!({ "type": "doc", "version": 1, "content": [
                { "type": "paragraph", "content": [{ "type": "text", "text": "See" }] },
                picture,
                { "type": "paragraph", "content": [{ "type": "text", "text": "The end.\n" }] },
            ] }),
            "See",
        )
    };
    let mut upstream = small(true);

    upstream.issue("WEB-2").comments[1].body = said();
    upstream.issue("WEB-2").description = Some(said());

    let setup = connected(upstream).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;

    let comment = count(&setup.app, "SELECT id FROM comment WHERE body LIKE 'See%'");
    let body = text(&setup.app, "SELECT body FROM comment WHERE body LIKE 'See%'").unwrap();
    let user = setup.admin.user.clone();

    assert!(body.ends_with("The end."), "{body:?}");
    change(&setup, |tx| update_comment(tx, &user, comment, &body.replace("See", "Look")));
    edit(&setup, "WEB-2", &IssuePatch { description: Some(body.replace("See", "Watch")), ..Default::default() });
    sent(&setup.app).await;

    assert_eq!(problems(&setup.app), Vec::<String>::new());
    there(&setup, "WEB-2", |issue| {
        for (text, word) in [(&issue.comments[1].body, "Look"), (issue.description.as_ref().unwrap(), "Watch")] {
            assert_eq!(text.adf["content"][1], picture);
            assert!(text.adf.to_string().contains(word), "{}", text.adf);
        }
    });
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_of_a_team_managed_project_takes_sprints() {
    let mut upstream = small(true);

    upstream.team_managed = true;

    let setup = connected(upstream).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;

    let access = access(&setup.app);

    change(&setup, |tx| create_sprint(tx, &access, &SprintInput { name: Some("Made here".into()), ..Default::default() }));
    sent(&setup.app).await;

    assert_eq!(problems(&setup.app), Vec::<String>::new());
    assert!(setup.fake.with(|upstream| upstream.projects[0].sprints.iter().any(|sprint| sprint.name == "Made here")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_jira_accepts_and_does_not_make_is_told_of() {
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    setup.fake.with(|upstream| upstream.deaf_to = Some("duedate".to_string()));

    edit(&setup, "WEB-2", &IssuePatch { due_date: Some(Some("2031-01-02".to_string())), ..Default::default() });
    sent(&setup.app).await;

    assert!(writes(&setup).iter().any(|write| write.contains("WEB-2")));
    assert_eq!(problems(&setup.app), vec!["due: Jira accepted the change and did not make it".to_string()]);

    // It is not sent over and over.
    sent(&setup.app).await;

    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(text(&setup.app, "SELECT due_date FROM issue WHERE key = 'WEB-2'").as_deref(), Some("2031-01-02"));
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_and_work_edited_or_deleted_in_jira_are_here_too() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");
    let bodies = || list(app, &format!("SELECT body FROM comment WHERE issue_id = {id} ORDER BY id"));
    let minutes = || list(app, &format!("SELECT CAST(minutes AS TEXT) FROM worklog WHERE issue_id = {id} ORDER BY id"));
    let touch = |upstream: &mut fake::Upstream, at: &str| upstream.issue("WEB-7").updated = at.to_string();

    for text in ["Stays", "Goes", "Edited here"] {
        change(&setup, |tx| add_comment(tx, id, text));
    }

    for minutes in [45, 30] {
        change(&setup, |tx| add_worklog(tx, id, minutes, Some("2024-04-02T10:00:00.000Z"), "Reading"));
    }

    sent(app).await;
    in_step(&setup).await;

    let third = count(app, "SELECT id FROM comment WHERE body = 'Edited here'");

    setup.fake.with(|upstream| {
        touch(upstream, "2031-01-01T10:00:00.000+0100");

        let issue = upstream.issue("WEB-7");

        issue.comments.drain(1..);
        issue.worklogs.remove(1);
        issue.worklogs[0].seconds = 3600;
    });
    app.write(setup.admin.user.actor(), |tx| update_comment(tx, &setup.admin.user, third, "Edited anew")).unwrap();
    round(app, true).await;
    round(app, true).await;

    assert_eq!(bodies(), vec!["Stays", "Edited anew"]);
    assert_eq!(minutes(), vec!["60"]);
    there(&setup, "WEB-7", |issue| assert_eq!((issue.comments.len(), issue.worklogs.len()), (1, 1)));
    // What was edited here of a comment that is gone there is told of.
    assert_eq!(problems(app).len(), 1, "{:?}", problems(app));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_came_from_a_file_is_not_deleted_for_not_being_in_jira() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");
    let here = || {
        count(app, &format!("SELECT count(*) FROM comment WHERE issue_id = {id}"))
            + count(app, &format!("SELECT count(*) FROM worklog WHERE issue_id = {id}"))
    };

    change(&setup, |tx| add_comment(tx, id, "From a file"));
    change(&setup, |tx| add_worklog(tx, id, 45, Some("2024-04-02T10:00:00.000Z"), "From a file"));
    sent(app).await;

    // As the import of a file knows them: by digests, which no comment in Jira has.
    app.db
        .write(|tx| {
            tx.execute("UPDATE jira_item SET remote_id = 'a1b2' || remote_id WHERE issue_id = ?1 AND kind IN ('comment', 'worklog')", [id])?;
            Ok(())
        })
        .unwrap();
    setup.fake.with(|upstream| {
        let issue = upstream.issue("WEB-7");

        issue.comments.clear();
        issue.worklogs.clear();
        issue.updated = "2031-01-01T10:00:00.000+0100".to_string();
    });
    edit(&setup, "WEB-7", &titled("Read on its own"));
    round(app, true).await;
    round(app, true).await;

    assert_eq!(here(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_only_a_search_lacks_is_not_deleted_here() {
    let setup = on().await;
    let app = &setup.app;
    let id = id_of(app, "WEB-7");
    let here = || {
        (
            count(app, &format!("SELECT count(*) FROM comment WHERE issue_id = {id}")),
            count(app, &format!("SELECT count(*) FROM worklog WHERE issue_id = {id}")),
        )
    };
    let touch = |minute: i64| setup.fake.with(|upstream| upstream.issue("WEB-7").updated = format!("2031-01-01T10:{minute:02}:00.000+0100"));

    change(&setup, |tx| add_comment(tx, id, "Just added"));
    change(&setup, |tx| add_worklog(tx, id, 45, Some("2024-04-02T10:00:00.000Z"), "Reading"));
    sent(app).await;

    setup.fake.with(|upstream| upstream.search_lags = true);
    touch(1);
    round(app, true).await;
    assert_eq!(here(), (1, 1));

    // Nor is it, when the issue itself says it is there, read over and over.
    setup.fake.with(|upstream| upstream.search_lags = false);
    in_step(&setup).await;

    // Deleted there, and nothing changed here that would be a reason to read the issue.
    setup.fake.with(|upstream| {
        upstream.issue("WEB-7").comments.clear();
        upstream.issue("WEB-7").worklogs.clear();
    });
    touch(2);
    round(app, true).await;
    round(app, false).await;
    assert_eq!(here(), (0, 0));
    assert_eq!(problems(app), Vec::<String>::new());
    in_step(&setup).await;
}

fn order(app: &App) -> Vec<String> {
    list(app, "SELECT i.key FROM issue i JOIN status s ON s.id = i.status_id WHERE s.category != 'done' ORDER BY i.rank")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_order_of_jira_comes_here() {
    let setup = on().await;
    let app = &setup.app;

    round(app, true).await;

    let first = order(app);
    let done = || list(app, "SELECT i.key || i.rank FROM issue i JOIN status s ON s.id = i.status_id WHERE s.category = 'done' ORDER BY i.key");
    let kept = done();
    let mut reversed = first.clone();

    reversed.reverse();
    setup.fake.with(|upstream| upstream.order = reversed.clone());
    round(app, true).await;
    assert_eq!(order(app), reversed);
    assert_eq!(done(), kept);
    in_step(&setup).await;

    // Moved here: the search answering with the order of before does not take it back.
    let request = MoveRequest { before_key: Some(reversed[0].clone()), ..Default::default() };
    let last = reversed.last().unwrap().clone();

    change(&setup, |tx| move_issue(tx, id_of(app, &last), &request));

    let moved = order(app);

    assert_eq!(moved[0], last);
    sent(app).await;

    let sent_order = setup.fake.with(|upstream| std::mem::replace(&mut upstream.order, reversed.clone()));

    round(app, true).await;
    assert_eq!(order(app), moved);
    setup.fake.with(|upstream| upstream.order = sent_order);
    round(app, true).await;
    assert_eq!(order(app), moved);
    in_step(&setup).await;

    // Moved here, and not sent yet: Jira's order waits.
    change(&setup, |tx| move_issue(tx, id_of(app, &reversed[1]), &MoveRequest { before_key: Some(last.clone()), ..Default::default() }));

    let mine = order(app);

    setup.fake.with(|upstream| upstream.order = first.clone());
    push::pull(app, 1, "WEB").unwrap();
    assert_eq!(order(app), mine);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_sprint_completed_in_jira_leaves_undone_is_out_of_it_here() {
    let setup = on().await;
    let app = &setup.app;
    let left = || {
        list(app, "SELECT i.key FROM issue i JOIN sprint p ON p.id = i.sprint_id JOIN status s ON s.id = i.status_id WHERE p.name = 'Sprint 2' AND s.category != 'done'")
    };

    assert!(!left().is_empty());

    // Jira says so of the sprint, and of none of its issues.
    setup.fake.with(|upstream| {
        let sprint = upstream.projects[0].sprints.iter_mut().find(|sprint| sprint.name == "Sprint 2").unwrap();

        sprint.state = "closed".to_string();
        sprint.complete = Some("2031-01-01T10:00:00.000+0100".to_string());
    });
    round(app, true).await;

    assert_eq!(left(), Vec::<String>::new());
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_deleted_here_stays_in_jira_and_can_be_imported_again() {
    let setup = on().await;
    let access = || setup.app.read(|connection| hub_app::access::project_access(connection, &setup.admin.user, "WEB")).unwrap();
    let delete = || {
        let access = access();
        setup.app.write(setup.admin.user.actor(), |tx| hub_app::services::projects::delete_project(&setup.app, tx, &access, "WEB"))
    };

    assert!(delete().unwrap_err().message.contains("switch that off first"));
    let id = access().id;
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;

    setup.app.db.write(|tx| Ok(tx.execute("UPDATE jira_job SET state = 'running'", [])?)).unwrap();
    assert!(delete().unwrap_err().message.contains("being imported"));
    setup.app.db.write(|tx| Ok(tx.execute("UPDATE jira_job SET state = 'done'", [])?)).unwrap();

    let before = setup.fake.with(|upstream| upstream.issues.len());
    delete().unwrap();
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(setup.fake.with(|upstream| upstream.issues.len()), before);

    // A round that had already chosen the project does not bring it back.
    assert!(push::pull(&setup.app, id, "WEB").is_err());
    assert_eq!(setup.app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM project", [], |row| row.get::<_, i64>(0))?)).unwrap(), 0);

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["report"]["created"], before as i64, "{job}");
    assert!(access().id > id);
    switch_on(&setup).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
}

// ---------- the board and the backlog of a kanban project ----------

/// The small project with a team-managed kanban board: WEB-5 and WEB-7 are in its backlog.
fn split_upstream() -> fake::Upstream {
    let mut upstream = small(true);

    upstream.team_managed = true;
    upstream.backlog_english_only = true;
    upstream.features = vec!["jsw.agility.board".to_string(), "jsw.agility.backlog".to_string()];
    upstream.backlog = vec!["WEB-5".to_string(), "WEB-7".to_string()];
    upstream.projects[0].statuses.push(("Rejected".to_string(), "done".to_string()));
    upstream.projects[0].boards[0].columns.push(vec!["Rejected".to_string()]);
    upstream
}

async fn kanban(upstream: fake::Upstream) -> Setup {
    let setup = connected(upstream).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    change(&setup, |tx| Ok(tx.execute("UPDATE project SET board_mode = 'kanban'", [])?));
    switch_on(&setup).await;

    setup
}

fn is_split(app: &App) -> bool {
    count(app, "SELECT kanban_backlog FROM project") == 1
}

fn in_backlog(app: &App) -> Vec<String> {
    list(app, "SELECT i.key FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.on_board = 0 AND t.level = 'standard' ORDER BY i.number")
}

fn put(setup: &Setup, key: &str, on_board: bool) {
    let id = id_of(&setup.app, key);

    change(setup, |tx| move_issue(tx, id, &MoveRequest { on_board: Some(on_board), ..Default::default() }));
}

fn announced(app: &App) -> i64 {
    count(app, "SELECT count(*) FROM event WHERE kind = 'issue.placed'")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_board_is_split_as_in_jira() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    assert_eq!(round(app, true).await, None);
    assert!(is_split(app));
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(problems(app), Vec::<String>::new());
    assert_eq!(writes(&setup), Vec::<String>::new());

    // Nothing changed there, nothing is said here.
    let before = announced(app);

    in_step(&setup).await;
    assert_eq!(announced(app), before);

    // Moved in Jira, one each way.
    setup.fake.with(|upstream| upstream.backlog = vec!["WEB-7".to_string(), "WEB-8".to_string()]);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-7", "WEB-8"]);
    assert_eq!(announced(app), before + 1);

    // Jira's backlog is switched off, and on again.
    let features = setup.fake.with(|upstream| std::mem::take(&mut upstream.features));
    in_step(&setup).await;
    assert!(!is_split(app));
    setup.fake.with(|upstream| upstream.features = features);
    in_step(&setup).await;
    assert!(is_split(app));
    assert_eq!(in_backlog(app), ["WEB-7", "WEB-8"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backlog_jira_does_not_tell_of_changes_nothing() {
    let mut upstream = split_upstream();

    upstream.backlog_down = true;

    let setup = kanban(upstream).await;
    let app = &setup.app;

    assert_eq!(round(app, true).await, None, "the round is not failed by it");
    assert!(!is_split(app));
    assert!(problems(app)[0].starts_with("board: "), "{:?}", problems(app));

    // Changes still go both ways.
    edit(&setup, "WEB-7", &titled("Still sent"));
    sent(app).await;
    assert_eq!(there(&setup, "WEB-7", |issue| issue.summary.clone()), "Still sent");

    setup.fake.with(|upstream| upstream.backlog_down = false);
    in_step(&setup).await;
    assert!(is_split(app));
    assert_eq!(problems(app), Vec::<String>::new());

    let kept = in_backlog(app);

    setup.fake.with(|upstream| {
        upstream.backlog_down = true;
        upstream.backlog.clear();
    });
    assert_eq!(round(app, true).await, None);
    assert_eq!(in_backlog(app), kept);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_boards_are_not_split() {
    let mut with_sprints = split_upstream();

    with_sprints.features.push("jsw.agility.sprints".to_string());

    let setup = kanban(with_sprints).await;

    in_step(&setup).await;
    assert!(!is_split(&setup.app));

    let mut company_managed = split_upstream();

    company_managed.team_managed = false;

    let setup = kanban(company_managed).await;

    in_step(&setup).await;
    assert!(!is_split(&setup.app));

    // A scrum project is not even asked about.
    let setup = connected(split_upstream()).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    setup.fake.take_requests();
    in_step(&setup).await;
    assert!(!is_split(&setup.app));
    assert!(!setup.fake.take_requests().iter().any(|request| request.contains("/features") || request.contains("/backlog")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_between_board_and_backlog_goes_to_jira() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    round(app, true).await;
    writes(&setup);

    put(&setup, "WEB-5", true);
    put(&setup, "WEB-8", false);
    // Once more the same is no change.
    put(&setup, "WEB-8", false);

    // Read before it is sent: Jira's answer of before does not take it back.
    let jira = app.clone();

    tokio::task::spawn_blocking(move || push::pull(&jira, count(&jira, "SELECT id FROM project"), "WEB").unwrap()).await.unwrap();
    assert_eq!(in_backlog(app), ["WEB-7", "WEB-8"]);

    sent(app).await;

    assert_eq!(writes(&setup), ["POST /rest/agile/1.0/board/7/issue", "POST /rest/agile/1.0/backlog/7/issue"]);

    // Nor does a listing that lags behind.
    let now = setup.fake.with(|upstream| std::mem::replace(&mut upstream.backlog, vec!["WEB-5".to_string(), "WEB-7".to_string()]));

    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-7", "WEB-8"]);
    setup.fake.with(|upstream| upstream.backlog = now);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-7", "WEB-8"]);

    // Refused, it goes back, and somebody is told.
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-7", true);
    sent(app).await;
    assert_eq!(in_backlog(app), ["WEB-7", "WEB-8"]);
    assert_eq!(problems(app), ["board: Jira refused the change: It cannot be moved."]);
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_the_search_does_not_know_yet_stays_where_it_is() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    round(app, true).await;
    setup.fake.with(|upstream| upstream.unindexed.push("WEB-5".to_string()));
    setup.fake.with(|upstream| upstream.backlog.retain(|key| key != "WEB-5"));
    round(app, true).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn being_on_the_board_is_no_edit() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;
    let state = || list(app, "SELECT remote_key || fingerprint || coalesce(synced, '') FROM jira_issue ORDER BY remote_key");
    let before = state();

    round(app, true).await;
    assert!(is_split(app));
    assert_eq!(state(), before);
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_issue_put_on_the_board_at_once_gets_there() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    round(app, true).await;

    let id = create(&setup, titled("Urgent")).await.unwrap();
    let key = text(app, &format!("SELECT key FROM issue WHERE id = {id}")).unwrap();

    // As Jira does with a new issue.
    setup.fake.with(|upstream| upstream.backlog.push(key.clone()));
    put(&setup, &key, true);

    let before = setup.fake.with(|upstream| upstream.backlog.clone());

    // Read before the move is sent, and from a listing that lags behind after that.
    assert_eq!(round(app, true).await, None);
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);

    let now = setup.fake.with(|upstream| std::mem::replace(&mut upstream.backlog, before));

    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(now, ["WEB-5", "WEB-7"]);
    setup.fake.with(|upstream| upstream.backlog = now);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn of_the_last_column_jira_says_nothing() {
    let mut upstream = split_upstream();

    upstream.issue("WEB-2").status = "Rejected".to_string();

    let setup = kanban(upstream).await;
    let app = &setup.app;

    // Jira says nothing of it, and most of that column came across the board: it goes there.
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(writes(&setup), Vec::<String>::new());

    // One that was on the board stays there.
    setup.fake.with(|upstream| {
        upstream.issue("WEB-8").status = "Rejected".to_string();
        upstream.issue("WEB-8").updated = "2031-01-01T10:00:00.000+0100".to_string();
    });
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);

    // Put in the backlog here, it stays there: Jira says nothing against it.
    put(&setup, "WEB-2", false);
    sent(app).await;
    later(&setup);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-2", "WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_jira_fails_holds_up_nothing_else() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    round(app, true).await;
    setup.fake.with(|upstream| upstream.backlog_down = true);
    put(&setup, "WEB-5", true);
    edit(&setup, "WEB-7", &titled("Sent all the same"));

    assert_eq!(round(app, false).await, None);
    assert_eq!(there(&setup, "WEB-7", |issue| issue.summary.clone()), "Sent all the same");
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(problems(app).len(), 1);
    assert!(problems(app)[0].starts_with("board: "));

    // Nor is it tried for ever.
    writes(&setup);
    assert_eq!(round(app, false).await, None);
    assert_eq!(writes(&setup), Vec::<String>::new());
}

/// What was sent to Jira is in all of its listings by now.
fn later(setup: &Setup) {
    change(setup, |tx| Ok(tx.execute("UPDATE jira_issue SET placed_at = '2020-01-01T00:00:00.000Z' WHERE placed_at IS NOT NULL", [])?));
}

/// Something that happens here while Jira answers a request.
fn meanwhile(setup: &Setup, request: &str, work: impl FnOnce(&Setup, &mut fake::Upstream) + Send + 'static) {
    let copy =
        Setup { app: setup.app.clone(), admin: setup.admin.clone(), member: setup.member.clone(), fake: setup.fake.clone(), cloud: setup.cloud, atlassian: setup.atlassian.clone() };

    setup.fake.with(|upstream| upstream.meanwhile = Some((request.to_string(), Box::new(move |upstream| work(&copy, upstream)))));
}

const ONTO_BOARD: &str = "POST /rest/agile/1.0/board/7/issue";
const TO_BACKLOG: &str = "POST /rest/agile/1.0/backlog/7/issue";
const BACKLOG: &str = "GET /rest/agile/1.0/board/7/backlog";

#[tokio::test(flavor = "multi_thread")]
async fn half_an_answer_about_the_backlog_is_none() {
    let mut upstream = split_upstream();

    upstream.backlog_cut = Some(1);

    let setup = kanban(upstream).await;
    let app = &setup.app;

    // It says there are two and sends one.
    assert_eq!(round(app, true).await, None);
    assert!(!is_split(app));
    assert!(problems(app)[0].starts_with("board: "), "{:?}", problems(app));

    setup.fake.with(|upstream| upstream.backlog_cut = None);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);

    for odd in [json!({}), json!({ "issues": [] }), json!({ "total": 0 }), json!({ "total": 1, "issues": [{ "id": "1" }] })] {
        setup.fake.with(|upstream| upstream.backlog_odd = Some(odd));
        assert_eq!(round(app, true).await, None);
        assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
        assert_eq!(problems(app).len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn features_jira_does_not_tell_of_do_not_join_the_board() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.features_odd = true);
    assert_eq!(round(app, true).await, None);
    assert!(is_split(app));
    assert_eq!(problems(app).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_column_at_the_end_is_not_the_last() {
    let mut upstream = split_upstream();

    upstream.projects[0].boards[0].columns.push(Vec::new());
    upstream.issue("WEB-2").status = "Rejected".to_string();

    let setup = kanban(upstream).await;

    in_step(&setup).await;
    assert_eq!(in_backlog(&setup.app), ["WEB-5", "WEB-7"]);

    // Of that column Jira says nothing, so a move made here stands.
    put(&setup, "WEB-2", false);
    sent(&setup.app).await;
    later(&setup);
    in_step(&setup).await;
    assert_eq!(in_backlog(&setup.app), ["WEB-2", "WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_reaches_the_last_column_while_jira_is_asked_stays_where_it_is() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    meanwhile(&setup, BACKLOG, |_, upstream| {
        upstream.issue("WEB-5").status = "Rejected".to_string();
        upstream.backlog.retain(|key| key != "WEB-5");
    });
    round(app, true).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_from_a_filter_does_not_stop_the_reading() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| {
        upstream.filter_board = true;
        upstream.backlog = vec!["WEB-7".to_string()];
    });
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-7"]);

    // Where that one was there first, the team-managed one is meant: a board from a filter never is.
    let mut upstream = split_upstream();

    upstream.filter_board = true;

    let setup = kanban(upstream).await;

    in_step(&setup).await;
    assert!(is_split(&setup.app));
    assert_eq!(in_backlog(&setup.app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_of_another_kind_is_joined_and_no_longer_sent_to() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    put(&setup, "WEB-5", true);
    setup.fake.with(|upstream| upstream.team_managed = false);
    assert_eq!(round(app, true).await, None);
    assert!(!is_split(app));
    assert_eq!(writes(&setup), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_taken_back_in_jira_before_the_next_read_is_followed() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    put(&setup, "WEB-5", true);
    sent(app).await;
    assert_eq!(writes(&setup), [ONTO_BOARD]);
    setup.fake.with(|upstream| upstream.backlog = vec!["WEB-5".to_string(), "WEB-7".to_string()]);

    // It may be a listing that lags behind, and then it no longer may.
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-7"]);
    later(&setup);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_nothing_waits_to_send_gives_way_to_jira() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    // As after an older server that knows no moves, or with the module off.
    change(&setup, |tx| Ok(tx.execute("UPDATE issue SET on_board = 1 WHERE key = 'WEB-5'", [])?));
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_there_and_back_sends_nothing() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);

    for (key, on_board) in [("WEB-5", true), ("WEB-5", false), ("WEB-8", false), ("WEB-8", true)] {
        put(&setup, key, on_board);
    }

    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(problems(app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_there_and_back_after_a_refusal_sends_nothing() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    writes(&setup);

    for on_board in [true, false] {
        put(&setup, "WEB-5", on_board);
    }

    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_does_not_take_back_a_later_move() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    meanwhile(&setup, ONTO_BOARD, |setup, _| {
        put(setup, "WEB-5", false);
        put(setup, "WEB-5", true);
    });
    put(&setup, "WEB-5", true);
    sent(app).await;
    assert_eq!(in_backlog(app), ["WEB-7"], "the later move stands");

    // It is sent, and as what it was.
    setup.fake.with(|upstream| upstream.immovable = false);
    writes(&setup);
    sent(app).await;
    assert_eq!(writes(&setup), [ONTO_BOARD]);
    assert_eq!(problems(app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_that_arrived_is_not_sent_once_more() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    meanwhile(&setup, ONTO_BOARD, |setup, _| edit(setup, "WEB-5", &titled("Edited meanwhile")));
    put(&setup, "WEB-5", true);
    sent(app).await;
    writes(&setup);

    // Moved back in Jira: an edit that waited with the move does not hide that, nor move it again.
    setup.fake.with(|upstream| upstream.backlog.push("WEB-5".to_string()));
    later(&setup);

    let jira = app.clone();

    tokio::task::spawn_blocking(move || push::pull(&jira, count(&jira, "SELECT id FROM project"), "WEB").unwrap()).await.unwrap();
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    sent(app).await;
    assert!(!writes(&setup).contains(&ONTO_BOARD.to_string()));
    assert_eq!(there(&setup, "WEB-5", |issue| issue.summary.clone()), "Edited meanwhile");
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_while_jira_is_asked_nothing_is_written_down() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    meanwhile(&setup, BACKLOG, |setup, _| {
        change(setup, |tx| Ok(tx.execute("UPDATE jira_project SET write_back = 0", [])?));
    });
    round(app, true).await;
    assert!(!is_split(app));
    assert_eq!(count(app, "SELECT count(*) FROM jira_issue WHERE on_board IS NOT NULL"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_given_with_a_move_outlives_a_board_that_starts_over() {
    let mut upstream = split_upstream();

    upstream.starts_over = true;

    let setup = kanban(upstream).await;
    let app = &setup.app;

    in_step(&setup).await;

    let (review, at_first) = (named(app, "status", "In Review"), there(&setup, "WEB-5", |issue| issue.status.clone()));

    assert_ne!(at_first, "In Review");
    put(&setup, "WEB-5", true);
    edit(&setup, "WEB-5", &IssuePatch { status_id: Some(review), ..Default::default() });
    sent(app).await;
    assert_eq!(there(&setup, "WEB-5", |issue| issue.status.clone()), "In Review");
    in_step(&setup).await;
    assert_eq!(there(&setup, "WEB-5", |issue| issue.status.clone()), "In Review");

    // Moved alone, what the board made of the status is here at once, and in the history.
    let history = |key: &str| count(app, &format!("SELECT count(*) FROM change WHERE issue_id = {} AND field = 'status'", id_of(app, key)));

    put(&setup, "WEB-5", false);
    sent(app).await;

    let before = history("WEB-5");

    put(&setup, "WEB-5", true);
    sent(app).await;

    let now = there(&setup, "WEB-5", |issue| issue.status.clone());

    assert_ne!(now, "In Review");
    assert_eq!(count(app, "SELECT status_id FROM issue WHERE key = 'WEB-5'"), named(app, "status", &now));
    assert_eq!(history("WEB-5"), before + 1);
    in_step(&setup).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_move_is_made_again_at_a_word() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    setup.fake.with(|upstream| upstream.immovable = false);
    writes(&setup);

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    sent(app).await;
    assert_eq!(writes(&setup), [ONTO_BOARD]);
    assert_eq!(in_backlog(app), ["WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_made_in_jira_since_does_not_undo_it() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;

    // Still where it was, there is something to try again.
    round(app, true).await;
    assert_eq!(problems(app).len(), 1);

    // Made after all, or by somebody there, there is not.
    setup.fake.with(|upstream| {
        upstream.immovable = false;
        upstream.backlog = vec!["WEB-7".to_string()];
    });

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    round(app, true).await;
    assert_eq!(problems(app), Vec::<String>::new());
    writes(&setup);

    // Said of a page that still shows it.
    assert_eq!(setup.admin.send(axum::http::Method::POST, &format!("/jira/write-back/problems/{problem}/retry"), None).await.0, 404);
    sent(app).await;
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(in_backlog(app), ["WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_leaves_what_else_was_refused() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    change(&setup, |tx| {
        Ok(tx.execute(
            "INSERT INTO jira_problem (project_id, subject, reason, since) SELECT id, 'version:1', 'Refused', '2026-01-01T00:00:00.000Z' FROM project",
            [],
        )?)
    });

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    assert_eq!(problems(app), ["version:1: Refused"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_of_an_issue_jira_says_nothing_of_is_made_again_at_a_word() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    change(&setup, |tx| Ok(tx.execute("UPDATE jira_issue SET on_board = NULL WHERE issue_id = (SELECT id FROM issue WHERE key = 'WEB-5')", [])?));
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    round(app, true).await;
    assert_eq!(problems(app).len(), 1);
    setup.fake.with(|upstream| upstream.immovable = false);
    writes(&setup);

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    sent(app).await;
    assert_eq!(writes(&setup), [ONTO_BOARD]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_back_is_sent_where_the_first_one_may_have_arrived() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    // Moved back while the answer, which never comes, is waited for.
    setup.fake.with(|upstream| upstream.lost_answers = vec!["board/7/issue".to_string(); 4]);
    meanwhile(&setup, ONTO_BOARD, |setup, _| put(setup, "WEB-5", false));
    put(&setup, "WEB-5", true);
    sent(app).await;
    sent(app).await;
    assert_eq!(setup.fake.with(|upstream| upstream.backlog.iter().filter(|key| *key == "WEB-5").count()), 1);
    assert!(writes(&setup).contains(&TO_BACKLOG.to_string()));
    later(&setup);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backlog_that_changes_between_its_pages_is_not_believed() {
    let mut upstream = split_upstream();

    upstream.backlog = ["WEB-5", "WEB-7", "WEB-8", "WEB-2"].map(String::from).to_vec();

    let setup = kanban(upstream).await;
    let app = &setup.app;

    // Everything after it is one place further up by the time of the second page.
    meanwhile(&setup, BACKLOG, |_, upstream| {
        upstream.meanwhile = Some((BACKLOG.to_string(), Box::new(|upstream| upstream.backlog.retain(|key| key != "WEB-5"))));
    });
    assert_eq!(round(app, true).await, None);
    assert!(!is_split(app));

    // The same one on both of them, and as many of them as there are to be.
    setup.fake.with(|upstream| upstream.backlog_odd = Some(json!({ "total": 2, "issues": [{ "key": "WEB-7" }] })));
    assert_eq!(round(app, true).await, None);
    assert!(!is_split(app));

    setup.fake.with(|upstream| upstream.backlog_odd = None);
    round(app, true).await;
    assert!(is_split(app));
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_while_jira_is_asked_nothing_is_joined() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.features = vec!["jsw.agility.board".to_string()]);
    meanwhile(&setup, "GET /rest/agile/1.0/board/7/features", |setup, _| {
        change(setup, |tx| Ok(tx.execute("UPDATE jira_project SET write_back = 0", [])?));
    });
    round(app, true).await;
    assert!(is_split(app));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_without_columns_is_not_believed() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| {
        upstream.projects[0].boards[0].columns = Vec::new();
        upstream.backlog = vec!["WEB-7".to_string()];
    });
    assert_eq!(round(app, true).await, None);
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(problems(app).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_while_a_later_one_waits_changes_nothing() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    put(&setup, "WEB-5", true);

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    assert_eq!(in_backlog(app), ["WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_problem_about_a_move_goes_with_the_split() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    assert_eq!(problems(app).len(), 1);
    setup.fake.with(|upstream| upstream.features = vec!["jsw.agility.board".to_string()]);
    round(app, true).await;
    assert!(!is_split(app));
    assert_eq!(problems(app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_moved_last_stands_where_no_answer_comes() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.lost_answers = [vec!["backlog/7/issue".to_string(); 4], vec!["board/7/issue".to_string(); 4]].concat());
    meanwhile(&setup, TO_BACKLOG, |setup, _| put(setup, "WEB-8", true));
    put(&setup, "WEB-8", false);
    sent(app).await;
    sent(app).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);

    // A word sends it once more, and not the other way.
    writes(&setup);

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    sent(app).await;
    assert_eq!(writes(&setup), [ONTO_BOARD]);
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_never_sends_the_opposite() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    change(&setup, |tx| Ok(tx.execute("UPDATE jira_issue SET on_board = NULL WHERE issue_id = (SELECT id FROM issue WHERE key = 'WEB-5')", [])?));
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;

    // Moved again, which was not sent.
    put(&setup, "WEB-5", true);
    change(&setup, |tx| Ok(tx.execute("DELETE FROM jira_dirty", [])?));
    setup.fake.with(|upstream| upstream.immovable = false);
    writes(&setup);

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    sent(app).await;
    assert_eq!(writes(&setup), [ONTO_BOARD]);
    assert_eq!(in_backlog(app), ["WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_is_kept_with_the_move() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    // Whatever becomes of the event: this one is not listened to.
    app.write(Actor::system("Jira"), |tx| hub_mod_jira::write_back::try_again(tx, hub_app::services::orgs::FIRST_ORG, problem)).unwrap();
    assert_eq!(count(app, "SELECT count(*) FROM jira_dirty WHERE placed = 1"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backlog_that_lists_an_issue_twice_is_not_believed() {
    let keys = |numbers: &[i64]| numbers.iter().map(|number| format!("WEB-{number}")).collect::<Vec<_>>();
    let mut upstream = split_upstream();

    upstream.backlog = keys(&[1, 2, 3, 4, 5, 6, 7]);

    let setup = kanban(upstream).await;

    // As many as before at every page, and never all of them.
    meanwhile(&setup, BACKLOG, move |_, upstream| {
        upstream.meanwhile = Some((
            BACKLOG.to_string(),
            Box::new(move |upstream| {
                upstream.backlog = keys(&[9, 1, 2, 3, 4, 5, 6]);
                upstream.meanwhile = Some((BACKLOG.to_string(), Box::new(move |upstream| upstream.backlog = keys(&[9, 2, 3, 4, 5, 6, 8]))));
            }),
        ));
    });
    assert_eq!(round(&setup.app, true).await, None);
    assert!(!is_split(&setup.app));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_back_while_jira_refuses_the_first_one_sends_nothing() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    meanwhile(&setup, TO_BACKLOG, |setup, _| put(setup, "WEB-8", true));
    put(&setup, "WEB-8", false);
    sent(app).await;
    sent(app).await;
    assert!(!writes(&setup).contains(&ONTO_BOARD.to_string()));
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(problems(app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_is_not_about_an_older_one() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    setup.fake.with(|upstream| upstream.immovable = true);
    put(&setup, "WEB-5", true);
    sent(app).await;
    setup.fake.with(|upstream| upstream.immovable = false);
    put(&setup, "WEB-5", true);
    sent(app).await;
    assert_eq!(problems(app), Vec::<String>::new());

    // The next one is refused while it is made once more, and what is left to send is lost.
    setup.fake.with(|upstream| upstream.immovable = true);
    meanwhile(&setup, TO_BACKLOG, |setup, _| {
        put(setup, "WEB-5", true);
        put(setup, "WEB-5", false);
    });
    put(&setup, "WEB-5", false);
    round(app, false).await;
    change(&setup, |tx| Ok(tx.execute("DELETE FROM jira_dirty", [])?));

    let problem = count(app, "SELECT id FROM jira_problem WHERE subject = 'board'");

    setup.admin.post(&format!("/jira/write-back/problems/{problem}/retry"), json!({})).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_from_the_last_column_whose_answer_was_lost_stands() {
    let mut upstream = split_upstream();

    upstream.issue("WEB-2").status = "Rejected".to_string();

    let setup = kanban(upstream).await;
    let app = &setup.app;

    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);

    // Jira may have made it: nothing it says tells otherwise.
    setup.fake.with(|upstream| upstream.lost_answers = vec!["backlog/7/issue".to_string(); 4]);
    put(&setup, "WEB-2", false);
    sent(app).await;
    later(&setup);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-2", "WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_from_the_last_column_outlives_switching_off_and_on() {
    let mut upstream = split_upstream();

    upstream.issue("WEB-2").status = "Rejected".to_string();

    let setup = kanban(upstream).await;
    let app = &setup.app;

    in_step(&setup).await;
    put(&setup, "WEB-2", false);
    sent(app).await;
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;
    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-2", "WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_the_backlog_lists_stays_there_though_it_reaches_the_last_column_at_once() {
    let setup = kanban(split_upstream()).await;

    // Listed in the backlog, then finished before the last search.
    meanwhile(&setup, BACKLOG, |_, upstream| {
        upstream.meanwhile = Some((
            "GET /rest/api/3/search/jql".to_string(),
            Box::new(|upstream: &mut fake::Upstream| upstream.issue("WEB-5").status = "Rejected".to_string()),
        ));
    });
    in_step(&setup).await;
    assert_eq!(in_backlog(&setup.app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_leaves_the_search_while_jira_is_asked_stays_where_it_is() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    meanwhile(&setup, BACKLOG, |_, upstream| {
        upstream.unindexed.push("WEB-5".to_string());
        upstream.backlog.retain(|key| key != "WEB-5");
    });
    round(app, true).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_back_after_a_lost_answer_is_sent() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;

    // The move arrives, and the answer is lost.
    setup.fake.with(|upstream| upstream.lost_answers = vec!["board/7/issue".to_string(); 4]);
    meanwhile(&setup, ONTO_BOARD, |_, upstream| upstream.backlog.retain(|key| key != "WEB-5"));
    put(&setup, "WEB-5", true);
    sent(app).await;

    // Jira may have it on the board, so the way back is sent.
    setup.fake.with(|upstream| upstream.lost_answers.clear());
    put(&setup, "WEB-5", true);
    put(&setup, "WEB-5", false);
    writes(&setup);
    sent(app).await;
    assert_eq!(writes(&setup), [TO_BACKLOG]);
    later(&setup);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_about_a_move_is_about_the_last_one_refused() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;

    // Unsure where Jira has it, with an older word about a move to the backlog.
    change(&setup, |tx| {
        Ok(tx.execute("UPDATE jira_issue SET on_board = NULL, refused = 0 WHERE issue_id = (SELECT id FROM issue WHERE key = 'WEB-5')", [])?)
    });

    // A move to the board is refused while the issue is edited.
    setup.fake.with(|upstream| upstream.immovable = true);
    meanwhile(&setup, ONTO_BOARD, |setup, _| edit(setup, "WEB-5", &titled("Edited meanwhile")));
    put(&setup, "WEB-5", true);
    round(app, false).await;
    assert_eq!(count(app, "SELECT refused FROM jira_issue WHERE issue_id = (SELECT id FROM issue WHERE key = 'WEB-5')"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jira_without_boards_leaves_the_board_whole_and_says_nothing() {
    let mut upstream = split_upstream();

    upstream.agile = false;

    let setup = kanban(upstream).await;

    round(&setup.app, true).await;
    assert!(!is_split(&setup.app));
    assert_eq!(problems(&setup.app), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_split_in_jira_has_its_backlog_here_whatever_is_switched() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    change(&setup, |tx| Ok(tx.execute("UPDATE project SET kanban_backlog = 0", [])?));
    in_step(&setup).await;
    assert!(is_split(app));
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);

    // Not split in Jira, so moves would be sent nowhere.
    let mut upstream = split_upstream();

    upstream.features = vec!["jsw.agility.board".to_string()];

    let setup = kanban(upstream).await;

    change(&setup, |tx| Ok(tx.execute("UPDATE project SET kanban_backlog = 1", [])?));
    round(&setup.app, true).await;
    assert!(!is_split(&setup.app));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_split_board_jira_no_longer_lists_is_a_problem_and_nothing_is_forgotten() {
    let setup = kanban(split_upstream()).await;
    let app = &setup.app;

    in_step(&setup).await;
    let boards = setup.fake.with(|upstream| std::mem::take(&mut upstream.projects[0].boards));
    round(app, true).await;
    assert!(is_split(app));
    assert_eq!(problems(app).len(), 1);
    setup.fake.with(|upstream| upstream.projects[0].boards = boards);
    in_step(&setup).await;
    assert_eq!(in_backlog(app), ["WEB-5", "WEB-7"]);
    assert_eq!(problems(app), Vec::<String>::new());
}
