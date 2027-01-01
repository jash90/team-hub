//! Audit only: records what the import does today. A passing test means "observed", not "correct".
mod common;

use common::{connected, fake, local, small, Client, Setup};
use hub_app::access::ProjectAccess;
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::{add_comment, add_link, add_worklog, create_issue, delete_issue, update_comment, update_issue};
use hub_app::services::sprints::{create_sprint, SprintInput};
use hub_app::services::versions::{create_version, VersionInput};
use hub_app::App;
use hub_core::{IssuePatch, LinkType, NewIssue, ProjectRole};
use serde_json::{json, Value};

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}
fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}
fn list(app: &App, sql: &str) -> Vec<String> {
    app.read(|connection| query_all(connection, sql, [], |row| row.get(0))).unwrap()
}
fn id_of(app: &App, key: &str) -> i64 {
    count(app, &format!("SELECT id FROM issue WHERE key = '{key}'"))
}
fn summary(app: &App, key: &str) -> Option<String> {
    text(app, &format!("SELECT summary FROM issue WHERE key = '{key}'"))
}
fn bodies(app: &App, key: &str) -> Vec<String> {
    list(app, &format!("SELECT c.body FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = '{key}' ORDER BY c.id"))
}
fn show(label: &str, job: &Value) {
    let report = &job["report"];
    println!(
        "AUDIT {label}: created={} updated={} unchanged={} skipped={} failed={} unmapped={}",
        report["created"], report["updated"], report["unchanged"], report["skipped"], report["failed"], report["unmapped"]
    );
}
fn plain(summary: &str) -> IssuePatch {
    IssuePatch { summary: Some(summary.to_string()), ..Default::default() }
}
async fn again(admin: &Client, more: Value) -> Value {
    let mut request = json!({ "projectKey": "WEB" });
    for (name, value) in more.as_object().unwrap() {
        request[name] = value.clone();
    }
    admin.import(request).await
}
fn remote_issue(key: &str, summary: &str, updated: &str) -> fake::FakeIssue {
    fake::FakeIssue {
        key: key.into(),
        kind: "Story".into(),
        status: "Open".into(),
        summary: summary.into(),
        priority: Some("Medium".into()),
        created: local(updated),
        updated: local(updated),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn c_nothing_goes_out() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    let project = count(&app, "SELECT id FROM project WHERE key = 'WEB'");
    let access = || ProjectAccess { id: project, key: "WEB".into(), role: ProjectRole::Admin };
    let done = count(&app, "SELECT id FROM status WHERE project_id = (SELECT id FROM project WHERE key='WEB') AND category = 'done' LIMIT 1");
    fake.take_requests();

    let issue = id_of(&app, "WEB-7");
    let user = admin.user.clone();
    app.write(user.actor(), |tx| {
        create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".into(), fields: plain("Made here") })
    })
    .unwrap();
    app.write(user.actor(), |tx| update_issue(tx, issue, &plain("Edited here"))).unwrap();
    app.write(user.actor(), |tx| update_issue(tx, issue, &IssuePatch { status_id: Some(done), ..Default::default() })).unwrap();
    app.write(user.actor(), |tx| add_comment(tx, issue, "From TeamHub")).unwrap();
    app.write(user.actor(), |tx| add_worklog(tx, issue, 30, None, "work")).unwrap();
    let sprint =
        app.write(user.actor(), |tx| create_sprint(tx, &access(), &SprintInput { name: Some("Local sprint".into()), ..Default::default() })).unwrap();
    let version =
        app.write(user.actor(), |tx| create_version(tx, &access(), &VersionInput { name: Some("9.9".into()), ..Default::default() })).unwrap();
    app.write(user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-9"), &IssuePatch { version_id: Some(Some(version.id)), ..Default::default() }))
        .unwrap();
    app.write(user.actor(), |tx| update_issue(tx, issue, &IssuePatch { priority: Some(1), sprint_id: Some(None), ..Default::default() })).unwrap();
    app.write(user.actor(), |tx| add_link(tx, &user, issue, LinkType::Blocks, "WEB-2")).unwrap();
    app.write(user.actor(), |tx| delete_issue(tx, id_of(&app, "WEB-8"))).unwrap();
    let _ = sprint;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;

    let after = fake.take_requests();
    println!("AUDIT C requests after local changes: {after:?}");
    assert!(after.is_empty());

    // Positive control: the recorder does record.
    again(&admin, json!({})).await;
    let control = fake.take_requests();
    println!("AUDIT C control requests: {}", control.len());
    assert!(!control.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn c01_key_collision() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    let user = admin.user.clone();
    let made = app
        .write(user.actor(), |tx| {
            create_issue(
                tx,
                hub_app::services::orgs::FIRST_ORG,
                &NewIssue { project_key: "WEB".into(), fields: IssuePatch { description: Some("LOCAL description".into()), ..plain("LOCAL issue") } },
            )
        })
        .unwrap();
    app.write(user.actor(), |tx| add_comment(tx, made, "LOCAL comment")).unwrap();
    let key = text(&app, &format!("SELECT key FROM issue WHERE id = {made}")).unwrap();
    println!("AUDIT 1 local key: {key}");
    let mut other = remote_issue(&key, "JIRA unrelated issue", "03-29T10:00");
    other.description = Some(fake::Text::plain("JIRA description"));
    fake.with(|upstream| upstream.issues.push(other));

    let first = again(&admin, json!({})).await;
    show("1a plain import", &first);
    println!("AUDIT 1a summary: {:?}", summary(&app, &key));
    let forced = again(&admin, json!({ "full": true, "overwriteLocal": true })).await;
    show("1b overwriteLocal", &forced);
    println!(
        "AUDIT 1b id kept={} summary={:?} description={:?} comments={:?} history={:?}",
        id_of(&app, &key) == made,
        summary(&app, &key),
        text(&app, &format!("SELECT description FROM issue WHERE id = {made}")),
        bodies(&app, &key),
        list(&app, &format!("SELECT field || ':' || coalesce(old_value,'') || '>' || coalesce(new_value,'') FROM change WHERE issue_id = {made}"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn c02a_skipped_issue_and_cursor() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    let user = admin.user.clone();
    let original = summary(&app, "WEB-5").unwrap();
    app.write(user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-5"), &plain("local edit"))).unwrap();
    fake.with(|upstream| {
        upstream.issue("WEB-5").summary = "new in Jira".into();
        upstream.issue("WEB-5").updated = local("03-27T10:00");
        upstream.issue("WEB-2").summary = "newer".into();
        upstream.issue("WEB-2").updated = local("03-28T11:00");
    });
    show("2a import while edited", &again(&admin, json!({})).await);
    app.write(user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-5"), &plain(&original))).unwrap();
    show("2a incremental after the edit was taken back", &again(&admin, json!({})).await);
    println!("AUDIT 2a after incremental: {:?}", summary(&app, "WEB-5"));
    show("2a incremental with overwriteLocal", &again(&admin, json!({ "overwriteLocal": true })).await);
    println!("AUDIT 2a after incremental+overwriteLocal: {:?}", summary(&app, "WEB-5"));
    show("2a full", &again(&admin, json!({ "full": true })).await);
    println!("AUDIT 2a after full: {:?}", summary(&app, "WEB-5"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c02b_failed_issue_and_cursor() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    fake.with(|upstream| {
        upstream.issues.push(remote_issue("WEB-20", "Broken first", "03-27T10:00"));
        upstream.overrides.insert("WEB-20".into(), json!({ "created": null }));
        upstream.issues.push(remote_issue("WEB-21", "Newer", "03-28T10:00"));
    });
    show("2b import with a broken issue", &again(&admin, json!({})).await);
    fake.with(|upstream| upstream.overrides.clear());
    show("2b incremental after repair", &again(&admin, json!({})).await);
    println!("AUDIT 2b after incremental: {:?}", summary(&app, "WEB-20"));
    show("2b full after repair", &again(&admin, json!({ "full": true })).await);
    println!("AUDIT 2b after full: {:?}", summary(&app, "WEB-20"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c03_comment_edited_here() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    let user = admin.user.clone();
    let comment = count(&app, "SELECT c.id FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = 'WEB-2' ORDER BY c.id LIMIT 1");
    app.write(user.actor(), |tx| update_comment(tx, &user, comment, "LOCAL edit of an imported comment")).unwrap();
    println!("AUDIT 3 before: {:?}", bodies(&app, "WEB-2"));
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");
        issue.comments[0].body = fake::Text::plain("JIRA edit");
        issue.comments[0].updated = local("03-28T10:00");
        issue.updated = local("03-28T10:00");
    });
    show("3 import", &again(&admin, json!({})).await);
    println!("AUDIT 3 after: {:?}", bodies(&app, "WEB-2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c04_deleted_and_moved() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    fake.with(|upstream| {
        upstream.issues.retain(|issue| issue.key != "WEB-7");
        let moved = upstream.issues.iter_mut().find(|issue| issue.key == "WEB-5").unwrap();
        moved.key = "OPS-1".into();
        moved.updated = local("03-28T10:00");
    });
    show("4 full after delete of WEB-7 and move of WEB-5 in Jira", &again(&admin, json!({ "full": true })).await);
    println!("AUDIT 4 still here: WEB-7={:?} WEB-5={:?}", summary(&app, "WEB-7"), summary(&app, "WEB-5"));
    let user = admin.user.clone();
    app.write(user.actor(), |tx| delete_issue(tx, id_of(&app, "WEB-8"))).unwrap();
    show("4 incremental after deleting WEB-8 here", &again(&admin, json!({})).await);
    println!("AUDIT 4 WEB-8 after incremental: {:?}", summary(&app, "WEB-8"));
    show("4 full after deleting WEB-8 here", &again(&admin, json!({ "full": true })).await);
    println!("AUDIT 4 WEB-8 after full: {:?}", summary(&app, "WEB-8"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c05_account_zone_changes() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    println!("AUDIT 5 cursor: {:?}", text(&app, "SELECT cursor FROM jira_project"));
    // The newest is an hour after the cursor, but the account now reads JQL dates six hours behind.
    let cursor = text(&app, "SELECT cursor FROM jira_project").unwrap();
    println!("AUDIT 5 cursor minute sent: {}", &cursor[..16]);
    fake.with(|upstream| {
        upstream.jql_shift_hours = -6;
        upstream.issue("WEB-9").summary = "changed one hour later".into();
        let day = &cursor[..11];
        let hour: i64 = cursor[11..13].parse().unwrap();
        upstream.issue("WEB-9").updated = format!("{day}{:02}{}", (hour + 1).min(23), &cursor[13..]);
        println!("AUDIT 5 WEB-9 updated: {}", upstream.issue("WEB-9").updated);
    });
    show("5 incremental", &again(&admin, json!({})).await);
    println!("AUDIT 5 WEB-9: {:?}", summary(&app, "WEB-9"));
    show("5 full", &again(&admin, json!({ "full": true })).await);
    println!("AUDIT 5 WEB-9 after full: {:?}", summary(&app, "WEB-9"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c06_restricted_comment_and_security() {
    let mut upstream = small(true);
    upstream.restricted = vec![upstream.issue("WEB-2").comments[0].id];
    upstream.overrides.insert("WEB-7".into(), json!({ "security": { "id": "1", "name": "Board only" } }));
    let Setup { app, admin, .. } = connected(upstream).await;
    let job = again(&admin, json!({})).await;
    show("6 import", &job);
    println!(
        "AUDIT 6 private={} members={}",
        count(&app, "SELECT is_private FROM project WHERE key='WEB'"),
        count(&app, "SELECT count(*) FROM project_member")
    );
    println!("AUDIT 6 comments of WEB-2: {:?} WEB-7: {:?}", bodies(&app, "WEB-2"), summary(&app, "WEB-7"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c07_removed_children() {
    let mut upstream = small(true);
    upstream.issue("WEB-2").links.push(("Blocks".into(), true, "WEB-7".into()));
    let Setup { app, admin, fake, .. } = connected(upstream).await;
    again(&admin, json!({})).await;
    let totals = |when: &str| {
        println!(
            "AUDIT 7 {when}: comments={:?} worklog_minutes={:?} links={}",
            bodies(&app, "WEB-2").len(),
            list(&app, "SELECT cast(w.minutes AS TEXT) FROM worklog w JOIN issue i ON i.id=w.issue_id WHERE i.key='WEB-2' ORDER BY w.id"),
            count(&app, "SELECT count(*) FROM issue_link")
        )
    };
    totals("before");
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");
        issue.comments.clear();
        issue.links.clear();
        if let Some(worklog) = issue.worklogs.first_mut() {
            worklog.seconds += 36_000;
        }
        issue.updated = local("03-28T10:00");
        println!("AUDIT 7 Jira now: comments=0 links=0 worklog seconds={:?}", issue.worklogs.iter().map(|w| w.seconds).collect::<Vec<_>>());
    });
    show("7 full", &again(&admin, json!({ "full": true, "overwriteLocal": true })).await);
    totals("after");
}

#[tokio::test(flavor = "multi_thread")]
async fn c08_type_above_epic() {
    let mut upstream = small(true);
    upstream.projects[0].types.push(("Initiative".into(), false, false));
    upstream.hierarchy.insert("Initiative".into(), 2);
    let mut initiative = remote_issue("WEB-30", "Initiative", "03-20T10:00");
    initiative.kind = "Initiative".into();
    upstream.issues.push(initiative);
    upstream.issue("WEB-1").parent = Some("WEB-30".into());
    let Setup { app, admin, .. } = connected(upstream).await;
    show("8 import", &again(&admin, json!({})).await);
    println!(
        "AUDIT 8 level={:?} parent of WEB-1={:?}",
        text(&app, "SELECT t.level FROM issue i JOIN issue_type t ON t.id=i.type_id WHERE i.key='WEB-30'"),
        text(&app, "SELECT p.key FROM issue i JOIN issue p ON p.id=i.parent_id WHERE i.key='WEB-1'")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn c09_two_active_sprints() {
    let mut upstream = small(true);
    upstream.projects[0].sprints[2].state = "active".into();
    upstream.projects[0].sprints[2].start = Some(local("03-19T09:00"));
    let Setup { app, admin, fake, .. } = connected(upstream).await;
    let states = |app: &App| list(app, "SELECT name || '=' || state FROM sprint ORDER BY id");
    show("9 import", &again(&admin, json!({})).await);
    println!("AUDIT 9 sprints: {:?}", states(&app));
    fake.with(|upstream| {
        upstream.projects[0].sprints[1].state = "closed".into();
        upstream.projects[0].sprints[1].complete = Some(local("04-01T09:00"));
    });
    show("9 after Sprint 2 closed in Jira", &again(&admin, json!({})).await);
    println!("AUDIT 9 sprints: {:?}", states(&app));
    // A sprint started here, then refreshed from Jira where it is still planned.
    app.write(admin.user.actor(), |tx| {
        tx.execute("UPDATE sprint SET goal = 'LOCAL goal' WHERE name = 'Sprint 3'", [])?;
        Ok(())
    })
    .unwrap();
    again(&admin, json!({})).await;
    println!("AUDIT 9 goal of Sprint 3 edited here, after import: {:?}", text(&app, "SELECT goal FROM sprint WHERE name='Sprint 3'"));
}

#[tokio::test(flavor = "multi_thread")]
async fn c10_no_totals() {
    let mut upstream = small(true);
    upstream.embedded_comments = 1;
    upstream.no_totals = true;
    let Setup { app, admin, fake, .. } = connected(upstream).await;
    show("10 import without totals", &again(&admin, json!({})).await);
    println!(
        "AUDIT 10 Jira has {} comments on WEB-2, here {}; asked for more: {:?}",
        fake.with(|upstream| upstream.issue("WEB-2").comments.len()),
        bodies(&app, "WEB-2").len(),
        fake.take_requests().iter().filter(|request| request.contains("/comment")).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn c11_partial_comments_are_never_completed() {
    let mut upstream = small(true);
    upstream.embedded_comments = 1;
    upstream.forbidden = vec!["/comment".into()];
    let Setup { app, admin, fake, .. } = connected(upstream).await;
    show("11 import, comment endpoint refused", &again(&admin, json!({})).await);
    let expected = fake.with(|upstream| {
        upstream.forbidden.clear();
        upstream.issue("WEB-2").comments.len()
    });
    show("11 full once Jira works again", &again(&admin, json!({ "full": true })).await);
    println!("AUDIT 11 Jira has {expected}, here {}", bodies(&app, "WEB-2").len());
    show("11 full+overwriteLocal", &again(&admin, json!({ "full": true, "overwriteLocal": true })).await);
    println!("AUDIT 11 after full+overwriteLocal: {}", bodies(&app, "WEB-2").len());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rich_issue() {
    for cloud in [true, false] {
        let mut upstream = small(cloud);
        let mut rich = remote_issue("WEB-40", "Rich", "03-26T10:00");
        rich.assignee = Some(if cloud { "acc-zofia".into() } else { "zofia".into() });
        rich.reporter = Some(if cloud { "acc-marek".into() } else { "marek".into() });
        rich.priority = Some("Highest".into());
        rich.labels = vec!["alpha".into(), "with space?".into()];
        rich.components = vec!["Cart".into(), "Payments".into()];
        rich.versions = vec!["1.1".into(), "1.0".into()];
        rich.sprints = vec![41, 42];
        rich.points = Some(5.0);
        rich.due = Some("2024-05-01".into());
        rich.estimate = Some(7200);
        rich.parent = Some("WEB-1".into());
        rich.links = vec![
            ("Blocks".into(), true, "WEB-2".into()),
            ("Cloners".into(), true, "WEB-3".into()),
            ("Causes".into(), false, "WEB-5".into()),
            ("Relates".into(), true, "OPS-9".into()),
        ];
        rich.attachments = vec![("spec.pdf".into(), 2048)];
        rich.status = "Done".into();
        rich.resolved = Some(local("03-26T09:00"));
        upstream.issues.push(rich);
        upstream.overrides.insert(
            "WEB-40".into(),
            json!({
                "resolution": { "name": "Won't Do" }, "watches": { "watchCount": 7 }, "votes": { "votes": 3 },
                "versions": [{ "name": "0.9" }], "environment": "iOS 17", "timeestimate": 3600, "timespent": 1800,
                "customfield_20001": { "value": "Customer A" }, "customfield_20002": "free text", "security": { "name": "Internal" },
                "subtasks": [], "reporter_note": "x"
            }),
        );
        let Setup { app, admin, fake, .. } = connected(upstream).await;
        let job = again(&admin, json!({})).await;
        show(&format!("A cloud={cloud}"), &job);
        let one = |sql: &str| text(&app, &format!("SELECT cast(({sql}) AS TEXT) FROM issue i WHERE i.key = 'WEB-40'"));
        for (name, sql) in [
            ("type", "SELECT name FROM issue_type WHERE id = i.type_id"),
            ("status", "SELECT name || '/' || category FROM status WHERE id = i.status_id"),
            ("priority", "i.priority"),
            ("assignee", "SELECT name || ' active=' || active FROM user WHERE id = i.assignee_id"),
            ("reporter", "SELECT name || ' active=' || active FROM user WHERE id = i.reporter_id"),
            ("parent", "SELECT key FROM issue WHERE id = i.parent_id"),
            ("sprint", "SELECT name FROM sprint WHERE id = i.sprint_id"),
            ("version", "SELECT name FROM version WHERE id = i.version_id"),
            ("points", "i.points"),
            ("due", "i.due_date"),
            ("estimate", "i.estimate_minutes"),
            ("resolved", "i.resolved_at"),
            ("description", "i.description"),
            ("labels", "SELECT group_concat(label, '|') FROM issue_label WHERE issue_id = i.id"),
            ("components", "SELECT group_concat(component_id, '|') FROM issue_component WHERE issue_id = i.id"),
            ("watchers", "SELECT count(*) FROM watcher WHERE issue_id = i.id"),
            ("links", "SELECT group_concat(type || '>' || target_id, '|') FROM issue_link WHERE source_id = i.id"),
        ] {
            println!("AUDIT A cloud={cloud} {name}: {:?}", one(sql));
        }
        let dump = list(&app, "SELECT coalesce(description,'') || summary FROM issue").join("\n") + &job.to_string();
        for lost in ["Won't Do", "iOS 17", "Customer A", "free text", "Internal", "0.9"] {
            println!("AUDIT A cloud={cloud} trace of {lost:?} in issues or report: {}", dump.contains(lost));
        }
        println!("AUDIT A cloud={cloud} transition rules: {}", count(&app, "SELECT count(*) FROM transition"));
        println!(
            "AUDIT A cloud={cloud} fields asked: {:?}",
            fake.take_requests().iter().find(|request| request.contains("fields=")).map(|request| request.chars().take(700).collect::<String>())
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn c12_local_planning_is_reset() {
    let Setup { app, admin, member, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    let project = count(&app, "SELECT id FROM project WHERE key='WEB'");
    println!(
        "AUDIT 12 ordinary member may read the imported project: {:?}",
        app.read(|c| hub_app::access::project_access_by_id(c, &member.user, project)).map(|a| format!("{:?}", a.role)).map_err(|e| e.message)
    );
    let sprint = |name: &str| text(&app, &format!("SELECT state || ' goal=' || goal || ' name=' || name FROM sprint WHERE name LIKE '{name}%'"));
    let user = admin.user.clone();
    let id = |name: &str| count(&app, &format!("SELECT id FROM sprint WHERE name='{name}'"));
    // Sprint 2 is completed here and Sprint 3 started, through the services people use.
    app.write(user.actor(), |tx| {
        hub_app::services::sprints::update_sprint(tx, &user, id("Sprint 3"), &SprintInput { goal: Some("LOCAL goal".into()), ..Default::default() })
    })
    .unwrap();
    app.write(user.actor(), |tx| {
        tx.execute("UPDATE sprint SET state='closed', completed_at='2024-04-01T10:00:00.000Z' WHERE name='Sprint 2'", [])?;
        Ok(())
    })
    .unwrap();
    app.write(user.actor(), |tx| hub_app::services::sprints::start_sprint(tx, &user, id("Sprint 3"), &SprintInput::default())).unwrap();
    println!("AUDIT 12 before: {:?} | {:?}", sprint("Sprint 2"), sprint("Sprint 3"));
    let job = again(&admin, json!({})).await;
    show("12 plain import, nothing changed in Jira", &job);
    println!("AUDIT 12 after: {:?} | {:?}", sprint("Sprint 2"), sprint("Sprint 3"));

    // A status renamed here.
    let status = count(&app, "SELECT id FROM status WHERE name='In Review'");
    let access = ProjectAccess { id: project, key: "WEB".into(), role: ProjectRole::Admin };
    app.write(user.actor(), |tx| {
        hub_app::services::projects::update_status(
            tx,
            &access,
            status,
            &hub_app::services::projects::StatusInput {
                name: Some("Przegląd".into()),
                category: None,
                on_board: None,
                wip_limit: None,
                require_version: None, review_after_merge: None,
                position: None,
            },
        )
    })
    .unwrap();
    show("12 import after renaming a status here", &again(&admin, json!({})).await);
    println!("AUDIT 12 statuses: {:?}", list(&app, "SELECT name FROM status ORDER BY position, id"));

    // A link removed here, then its issue changes in Jira.
    let before = count(&app, "SELECT count(*) FROM issue_link");
    app.write(user.actor(), |tx| {
        tx.execute("DELETE FROM issue_link", [])?;
        Ok(())
    })
    .unwrap();
    fake.with(|u| {
        for i in u.issues.iter_mut() {
            i.updated = local("03-29T10:00");
        }
    });
    again(&admin, json!({})).await;
    println!("AUDIT 12 links before={before}, after removing all here and importing: {}", count(&app, "SELECT count(*) FROM issue_link"));

    // Version: a new date in Jira, and a rename.
    fake.with(|u| {
        u.projects[0].versions[1].release = Some("2024-09-09".into());
    });
    again(&admin, json!({})).await;
    println!("AUDIT 12 version 1.1 date after Jira moved it to 2024-09-09: {:?}", text(&app, "SELECT release_date FROM version WHERE name='1.1'"));
    fake.with(|u| {
        u.projects[0].versions[1].name = "1.1-renamed".into();
        u.projects[0].components[0] = "Cart-renamed".into();
        u.projects[0].name = "Renamed project".into();
    });
    again(&admin, json!({})).await;
    println!(
        "AUDIT 12 versions after rename in Jira: {:?} components: {:?} project: {:?}",
        list(&app, "SELECT name FROM version ORDER BY id"),
        list(&app, "SELECT name FROM component ORDER BY id"),
        text(&app, "SELECT name FROM project")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn c13_index_lag() {
    // Atlassian: "Recent updates might not be immediately visible" in search results.
    let Setup { app, admin, fake, .. } = connected(small(true)).await;
    again(&admin, json!({})).await;
    fake.with(|u| {
        u.issue("WEB-2").summary = "visible at once".into();
        u.issue("WEB-2").updated = local("03-28T11:00");
    });
    again(&admin, json!({})).await;
    // Changed at 10:58, indexed only now.
    fake.with(|u| {
        u.issue("WEB-9").summary = "indexed late".into();
        u.issue("WEB-9").updated = local("03-28T10:58");
    });
    show("13 incremental", &again(&admin, json!({})).await);
    println!("AUDIT 13 WEB-9: {:?}", summary(&app, "WEB-9"));
}
