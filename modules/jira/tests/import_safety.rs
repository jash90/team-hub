//! The import run again and again, over work done here and changes made in Jira: nothing
//! made here is lost, and nothing Jira has stays behind the mark the next import goes on from.
mod common;

use common::{connected, fake, local, small, Client, Setup};
use hub_app::access::ProjectAccess;
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::{add_comment, create_issue, delete_issue, update_comment, update_issue};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::sprints::{complete_sprint, create_sprint, start_sprint, update_sprint, SprintInput};
use hub_app::App;
use hub_core::{IssuePatch, NewIssue, ProjectRole};
use serde_json::{json, Value};
use std::time::Duration;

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

/// When Jira last changed an issue, as the import noted it; null until the issue is fully imported.
fn remote_updated(app: &App, key: &str) -> Option<String> {
    text(app, &format!("SELECT j.remote_updated FROM jira_issue j JOIN issue i ON i.id = j.issue_id WHERE i.key = '{key}'"))
}

/// The mark the next import goes on from: Jira's own text of the newest change it reported.
fn cursor(app: &App) -> Option<String> {
    text(app, "SELECT cursor FROM jira_project")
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

/// Created, updated, unchanged, and how many issues were skipped and failed.
fn counts(job: &Value) -> (i64, i64, i64, usize, usize) {
    let report = &job["report"];
    let number = |name: &str| report[name].as_i64().unwrap_or(-1);

    (
        number("created"),
        number("updated"),
        number("unchanged"),
        report["skipped"].as_array().map_or(99, Vec::len),
        report["failed"].as_array().map_or(99, Vec::len),
    )
}

/// The issues of a report's list, with the reason given for each.
fn notes(job: &Value, list: &str) -> Vec<(String, String)> {
    job["report"][list]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| (note["key"].as_str().unwrap_or("").to_string(), note["reason"].as_str().unwrap_or("").to_string()))
        .collect()
}

/// What the report says outside the lists of issues, the notes about the import as a whole.
fn said(job: &Value) -> Vec<String> {
    job["report"]["unmapped"].as_array().unwrap().iter().map(|line| line.as_str().unwrap_or("").to_string()).collect()
}

/// The JQL of the searches an import made, in order.
fn searches(requests: &[String]) -> Vec<String> {
    requests
        .iter()
        .filter(|request| request.contains("/search") && request.contains("jql="))
        .filter_map(|request| request.split_once("jql="))
        .map(|(_, query)| query)
        .map(|query| {
            query
                .split('&')
                .next()
                .unwrap_or("")
                .replace("%20", " ")
                .replace("%22", "\"")
                .replace("%3E%3D", ">=")
                .replace("%3D", "=")
                .replace("%3A", ":")
        })
        .collect()
}

/// State and goal of a sprint, as the row has them.
fn sprint(app: &App, name: &str) -> (String, String) {
    let row = sprint_row(app, name);
    let mut parts = row.split('|');

    (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string())
}

/// State, goal and dates of a sprint, as the row has them.
fn sprint_row(app: &App, name: &str) -> String {
    text(
        app,
        &format!(
            "SELECT state || '|' || goal || '|' || coalesce(start_date, '-') || '|' || coalesce(end_date, '-') || '|' || coalesce(completed_at, '-') FROM sprint WHERE name = '{name}'"
        ),
    )
    .unwrap_or_default()
}

/// The sprints that run here.
fn running(app: &App) -> Vec<String> {
    list(app, "SELECT name FROM sprint WHERE state = 'active' ORDER BY id")
}

/// What the import remembers of what it last wrote to a sprint.
fn snapshot(app: &App, name: &str) -> Option<String> {
    text(app, &format!("SELECT j.snapshot FROM jira_sprint j JOIN sprint s ON s.id = j.sprint_id WHERE s.name = '{name}'"))
}

fn said_of_sprint(job: &Value, name: &str) -> Vec<String> {
    said(job).into_iter().filter(|line| line.contains(&format!("“{name}”"))).collect()
}

/// What the report says of sprints.
fn said_of_sprints(job: &Value) -> Vec<String> {
    said(job).into_iter().filter(|line| line.contains("“Sprint")).collect()
}

fn sprint_id(app: &App, name: &str) -> i64 {
    count(app, &format!("SELECT id FROM sprint WHERE name = '{name}'"))
}

// ---------- 1. an issue that did not come from Jira ----------

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_did_not_come_from_jira_is_never_overwritten() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // Made here after the import, before TEAM-85: it took the next number, which Jira gives its
    // own, unrelated issue.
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

    let key = common::numbered_the_old_way(&app, made, 10);

    assert_eq!(key, "WEB-10");
    fake.with(|upstream| {
        let mut other = remote_issue(&key, "JIRA unrelated issue", "03-29T10:00");

        other.description = Some(fake::Text::plain("JIRA description"));
        upstream.issues.push(other);
    });

    let reason = "An issue with this key already exists here and did not come from Jira";

    // Not even to an administrator who lets Jira's version win over what was edited here: that
    // is for issues the import brought, and this one never was one of them.
    for options in [json!({}), json!({ "full": true, "overwriteLocal": true }), json!({ "overwriteLocal": true })] {
        let job = again(&admin, options.clone()).await;

        assert_eq!(notes(&job, "skipped"), vec![(key.clone(), reason.to_string())], "{options}: {job}");
        assert_eq!(notes(&job, "failed"), vec![], "{options}: {job}");
        assert_eq!(id_of(&app, &key), made, "{options}");
        assert_eq!(summary(&app, &key).as_deref(), Some("LOCAL issue"), "{options}");
        assert_eq!(text(&app, &format!("SELECT description FROM issue WHERE id = {made}")).as_deref(), Some("LOCAL description"), "{options}");
        assert_eq!(bodies(&app, &key), vec!["LOCAL comment"], "{options}");
        assert_eq!(count(&app, &format!("SELECT count(*) FROM change WHERE issue_id = {made}")), 0, "{options}");
        assert_eq!(remote_updated(&app, &key), None, "{options}: nothing of it comes from Jira");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_made_here_in_a_project_that_only_reads_jira_takes_a_key_jira_never_gives() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    // Jira's issues go up to WEB-9, and the project only reads Jira.
    again(&admin, json!({})).await;
    assert_eq!(count(&app, "SELECT write_back FROM jira_project"), 0);

    let user = admin.user.clone();
    let make = |summary: &str| {
        let new = NewIssue { project_key: "WEB".into(), fields: plain(summary) };

        app.write(user.actor(), |tx| create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new)).unwrap()
    };
    let made = make("LOCAL issue");

    assert_eq!(text(&app, &format!("SELECT key FROM issue WHERE id = {made}")).as_deref(), Some("WEB-100000"));

    // Jira makes its next issue: WEB-10, which is free here.
    fake.with(|upstream| upstream.issues.push(remote_issue("WEB-10", "JIRA next issue", "03-29T10:00")));

    let job = again(&admin, json!({})).await;

    assert_eq!((counts(&job).0, counts(&job).3, counts(&job).4), (1, 0, 0), "{job}");
    assert_eq!(summary(&app, "WEB-10").as_deref(), Some("JIRA next issue"));
    assert!(remote_updated(&app, "WEB-10").is_some(), "{job}");
    assert_eq!(summary(&app, "WEB-100000").as_deref(), Some("LOCAL issue"));
    assert_eq!(remote_updated(&app, "WEB-100000"), None);
    assert!(waiting(&app).is_empty(), "{job}");
    assert_eq!(admin.get("/jira/write-back").await[0]["clashes"], json!([]));

    // The next one made here follows in its own range, past Jira's numbers and its own.
    let next = make("LOCAL second");

    assert_eq!(text(&app, &format!("SELECT key FROM issue WHERE id = {next}")).as_deref(), Some("WEB-100001"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_taken_here_shows_in_the_sync_status_of_a_project_that_only_reads_jira_until_the_issue_here_is_gone() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // Made here before TEAM-85, with the key Jira gives its next issue.
    let user = admin.user.clone();
    let made = app
        .write(user.actor(), |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".into(), fields: plain("LOCAL issue") })
        })
        .unwrap();
    let key = common::numbered_the_old_way(&app, made, 10);

    fake.with(|upstream| upstream.issues.push(remote_issue(&key, "JIRA unrelated issue", "03-29T10:00")));
    assert_eq!(admin.get("/jira/write-back").await[0]["clashes"], json!([]));

    let job = again(&admin, json!({})).await;
    let listed = admin.get("/jira/write-back").await;
    let project = &listed[0];

    assert_eq!(notes(&job, "skipped"), vec![(key.clone(), NOT_FROM_JIRA.to_string())], "{job}");
    assert_eq!(project["on"], false, "{listed}");
    assert_eq!(project["clashes"].as_array().map(Vec::len), Some(1), "{listed}");
    assert_eq!(
        (project["clashes"][0]["remoteKey"].as_str(), project["clashes"][0]["issueKey"].as_str(), project["clashes"][0]["summary"].as_str()),
        (Some("WEB-10"), Some("WEB-10"), Some("LOCAL issue")),
        "{listed}"
    );
    assert!(project["clashes"][0]["since"].as_str().is_some_and(|since| !since.is_empty()), "{listed}");
    // Nor is what only two-way sync shows filled in for it.
    assert_eq!((project["problems"].clone(), project["localIssues"].clone()), (json!([]), json!([])), "{listed}");

    // Gone here: Jira's issue comes with the next read, and the clash is over.
    app.write(user.actor(), |tx| delete_issue(tx, made)).unwrap();

    let arrived = again(&admin, json!({})).await;

    assert_eq!(counts(&arrived).0, 1, "{arrived}");
    assert_eq!(admin.get("/jira/write-back").await[0]["clashes"], json!([]));
}

// ---------- 2. nothing is lost behind the mark ----------

const NOT_FROM_JIRA: &str = "An issue with this key already exists here and did not come from Jira";
const EDITED_HERE: &str = "Edited here after it was imported; the newer version in Jira was not applied";
const BROKEN: &str = "Jira sent it without a key or a creation date";
/// Why an issue with comments or work logs missing waits for the next import.
const LACKING: &str = "its comments or work logs are missing";

/// WEB-5 is edited here and in Jira, so it is skipped; WEB-2 changes in Jira a day later.
async fn issue_edited_here_and_in_jira(admin: &Client, app: &App, fake: &common::fake::Fake) -> Value {
    let web5 = id_of(app, "WEB-5");

    app.write(admin.user.actor(), |tx| update_issue(tx, web5, &plain("local edit"))).unwrap();
    fake.with(|upstream| {
        upstream.issue("WEB-5").summary = "new in Jira".into();
        upstream.issue("WEB-5").updated = local("03-27T10:00");
        upstream.issue("WEB-2").summary = "newer".into();
        upstream.issue("WEB-2").updated = local("03-28T11:00");
    });

    let job = again(admin, json!({})).await;

    // WEB-2 is updated, WEB-5 skipped, and the issue that set the mark comes back unchanged.
    assert_eq!(counts(&job), (0, 1, 1, 1, 0), "{job}");
    assert_eq!(notes(&job, "skipped"), vec![("WEB-5".to_string(), EDITED_HERE.to_string())], "{job}");
    assert_eq!(summary(app, "WEB-5").as_deref(), Some("local edit"));

    job
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_skipped_because_it_was_edited_here_is_seen_again_once_the_edit_is_taken_back() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    let job = issue_edited_here_and_in_jira(&admin, &app, &fake).await;

    // The mark is not held by the issue that was skipped: it goes on to the newest change of
    // the run. The skipped one is kept apart, to be read again on its own. The search of this
    // run brought it already: nothing is read twice.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T11:00").as_str()), "{job}");
    assert_eq!(waiting(&app), vec![("WEB-5".to_string(), EDITED_HERE.to_string())], "{job}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 0, "{job}");

    // So the next import does not read all that changed since the 27th again: that one issue, on its own.
    let second = again(&admin, json!({})).await;

    assert_eq!(counts(&second), (0, 0, 1, 1, 0), "{second}");
    assert_eq!(notes(&second, "skipped"), vec![("WEB-5".to_string(), EDITED_HERE.to_string())], "{second}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 1, "{second}");
    assert_eq!(waiting(&app).len(), 1, "{second}");

    // The edit is taken back: the next import applies what Jira has, and nothing is left to read again.
    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-5"), &plain("Rounding"))).unwrap();

    let settled = again(&admin, json!({})).await;

    assert_eq!(counts(&settled), (0, 1, 1, 0, 0), "{settled}");
    assert_eq!(summary(&app, "WEB-5").as_deref(), Some("new in Jira"), "{settled}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T11:00").as_str()), "{settled}");
    assert!(waiting(&app).is_empty(), "{settled}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 1, "read on its own, as Jira's change is older than the window: {settled}");

    let after = again(&admin, json!({})).await;

    assert_eq!(notes(&after, "skipped"), vec![], "{after}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 0, "nothing is left to read again: {after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_that_lets_jira_win_reaches_what_was_skipped_without_reading_everything() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    issue_edited_here_and_in_jira(&admin, &app, &fake).await;
    fake.take_requests();

    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(counts(&forced), (0, 1, 1, 0, 0), "{forced}");
    assert_eq!(forced["processed"], 2, "the issue at the mark, and the skipped one on its own; not all seven: {forced}");
    assert_eq!(summary(&app, "WEB-5").as_deref(), Some("new in Jira"), "{forced}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 1, "{forced}");
    assert!(waiting(&app).is_empty(), "{forced}");
}

const GONE: &str = "WEB-5: Jira no longer has it under this key; it is not read again";

/// Jira answers 404 for an issue that is gone, and for one the account may not see just now: a
/// permission or a security level was changed, and may be changed back. So the answer is not
/// taken for proof at once: the issue is asked again, and given up after three in a row.
#[tokio::test(flavor = "multi_thread")]
async fn an_issue_jira_no_longer_has_is_given_up_after_three_such_answers_in_a_row() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    issue_edited_here_and_in_jira(&admin, &app, &fake).await;

    // Deleted in Jira. What was edited here stays.
    fake.with(|upstream| upstream.issues.retain(|issue| issue.key != "WEB-5"));

    for times in 1..=2 {
        let job = again(&admin, json!({})).await;

        assert_eq!(counts(&job), (0, 0, 1, 0, 0), "{times}: {job}");
        assert_eq!(notes(&job, "failed"), vec![], "{times}: {job}");
        assert_eq!(
            said(&job),
            vec![format!("WEB-5: Jira says it no longer has it under this key ({times} of 3); after the third such answer it is not read again")],
            "{times}: {job}"
        );
        // The row and its reason are left as they were.
        assert_eq!(waiting(&app), vec![("WEB-5".to_string(), EDITED_HERE.to_string())], "{times}: {job}");
        assert_eq!(summary(&app, "WEB-5").as_deref(), Some("local edit"), "{times}: {job}");
        assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 1, "{times}: {job}");
    }

    // The third answer in a row: given up, and said.
    let job = again(&admin, json!({})).await;

    assert_eq!(counts(&job), (0, 0, 1, 0, 0), "{job}");
    assert_eq!(notes(&job, "failed"), vec![], "{job}");
    assert_eq!(said(&job), vec![GONE.to_string()], "{job}");
    assert!(waiting(&app).is_empty(), "{job}");
    assert_eq!(summary(&app, "WEB-5").as_deref(), Some("local edit"), "{job}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T11:00").as_str()), "{job}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 1, "{job}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-5"), 0, "given up: not read again");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_jira_will_not_show_for_a_while_is_not_given_up() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    issue_edited_here_and_in_jira(&admin, &app, &fake).await;

    // The account loses sight of WEB-5 for two imports (a permission changed): Jira answers 404, as for a deleted issue.
    let hidden = fake.with(|upstream| {
        let at = upstream.issues.iter().position(|issue| issue.key == "WEB-5").unwrap();

        upstream.issues.remove(at)
    });

    for _ in 0..2 {
        again(&admin, json!({})).await;
    }

    assert_eq!(count(&app, "SELECT missing FROM jira_pending WHERE remote_key = 'WEB-5'"), 2);
    assert_eq!(waiting(&app), vec![("WEB-5".to_string(), EDITED_HERE.to_string())]);

    // It can be seen again: the next import gets it, and nothing of it is said.
    fake.with(|upstream| upstream.issues.push(hidden));

    let back = again(&admin, json!({})).await;

    assert_eq!(notes(&back, "skipped"), vec![("WEB-5".to_string(), EDITED_HERE.to_string())], "{back}");
    assert!(said(&back).iter().all(|line| !line.starts_with("WEB-5: ")), "{back}");
    assert_eq!(count(&app, "SELECT missing FROM jira_pending WHERE remote_key = 'WEB-5'"), 0, "counted from the start after that: {back}");

    // The edit is taken back: Jira's version arrives, and nothing waits any more.
    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-5"), &plain("Rounding"))).unwrap();

    let settled = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-5").as_deref(), Some("new in Jira"), "{settled}");
    assert!(waiting(&app).is_empty(), "{settled}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_cannot_be_read_again_waits_for_the_next_import() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    issue_edited_here_and_in_jira(&admin, &app, &fake).await;

    // Jira refuses to give that one issue on its own.
    fake.with(|upstream| upstream.forbidden = vec!["/issue/WEB-5".to_string()]);

    let job = again(&admin, json!({})).await;

    // Said of the issue. The import itself goes through, and the mark does not go back.
    assert_eq!(notes(&job, "failed"), vec![("WEB-5".to_string(), REFUSED.to_string())], "{job}");
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T11:00").as_str()), "{job}");
    assert_eq!(waiting(&app), vec![("WEB-5".to_string(), REFUSED.to_string())], "{job}");

    // Jira answers again: the next import gets it.
    fake.with(|upstream| upstream.forbidden.clear());

    let next = again(&admin, json!({})).await;

    assert_eq!(notes(&next, "skipped"), vec![("WEB-5".to_string(), EDITED_HERE.to_string())], "{next}");
    assert_eq!(notes(&next, "failed"), vec![], "{next}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_of_jira_whose_key_is_taken_here_arrives_once_the_local_issue_is_gone() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // Made here after the import, before TEAM-85: it took the next number, which Jira gives its
    // own, unrelated issue.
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

    let key = common::numbered_the_old_way(&app, made, 10);

    assert_eq!(key, "WEB-10");
    fake.with(|upstream| {
        let mut other = remote_issue(&key, "JIRA unrelated issue", "03-29T10:00");

        other.description = Some(fake::Text::plain("JIRA description"));
        upstream.issues.push(other);
    });

    let job = again(&admin, json!({})).await;

    // Jira's issue is skipped, and does not hold the mark.
    assert_eq!(notes(&job, "skipped"), vec![(key.clone(), NOT_FROM_JIRA.to_string())], "{job}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-29T10:00").as_str()), "{job}");
    assert_eq!(waiting(&app), vec![(key.clone(), NOT_FROM_JIRA.to_string())], "{job}");

    // Another issue changes days later. This import's window still starts at the skipped one:
    // the search brings it, and it is not read twice.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "newer".into();
        upstream.issue("WEB-2").updated = local("04-03T10:00");
    });

    let second = again(&admin, json!({})).await;

    assert_eq!(notes(&second, "skipped"), vec![(key.clone(), NOT_FROM_JIRA.to_string())], "{second}");
    assert_eq!(reads_of(&fake.take_requests(), &key), 0, "{second}");
    assert_eq!(cursor(&app).as_deref(), Some(local("04-03T10:00").as_str()), "{second}");

    // Now the search no longer brings it: it is read on its own, and skipped again.
    let third = again(&admin, json!({})).await;

    assert_eq!(notes(&third, "skipped"), vec![(key.clone(), NOT_FROM_JIRA.to_string())], "{third}");
    assert_eq!(reads_of(&fake.take_requests(), &key), 1, "{third}");

    // The local issue is deleted: Jira's arrives, though it did not change in Jira.
    app.write(user.actor(), |tx| delete_issue(tx, made)).unwrap();

    let arrived = again(&admin, json!({})).await;

    assert_eq!(counts(&arrived), (1, 0, 1, 0, 0), "{arrived}");
    assert_eq!(summary(&app, &key).as_deref(), Some("JIRA unrelated issue"), "{arrived}");
    assert!(waiting(&app).is_empty(), "{arrived}");
    assert_eq!(reads_of(&fake.take_requests(), &key), 1, "{arrived}");

    let after = again(&admin, json!({})).await;

    assert_eq!(reads_of(&fake.take_requests(), &key), 0, "arrived: not read again: {after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_jira_sent_broken_is_seen_again_once_it_is_whole() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    fake.with(|upstream| {
        upstream.issues.push(remote_issue("WEB-20", "Broken first", "03-27T10:00"));
        // Without a creation date there is no issue to store.
        upstream.overrides.insert("WEB-20".into(), json!({ "created": null }));
        upstream.issues.push(remote_issue("WEB-21", "Newer", "03-28T10:00"));
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(notes(&job, "failed"), vec![("WEB-20".to_string(), BROKEN.to_string())], "{job}");
    assert_eq!(counts(&job), (1, 0, 1, 0, 1), "{job}");
    // The mark is not held by it: the issue has a key, and is asked for again on its own.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T10:00").as_str()), "{job}");
    assert_eq!(waiting(&app), vec![("WEB-20".to_string(), BROKEN.to_string())], "{job}");

    // Still broken: said of it again, and kept for the next import.
    let broken = again(&admin, json!({})).await;

    assert_eq!(notes(&broken, "failed"), vec![("WEB-20".to_string(), BROKEN.to_string())], "{broken}");
    assert_eq!(counts(&broken), (0, 0, 1, 0, 1), "{broken}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-20"), 1, "{broken}");

    fake.with(|upstream| upstream.overrides.clear());

    let repaired = again(&admin, json!({})).await;

    assert_eq!(counts(&repaired), (1, 0, 1, 0, 0), "{repaired}");
    assert_eq!(summary(&app, "WEB-20").as_deref(), Some("Broken first"), "{repaired}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T10:00").as_str()), "{repaired}");
    assert!(waiting(&app).is_empty(), "{repaired}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_jira_sent_without_any_date_or_key_leaves_the_mark_where_it_is() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    let before = cursor(&app);

    assert_eq!(before.as_deref(), Some(local("03-20T12:00").as_str()));
    fake.with(|upstream| {
        upstream.issues.push(remote_issue("WEB-20", "No dates at all", "03-27T10:00"));
        upstream.overrides.insert("WEB-20".into(), json!({ "created": null, "updated": null }));
        // Nor a key: nothing to ask for it by.
        upstream.keyless = vec!["WEB-20".to_string()];
        upstream.issues.push(remote_issue("WEB-21", "Newer", "03-28T10:00"));
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(notes(&job, "failed"), vec![("?".to_string(), BROKEN.to_string())], "{job}");
    // There is no telling when it changed, and no way of asking for it again: nothing may go past it.
    assert_eq!(cursor(&app), before, "{job}");
    assert!(waiting(&app).is_empty(), "nothing to ask for by: {job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_jira_sent_without_any_date_but_with_a_key_does_not_hold_the_mark() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    fake.with(|upstream| {
        upstream.issues.push(remote_issue("WEB-20", "No dates at all", "03-27T10:00"));
        upstream.overrides.insert("WEB-20".into(), json!({ "created": null, "updated": null }));
        upstream.issues.push(remote_issue("WEB-21", "Newer", "03-28T10:00"));
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(notes(&job, "failed"), vec![("WEB-20".to_string(), BROKEN.to_string())], "{job}");
    assert_eq!(counts(&job), (1, 0, 1, 0, 1), "{job}");
    // It can be asked for by its key, so the mark goes on.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T10:00").as_str()), "{job}");
    assert_eq!(waiting(&app), vec![("WEB-20".to_string(), BROKEN.to_string())], "{job}");

    // Jira sends it whole now.
    fake.with(|upstream| upstream.overrides.clear());

    let whole = again(&admin, json!({})).await;

    assert_eq!(counts(&whole), (1, 0, 1, 0, 0), "{whole}");
    assert_eq!(summary(&app, "WEB-20").as_deref(), Some("No dates at all"), "{whole}");
    assert!(waiting(&app).is_empty(), "{whole}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_could_not_be_stored_is_seen_again() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    fake.with(|upstream| {
        upstream.issues.push(remote_issue("WEB-20", "Not stored the first time", "03-27T10:00"));
        upstream.issues.push(remote_issue("WEB-21", "Newer", "03-28T10:00"));
    });
    // The database refuses that one issue, as any failure on its way in would.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch(
            "CREATE TRIGGER refuse_web20 BEFORE INSERT ON issue WHEN NEW.key = 'WEB-20'
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        )?;

        Ok(())
    })
    .unwrap();

    let job = again(&admin, json!({})).await;

    assert_eq!(counts(&job), (1, 0, 1, 0, 1), "{job}");
    assert_eq!(notes(&job, "failed").first().map(|(key, _)| key.as_str()), Some("WEB-20"), "{job}");
    assert_eq!(summary(&app, "WEB-20"), None);
    // The mark is not held by the issue that failed: it is asked for again on its own.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T10:00").as_str()), "{job}");
    assert_eq!(waiting(&app).len(), 1, "{job}");

    // Refused again: said of it, and kept for the next import.
    let refused = again(&admin, json!({})).await;

    assert_eq!(counts(&refused), (0, 0, 1, 0, 1), "{refused}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-20"), 1, "{refused}");
    assert_eq!(waiting(&app).len(), 1, "{refused}");

    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch("DROP TRIGGER refuse_web20")?;
        Ok(())
    })
    .unwrap();

    let stored = again(&admin, json!({})).await;

    assert_eq!(counts(&stored), (1, 0, 1, 0, 0), "{stored}");
    assert_eq!(summary(&app, "WEB-20").as_deref(), Some("Not stored the first time"), "{stored}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-28T10:00").as_str()), "{stored}");
    assert!(waiting(&app).is_empty(), "{stored}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_reads_again_at_most_five_hundred_issues_the_oldest_first() {
    let mut upstream = small(true);

    for number in 1000..1502 {
        upstream.issues.push(remote_issue(&format!("WEB-{number}"), "Left over", "03-19T10:00"));
    }

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;

    // All of them are left over from earlier imports, one a second.
    app.write(hub_app::Actor::system("test"), |tx| {
        for number in 1000..1502 {
            let since = (chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap() + chrono::Duration::seconds(number as i64)).to_rfc3339();

            tx.execute(
                "INSERT INTO jira_pending (project_id, remote_key, reason, since) VALUES ((SELECT project_id FROM jira_project), ?1, 'left over', ?2)",
                [&format!("WEB-{number}"), &since],
            )?;
        }

        Ok(())
    })
    .unwrap();

    let job = again(&admin, json!({})).await;
    let requests = fake.take_requests();

    // The oldest 500, each once; found whole and unchanged, they leave the list.
    assert_eq!(requests.iter().filter(|request| request.starts_with("GET ") && request.contains("/issue/WEB-1")).count(), 500, "{job}");
    assert_eq!(list(&app, "SELECT remote_key FROM jira_pending ORDER BY remote_key"), vec!["WEB-1500".to_string(), "WEB-1501".to_string()], "{job}");
    assert_eq!(counts(&job), (0, 0, 501, 0, 0), "{job}");
    assert_eq!(notes(&job, "failed"), vec![], "{job}");
    assert_eq!(
        said(&job),
        vec!["An import reads at most 500 issues again that did not come through whole; 2 more of them wait for the next one".to_string()],
        "{job}"
    );

    // The rest by the next one.
    let next = again(&admin, json!({})).await;
    let requests = fake.take_requests();

    assert!(waiting(&app).is_empty(), "{next}");
    assert_eq!(reads_of(&requests, "WEB-1500") + reads_of(&requests, "WEB-1501"), 2, "{next}");
}

/// WEB-2 comes without its second comment and work log, and is edited here.
async fn incomplete_and_edited_here(cloud: bool) -> Setup {
    let mut upstream = small(cloud);

    upstream.embedded_comments = 1;
    upstream.embedded_worklogs = 1;
    upstream.forbidden = vec!["/comment".into(), "/worklog".into()];
    upstream.issue("WEB-2").worklogs.push(fake::FakeWorklog {
        id: 802,
        author: if cloud { "acc-ada".into() } else { "ada".into() },
        seconds: 3600,
        started: local("03-06T09:00"),
        comment: None,
    });

    let setup = connected(upstream).await;
    let Setup { app, admin, .. } = &setup;
    let job = again(admin, json!({})).await;

    assert_eq!(remote_updated(app, "WEB-2"), None, "WEB-2 did not come through whole: {job}");
    assert_eq!(bodies(app, "WEB-2"), vec!["Looks good on staging."], "{job}");
    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(app, "WEB-2"), &plain("local edit"))).unwrap();

    setup
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_did_not_come_through_whole_and_was_edited_here_is_made_whole_without_losing_the_edit() {
    let Setup { app, admin, fake, .. } = incomplete_and_edited_here(true).await;

    // Jira gives the rest now, and changed nothing else of the issue.
    fake.with(|upstream| upstream.forbidden.clear());

    let whole = again(&admin, json!({})).await;

    assert_eq!(counts(&whole), (0, 1, 1, 0, 0), "{whole}");
    assert_eq!(notes(&whole, "skipped"), vec![], "{whole}");
    assert_eq!(notes(&whole, "failed"), vec![], "{whole}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("local edit"), "edited here, and Jira left it alone: no field is touched: {whole}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{whole}");
    assert_eq!(count(&app, "SELECT count(*) FROM worklog w JOIN issue i ON i.id = w.issue_id WHERE i.key = 'WEB-2'"), 2, "{whole}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{whole}");
    assert!(waiting(&app).is_empty(), "{whole}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_did_not_come_through_whole_and_was_edited_here_is_made_whole_on_a_server() {
    let Setup { app, admin, fake, .. } = incomplete_and_edited_here(false).await;

    fake.with(|upstream| upstream.forbidden.clear());

    let whole = again(&admin, json!({})).await;

    assert_eq!(counts(&whole), (0, 1, 1, 0, 0), "{whole}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("local edit"), "{whole}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{whole}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{whole}");
    assert!(waiting(&app).is_empty(), "{whole}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_did_not_come_through_whole_and_was_edited_here_is_skipped_once_jira_changes_it_too() {
    let Setup { app, admin, fake, .. } = incomplete_and_edited_here(true).await;

    // Jira gives the rest now, but changed the issue as well.
    fake.with(|upstream| {
        upstream.forbidden.clear();
        upstream.issue("WEB-2").summary = "changed in Jira".into();
        upstream.issue("WEB-2").updated = local("03-27T10:00");
    });

    let job = again(&admin, json!({})).await;

    // As any issue edited here that Jira changed since: left as it is, and what it lacks stays missing.
    assert_eq!(notes(&job, "skipped"), vec![("WEB-2".to_string(), EDITED_HERE.to_string())], "{job}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("local edit"), "{job}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging."], "{job}");
    assert_eq!(remote_updated(&app, "WEB-2"), None, "{job}");
    assert_eq!(waiting(&app), vec![("WEB-2".to_string(), EDITED_HERE.to_string())], "{job}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-27T10:00").as_str()), "{job}");

    // With Jira set to win, everything of Jira's is applied, and the issue is whole.
    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(counts(&forced), (0, 1, 0, 0, 0), "{forced}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("changed in Jira"), "{forced}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{forced}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-27T10:00").as_str()), "{forced}");
    assert!(waiting(&app).is_empty(), "{forced}");
}

/// The issues the import did not get through, and so reads again on their own: key and reason.
fn waiting(app: &App) -> Vec<(String, String)> {
    app.read(|connection| {
        query_all(connection, "SELECT remote_key, reason FROM jira_pending ORDER BY remote_key", [], |row| Ok((row.get(0)?, row.get(1)?)))
    })
    .unwrap()
}

/// The requests an import made to Jira on their own for one issue: `GET …/issue/KEY`.
fn reads_of(requests: &[String], key: &str) -> usize {
    requests.iter().filter(|request| request.starts_with("GET ") && request.contains(&format!("/issue/{key}?"))).count()
}

// ---------- a file never moves the mark ----------

/// Imports a CSV export of WEB into the project, the way the import page does.
async fn from_file(admin: &Client, name: &str, content: &str) -> Value {
    let (status, upload) = admin.upload("/jira/csv", name, content).await;

    assert_eq!(status, axum::http::StatusCode::OK, "{upload}");

    let job = admin
        .finished(&admin.post(&format!("/jira/csv/{}/import", upload["uploadId"].as_i64().unwrap()), json!({ "projectKey": "WEB" })).await)
        .await;

    assert_eq!(job["state"], "done", "{job}");

    job
}

const FILE: &str = "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-10,From the file,Story,Open,2024-03-25 09:00,25/Mar/24 10:00 AM\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_csv_import_never_moves_the_mark() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()));

    // Made here after the import: the file has an unrelated issue under the same key.
    let made = app
        .write(admin.user.actor(), |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".into(), fields: plain("LOCAL issue") })
        })
        .unwrap();

    // Numbered before TEAM-85, with the next of Jira's numbers.
    assert_eq!(common::numbered_the_old_way(&app, made, 10), "WEB-10");

    // Jira changes an issue after the mark, before anybody imports again.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "changed in Jira on the 22nd".into();
        upstream.issue("WEB-2").updated = local("03-22T10:00");
    });

    // The file, exported on the 25th, is imported. Its row collides with the local issue.
    let job = from_file(&admin, "export.csv", FILE).await;

    assert_eq!(counts(&job), (0, 0, 0, 1, 0), "{job}");
    assert_eq!(summary(&app, "WEB-10").as_deref(), Some("LOCAL issue"), "{job}");
    // The mark is Jira's to move: what a file says about other issues says nothing of what Jira
    // changed, and nothing is left for Jira to read again because of it.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()), "{job}");
    assert!(waiting(&app).is_empty(), "{job}");

    // So the next import from Jira still finds the change of the 22nd.
    let next = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("changed in Jira on the 22nd"), "{next}");
    assert_eq!(counts(&next), (0, 1, 1, 0, 0), "{next}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-22T10:00").as_str()), "{next}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_imported_from_a_file_gets_a_whole_first_import_from_jira() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    // The project comes from a file first, with numbers up to WEB-9.
    from_file(&admin, "first.csv", "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-1,Checkout,Story,In Progress,2024-02-20 09:00,04/Mar/24 10:00 AM\nWEB-2,Cart,Story,Done,2024-02-21 09:00,08/Mar/24 12:00 PM\nWEB-9,Account,Epic,Open,2024-03-03 09:00,03/Mar/24 09:00 AM\n").await;
    assert_eq!(cursor(&app), None, "nothing of Jira was read yet");

    let made = app
        .write(admin.user.actor(), |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".into(), fields: plain("LOCAL issue") })
        })
        .unwrap();

    // Numbered before TEAM-85, with the next of Jira's numbers.
    assert_eq!(common::numbered_the_old_way(&app, made, 10), "WEB-10");

    // A newer file has a row for that key too: it collides, as in the other test.
    let job = from_file(&admin, "second.csv", FILE).await;

    assert_eq!(counts(&job), (0, 0, 0, 1, 0), "{job}");
    assert_eq!(cursor(&app), None, "a file cannot set the mark, also not through a row it skips: {job}");
    assert!(waiting(&app).is_empty(), "{job}");
    // The times of a file come without their zone: the version kept of it says none.
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some("2024-03-08T12:00:00.000"), "{job}");

    // The first import from Jira reads the whole project: its history is nowhere yet. Jira dates
    // WEB-2's change an hour earlier by the clock than the file does: that is no stale answer
    // next to a file's version, and Jira's is kept.
    fake.take_requests();
    let whole = again(&admin, json!({})).await;
    let requests = fake.take_requests();

    assert!(requests.iter().any(|request| request.contains("/search") && request.contains("project%20%3D%20%22WEB%22%20ORDER%20BY")), "{requests:?}");
    assert!(!requests.iter().any(|request| request.contains("updated%20%3E%3D")), "{requests:?}");
    assert_eq!(counts(&whole), (4, 3, 0, 0, 0), "{whole}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{whole}");
    assert_eq!(summary(&app, "WEB-10").as_deref(), Some("LOCAL issue"), "{whole}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()), "{whole}");
    assert!(!requests.iter().any(|request| request.contains("/issue/WEB-")), "nothing of the file's is read again: {requests:?}");
}

// ---------- 3. the zone of the account, and the index of the search ----------

/// A Jira timestamp `minutes` from now, in UTC.
fn around_now(minutes: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::minutes(minutes)).format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string()
}

/// A moment as Jira writes one (`…+0000`) or with the colon the standard wants (`…+00:00`, `…Z`).
fn instant(text: &str) -> chrono::DateTime<chrono::Utc> {
    let offset = &text[text.len() - 5..];
    let standard = offset.starts_with(['+', '-']) && offset[1..].bytes().all(|digit| digit.is_ascii_digit());
    let text = if standard { format!("{}:{}", &text[..text.len() - 2], &text[text.len() - 2..]) } else { text.to_string() };

    chrono::DateTime::parse_from_rfc3339(&text).unwrap().with_timezone(&chrono::Utc)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_incremental_import_asks_by_absolute_date_for_the_quarter_of_an_hour_before_the_mark() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // Jira's own text of the mark, offset and all.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()));
    fake.take_requests();

    let job = again(&admin, json!({})).await;
    let queries = searches(&fake.take_requests());

    // One absolute date, made once before the first page is asked for and sent with them all:
    // a quarter of an hour before the mark, on the minute, in the zone of the account. No clock
    // of ours and no clock of Jira's takes part in it.
    assert!(!queries.is_empty(), "the fake was searched");
    assert_eq!(queries[0], "project = \"WEB\" AND updated >= \"2024-03-20 11:45\" ORDER BY key ASC", "{queries:?}");
    assert!(queries.iter().all(|query| query == &queries[0]), "{queries:?}");
    assert_eq!(counts(&job), (0, 0, 1, 0, 0), "{job}");
}

/// The project was imported while the account's zone was Warsaw. It changes to `zone`, and an
/// issue changes an hour after the mark (11:00 UTC).
async fn the_mark_is_read_in_the_zone_the_account_has_now(zone: &str, minute: &str) {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()), "noon on the 20th, Warsaw time");

    fake.with(|upstream| {
        upstream.time_zone = zone.to_string();
        upstream.issue("WEB-9").summary = "changed an hour after the mark".into();
        upstream.issue("WEB-9").updated = local("03-20T13:00");
    });
    fake.take_requests();

    let job = again(&admin, json!({})).await;

    // The mark is an instant. Jira reads a date in the zone the account has now, so that is
    // the zone it is written in: never the offset Jira wrote the mark with, from another zone.
    assert_eq!(searches(&fake.take_requests()), vec![format!("project = \"WEB\" AND updated >= \"{minute}\" ORDER BY key ASC")], "{job}");
    assert_eq!(summary(&app, "WEB-9").as_deref(), Some("changed an hour after the mark"), "{job}");
    assert_eq!(counts(&job), (0, 1, 1, 0, 0), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mark_written_in_one_zone_is_read_right_after_the_account_moved_ahead_of_it() {
    // Warsaw is an hour ahead of UTC; Tokyo nine.
    the_mark_is_read_in_the_zone_the_account_has_now("Asia/Tokyo", "2024-03-20 19:45").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mark_written_in_one_zone_is_read_right_after_the_account_moved_behind_it() {
    // Chicago is five hours behind UTC on that day. Read there as if it were still Warsaw's
    // offset, the window would start almost five hours after the mark, and lose them.
    the_mark_is_read_in_the_zone_the_account_has_now("America/Chicago", "2024-03-20 05:45").await;
}

async fn without_a_usable_zone_the_mark_is_read_with_its_own_offset(zone: &str) {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // Jira says nothing usable of the account's zone (older Servers do not), and an issue
    // changes ten minutes after the mark.
    fake.with(|upstream| {
        upstream.time_zone = zone.to_string();
        upstream.issue("WEB-9").summary = "changed ten minutes after the mark".into();
        upstream.issue("WEB-9").updated = local("03-20T12:10");
    });
    fake.take_requests();

    let job = again(&admin, json!({})).await;

    // The mark carries the offset Jira wrote it with, the account's zone as far as Jira told: it
    // is used, and an hour more is read, for Jira reads the date in the account's zone all the
    // same and the clocks may have changed since (see the capped mark below).
    assert_eq!(searches(&fake.take_requests()), vec!["project = \"WEB\" AND updated >= \"2024-03-20 10:45\" ORDER BY key ASC".to_string()], "{job}");
    assert_eq!(summary(&app, "WEB-9").as_deref(), Some("changed ten minutes after the mark"), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_zone_from_jira_the_mark_is_read_with_its_own_offset() {
    without_a_usable_zone_the_mark_is_read_with_its_own_offset("").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_a_zone_jira_cannot_name_the_mark_is_read_with_its_own_offset() {
    without_a_usable_zone_the_mark_is_read_with_its_own_offset("GMT+01:00").await;
}

/// The account is six hours behind UTC, and Jira cannot use a zone for it: it writes its
/// timestamps with Chicago's offset and reads a date of a query there.
const CHICAGO: i32 = -6 * 3600;

/// An instant as Jira writes one for an account in Chicago.
fn chicago(at: chrono::DateTime<chrono::Utc>) -> String {
    at.with_timezone(&chrono::FixedOffset::east_opt(CHICAGO).unwrap()).format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string()
}

/// Without a zone Jira can use, the offset it wrote the mark with stands in for it. A mark that
/// is capped at the start of the run must get that offset too, not UTC's: Jira reads the next
/// query's date in the account's zone, six hours from it.
async fn a_capped_mark_is_still_read_from_before_it_without_a_usable_zone(cloud: bool, zone: &str) {
    let mut upstream = small(cloud);

    upstream.time_zone = zone.to_string();
    upstream.no_zone_offset_seconds = CHICAGO as i64;
    // The newest issue, as Jira writes it for that account.
    upstream.issue("WEB-8").updated = chicago(local_instant("03-20T12:00"));

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    assert_eq!(cursor(&app).as_deref(), Some("2024-03-20T05:00:00.000-0600"), "Jira's own text of the newest change, Chicago's offset");

    // An issue is dated after the start of the run (Jira's clock is ahead, or it changed while the
    // run lasts): the mark is capped there. Written as Jira writes for that account.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "dated after the start of the run".into();
        upstream.issue("WEB-2").updated = chicago(chrono::Utc::now() + chrono::Duration::minutes(20));
    });

    let before = chrono::Utc::now();
    let capped = again(&admin, json!({})).await;
    let started = instant(&cursor(&app).unwrap());

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("dated after the start of the run"), "{capped}");
    assert_eq!(cursor(&app).unwrap(), chicago(started), "the cap, in the offset of the text it takes the place of: {capped}");
    assert!(started >= before && started <= chrono::Utc::now(), "the cap is the start of the run: {started}");

    // A change made an hour after the start of the run must be read by the next import.
    fake.with(|upstream| {
        upstream.issue("WEB-9").summary = "changed an hour after the start of the run".into();
        upstream.issue("WEB-9").updated = chicago(started + chrono::Duration::hours(1));
    });
    fake.take_requests();

    let next = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-9").as_deref(), Some("changed an hour after the start of the run"), "{next}");
    // The window starts an hour and a quarter before the cap, written in the cap's own offset.
    let window = (started - chrono::Duration::minutes(75))
        .with_timezone(&chrono::FixedOffset::east_opt(CHICAGO).unwrap())
        .format("%Y-%m-%d %H:%M")
        .to_string();
    let queries = searches(&fake.take_requests());
    let expected = format!("project = \"WEB\" AND updated >= \"{window}\" ORDER BY key ASC");

    assert!(!queries.is_empty(), "{queries:?}");
    assert!(queries.iter().all(|query| query == &expected), "{queries:?}");
    assert_eq!(counts(&next), (0, 1, 1, 0, 0), "{next}");
}

/// The instant `local` writes.
fn local_instant(day_and_time: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_str(&local(day_and_time), "%Y-%m-%dT%H:%M:%S%.f%z").unwrap().with_timezone(&chrono::Utc)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capped_mark_is_still_read_from_before_it_without_a_zone_from_jira() {
    a_capped_mark_is_still_read_from_before_it_without_a_usable_zone(false, "").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capped_mark_is_still_read_from_before_it_with_a_zone_jira_cannot_name() {
    a_capped_mark_is_still_read_from_before_it_without_a_usable_zone(true, "Mars/Olympus").await;
}

/// The newest issue carries `mark`; an import follows; then the issues that changed at `found`
/// must be read, and the one that changed at `before` must not.
async fn across_a_change_of_the_clocks(mark: &str, asked_for: &str, found: [&str; 2], before: &str) {
    let mut upstream = small(true);

    upstream.issue("WEB-8").updated = mark.to_string();

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    assert_eq!(cursor(&app).as_deref(), Some(mark), "the newest issue set the mark");

    for (key, when) in [("WEB-2", found[0]), ("WEB-3", found[1]), ("WEB-7", before)] {
        fake.with(|upstream| {
            upstream.issue(key).summary = format!("changed at {when}").into();
            upstream.issue(key).updated = when.to_string();
        });
    }

    fake.take_requests();
    let job = again(&admin, json!({})).await;

    assert_eq!(searches(&fake.take_requests()), vec![format!("project = \"WEB\" AND updated >= \"{asked_for}\" ORDER BY key ASC")], "{job}");

    for (key, when) in [("WEB-2", found[0]), ("WEB-3", found[1])] {
        assert_eq!(summary(&app, key).as_deref(), Some(format!("changed at {when}").as_str()), "found: {job}");
    }

    assert_eq!(summary(&app, "WEB-7").as_deref(), Some("Refunds"), "changed before the quarter of an hour: {job}");
    assert_eq!(counts(&job), (0, 2, 1, 0, 0), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_quarter_of_an_hour_before_a_mark_right_after_the_clocks_spring_forward_starts_before_the_jump() {
    // Warsaw, 31 March 2024: 02:00 becomes 03:00. The mark is 02:50 summer time (00:50 UTC); a
    // quarter of an hour before it is 01:35 winter time, which exists. Worked out on the local
    // times it would be 02:35, which does not: read as after the jump, the window would start
    // 45 minutes after the mark.
    across_a_change_of_the_clocks(
        "2024-03-31T02:50:00.000+0200",
        "2024-03-31 01:35",
        ["2024-03-31T02:55:00.000+0200", "2024-03-31T01:40:00.000+0100"],
        "2024-03-31T01:30:00.000+0100",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_quarter_of_an_hour_before_a_mark_inside_an_hour_that_exists_twice_starts_before_that_hour() {
    // Warsaw, 27 October 2024: 03:00 summer time becomes 02:00 winter time. The mark is the
    // first 02:30 (00:30 UTC); a quarter of an hour before it is 02:15, which exists twice: at
    // 00:15 UTC and at 01:15 UTC. Were Jira to take the later one, the window would start 45
    // minutes after the mark, and the change made at the first 02:20 (00:20 UTC) would be lost.
    // So the import asks for the last minute that exists once, 01:59: the window is then longer
    // than a quarter of an hour, and the change at 01:50 summer time (23:50 UTC) is read too.
    across_a_change_of_the_clocks(
        "2024-10-27T02:30:00.000+0200",
        "2024-10-27 01:59",
        ["2024-10-27T02:20:00.000+0200", "2024-10-27T02:35:00.000+0100"],
        "2024-10-27T01:30:00.000+0200",
    )
    .await;
}

/// Six issues change in the six days after the mark, and one fourteen minutes before it: just
/// inside the quarter of an hour an import reads again. Pages of two.
fn changes_around_the_mark(fake: &common::fake::Fake) {
    fake.with(|upstream| {
        upstream.page_size = 2;
        upstream.issue("WEB-3").summary = "just inside the quarter of an hour".into();
        upstream.issue("WEB-3").updated = local("03-20T11:46");

        for step in 0..6 {
            upstream.issues.push(remote_issue(&format!("WEB-2{step}"), "changed after the mark", &format!("03-2{step}T13:00")));
        }
    });
}

async fn the_window_of_a_search_does_not_move_while_the_import_pages(cloud: bool) {
    let Setup { app, admin, fake, .. } = connected(small(cloud)).await;

    again(&admin, json!({})).await;
    changes_around_the_mark(&fake);

    // Jira's clock runs on while this import pages: three minutes a page, as in a run that takes long.
    fake.with(|upstream| {
        upstream.searches = 0;
        upstream.clock_step = chrono::Duration::minutes(3);
    });

    let job = again(&admin, json!({})).await;

    // The window is fixed before the first page. Were it worked out anew for each page, from
    // Jira's clock, the issue just inside it would drop out after the first page, every later
    // one would move up a place, and the second page would skip the first of those: lost behind
    // the mark for good.
    assert_eq!(summary(&app, "WEB-3").as_deref(), Some("just inside the quarter of an hour"), "{job}");

    for step in 0..6 {
        assert_eq!(summary(&app, &format!("WEB-2{step}")).as_deref(), Some("changed after the mark"), "{job}");
    }

    assert_eq!(counts(&job), (6, 1, 1, 0, 0), "{job}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-25T13:00").as_str()), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_of_a_search_does_not_move_while_the_import_pages_cloud() {
    the_window_of_a_search_does_not_move_while_the_import_pages(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_of_a_search_does_not_move_while_the_import_pages_server() {
    the_window_of_a_search_does_not_move_while_the_import_pages(false).await;
}

async fn a_clock_of_jiras_ahead_of_ours_loses_nothing(cloud: bool) {
    let Setup { app, admin, fake, .. } = connected(small(cloud)).await;

    again(&admin, json!({})).await;

    // Jira's clock is half an hour ahead of this machine's (an on-premise server that was never
    // synchronised), and an issue changes ten minutes after the mark. Worked out from "now" on
    // one clock and read on the other, the window would start fifteen minutes after the mark.
    fake.with(|upstream| {
        upstream.clock_ahead = chrono::Duration::minutes(30);
        upstream.issue("WEB-9").summary = "changed ten minutes after the mark".into();
        upstream.issue("WEB-9").updated = local("03-20T12:10");
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-9").as_deref(), Some("changed ten minutes after the mark"), "{job}");
    assert_eq!(counts(&job), (0, 1, 1, 0, 0), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_of_jiras_ahead_of_ours_loses_nothing_cloud() {
    a_clock_of_jiras_ahead_of_ours_loses_nothing(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_of_jiras_ahead_of_ours_loses_nothing_server() {
    a_clock_of_jiras_ahead_of_ours_loses_nothing(false).await;
}

async fn a_change_made_while_the_import_runs_is_not_left_behind_the_mark(cloud: bool, server_time: bool) {
    let mut upstream = small(cloud);

    // Pages of two, so that the search takes more than one request.
    upstream.page_size = 2;
    upstream.issues.push(remote_issue("WEB-20", "not changed yet", "03-19T10:00"));

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;

    // All of it dated from now on: three issues changed before the run, and one dated twenty
    // minutes ahead (Jira's clock, or a change made while the run lasts). WEB-20 changes while
    // the search is past its page, and is not in the index for this run.
    fake.with(|upstream| {
        // Without the server saying what time it has, the start of the run is taken from this machine's clock.
        upstream.server_time = server_time;

        for (key, when) in [("WEB-3", -180), ("WEB-5", -120), ("WEB-7", -120), ("WEB-8", 20)] {
            upstream.issue(key).summary = format!("changed at {when}");
            upstream.issue(key).updated = around_now(when);
        }

        upstream.changed_mid_run = vec![("WEB-20".to_string(), "changed while the import ran".to_string(), 1)];
    });

    let before = chrono::Utc::now();

    let job = again(&admin, json!({})).await;

    assert_eq!(counts(&job), (0, 4, 0, 0, 0), "{job}");
    assert_eq!(summary(&app, "WEB-20").as_deref(), Some("not changed yet"), "not in the search index for this run: {job}");

    // The mark does not pass the start of the run. Newest change or not, an issue dated after
    // that may have changed too late for the search to see it: it has to stay inside the next window.
    let mark = instant(&cursor(&app).unwrap());

    assert!(mark < before + chrono::Duration::minutes(5), "the mark is {} minutes ahead of the run", (mark - before).num_minutes());

    // Indexed by now: the next import finds it.
    fake.with(|upstream| upstream.unindexed.clear());

    let next = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-20").as_deref(), Some("changed while the import ran"), "{next}");
    assert_eq!(counts(&next), (0, 1, 1, 0, 0), "{next}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_the_import_runs_is_not_left_behind_the_mark_cloud() {
    a_change_made_while_the_import_runs_is_not_left_behind_the_mark(true, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_the_import_runs_is_not_left_behind_the_mark_server() {
    a_change_made_while_the_import_runs_is_not_left_behind_the_mark(false, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_the_import_runs_is_not_left_behind_the_mark_when_jira_does_not_say_what_time_it_has() {
    // The earlier of this machine's clock and the newest change read is the limit then.
    a_change_made_while_the_import_runs_is_not_left_behind_the_mark(true, false).await;
}

/// Jira's clock is half an hour behind this machine's. WEB-3 changes again four minutes into the
/// run by Jira's clock, after its page was read; WEB-8 changes twenty minutes in, and is read.
async fn a_clock_of_jiras_behind_ours_loses_nothing(cloud: bool) {
    let mut upstream = small(cloud);

    // Pages of two: WEB-3 is on the first, WEB-8 on the second.
    upstream.page_size = 2;

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;

    // All dated by Jira's clock: three issues changed before the run, one twenty minutes into it.
    fake.with(|upstream| {
        upstream.clock_ahead = chrono::Duration::minutes(-30);

        for (key, when) in [("WEB-3", -200), ("WEB-5", -200), ("WEB-7", -200), ("WEB-8", 20)] {
            upstream.issue(key).summary = format!("changed at {when}");
            upstream.issue(key).updated = around_now(when - 30);
        }
    });

    let before = chrono::Utc::now();
    let job = again(&admin, json!({})).await;

    assert_eq!(counts(&job), (0, 4, 0, 0, 0), "{job}");
    assert_eq!(summary(&app, "WEB-3").as_deref(), Some("changed at -200"), "{job}");

    // The mark is the start of the run by Jira's clock. By this machine's, half an hour ahead,
    // the issue dated twenty minutes into the run would not be capped, and the mark would be
    // its time: twenty minutes past the start.
    let mark = instant(&cursor(&app).unwrap());
    let after = chrono::Utc::now();

    assert!(
        mark >= before - chrono::Duration::minutes(30) && mark <= after - chrono::Duration::minutes(30),
        "the mark is {mark}, the run began at {before}"
    );

    // WEB-3 changed again four minutes into the run, after its page was read: this run could not see it.
    fake.with(|upstream| {
        upstream.issue("WEB-3").summary = "changed while the import ran".into();
        upstream.issue("WEB-3").updated = (mark + chrono::Duration::minutes(4)).format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string();
    });

    // The next import finds it.
    let next = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-3").as_deref(), Some("changed while the import ran"), "{next}");
    assert_eq!(counts(&next), (0, 1, 1, 0, 0), "{next}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_of_jiras_behind_ours_loses_nothing_cloud() {
    a_clock_of_jiras_behind_ours_loses_nothing(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_of_jiras_behind_ours_loses_nothing_server() {
    a_clock_of_jiras_behind_ours_loses_nothing(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_the_search_index_shows_late_is_still_found() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    // WEB-2 changes and is found at once. WEB-9 changed two minutes before that, but the search
    // index does not know yet.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "visible at once".into();
        upstream.issue("WEB-2").updated = local("03-28T11:00");
        upstream.issue("WEB-9").summary = "indexed late".into();
        upstream.issue("WEB-9").updated = local("03-28T10:58");
        upstream.unindexed = vec!["WEB-9".to_string()];
    });

    again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("visible at once"));
    assert_eq!(summary(&app, "WEB-9").as_deref(), Some("Account"), "not in the index, not in the result");

    // Indexed by now: the next import reads a quarter of an hour past the mark, and finds it.
    fake.with(|upstream| upstream.unindexed.clear());

    let job = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-9").as_deref(), Some("indexed late"));
    // WEB-2, changed in the run before, is in that quarter of an hour too.
    assert_eq!(counts(&job), (0, 1, 1, 0, 0), "{job}");
}

// ---------- 4. what Jira would not give all of ----------

const REFUSED: &str = "Jira refused access; the token's account may not be allowed to see this";

/// What the import notes of an issue, as `{key}: {text}`.
fn said_of(job: &Value, key: &str) -> Vec<String> {
    said(job).iter().filter(|line| line.starts_with(&format!("{key}: "))).map(|line| line[key.len() + 2..].to_string()).collect()
}

/// The instant `local` writes, as the import stores it: in UTC.
fn utc(day_and_time: &str) -> String {
    chrono::DateTime::parse_from_str(&local(day_and_time), "%Y-%m-%dT%H:%M:%S%.f%z")
        .unwrap()
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

async fn comments_and_work_logs_that_did_not_all_come_through_are_completed_by_a_later_import(cloud: bool) {
    let mut upstream = small(cloud);

    // The search result carries one comment and one work log of WEB-2, which has two of each,
    // and Jira will not give the rest.
    upstream.embedded_comments = 1;
    upstream.embedded_worklogs = 1;
    upstream.forbidden = vec!["/comment".into(), "/worklog".into()];
    upstream.issue("WEB-2").worklogs.push(fake::FakeWorklog {
        id: 802,
        author: if cloud { "acc-ada".into() } else { "ada".into() },
        seconds: 3600,
        started: local("03-06T09:00"),
        comment: None,
    });

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    let job = again(&admin, json!({})).await;

    // What did come through is stored, and the report says what did not. WEB-5's one comment
    // does not fill a page of Jira's (20), so nothing is asked of it: it is imported whole.
    assert_eq!(counts(&job), (7, 0, 0, 0, 0), "{job}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging."]);
    assert_eq!(bodies(&app, "WEB-5"), vec!["Rounds half down instead of half up."]);
    assert_eq!(
        said_of(&job, "WEB-2"),
        vec![format!("only the first 1 comments came through: {REFUSED}"), format!("only the first 1 work logs came through: {REFUSED}")],
        "{job}"
    );
    assert!(said_of(&job, "WEB-5").is_empty(), "{job}");

    // WEB-2 counts as not fully imported: it is kept apart, for the next import to read again
    // on its own. The mark is not held by it: it is where the newest change puts it.
    assert_eq!(remote_updated(&app, "WEB-2"), None, "WEB-2 is not fully imported");
    assert_eq!(remote_updated(&app, "WEB-5").as_deref(), Some(utc("03-18T09:30").as_str()), "WEB-5 is fully imported: {job}");
    assert_eq!(remote_updated(&app, "WEB-7").as_deref(), Some("2024-03-02T08:00:00.000Z"), "an issue Jira gave whole is imported");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()), "{job}");
    assert_eq!(waiting(&app), vec![("WEB-2".to_string(), LACKING.to_string())], "{job}");

    fake.with(|upstream| upstream.forbidden.clear());
    fake.take_requests();

    let completed = again(&admin, json!({})).await;

    // It did not change in Jira since, so the search does not bring it: it is read on its own.
    assert_eq!(reads_of(&fake.take_requests(), "WEB-2"), 1, "{completed}");
    assert_eq!(counts(&completed), (0, 1, 1, 0, 0), "{completed}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."]);
    assert_eq!(count(&app, "SELECT count(*) FROM worklog w JOIN issue i ON i.id = w.issue_id WHERE i.key = 'WEB-2'"), 2);
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()));
    assert_eq!(remote_updated(&app, "WEB-5").as_deref(), Some(utc("03-18T09:30").as_str()));
    assert!(said(&completed).is_empty(), "{completed}");
    assert!(waiting(&app).is_empty(), "{completed}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()), "{completed}");

    // Nothing is left to see again.
    let after = again(&admin, json!({})).await;

    assert_eq!(notes(&after, "failed"), vec![], "{after}");
    assert_eq!(reads_of(&fake.take_requests(), "WEB-2"), 0, "{after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_and_work_logs_that_did_not_all_come_through_are_completed_later_cloud() {
    comments_and_work_logs_that_did_not_all_come_through_are_completed_by_a_later_import(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_and_work_logs_that_did_not_all_come_through_are_completed_later_server() {
    comments_and_work_logs_that_did_not_all_come_through_are_completed_by_a_later_import(false).await;
}

/// A change from one status to another, as the fake writes ids: 10000 plus the position in the
/// project's list of statuses.
fn status_change(id: i64, at: &str, from: &str, to: &str) -> fake::FakeHistory {
    let id_of = |name: &str| (10000 + ["Done", "In Progress", "Open", "In Review"].iter().position(|known| *known == name).unwrap()).to_string();

    fake::FakeHistory {
        id,
        author: "acc-ada".into(),
        created: local(at),
        items: vec![("status".to_string(), Some(id_of(from)), Some(from.to_string()), Some(id_of(to)), Some(to.to_string()))],
    }
}

/// `count` status changes on even hours, between Open and In Progress.
fn flip_flops(count: i64) -> Vec<fake::FakeHistory> {
    (1..=count)
        .map(|step| {
            let day = 1 + (step - 1) / 12;
            let hour = ((step - 1) % 12) * 2;

            status_change(
                1000 + step,
                &format!("03-{day:02}T{hour:02}:00"),
                if step % 2 == 1 { "Open" } else { "In Progress" },
                if step % 2 == 1 { "In Progress" } else { "Open" },
            )
        })
        .collect()
}

fn steps(app: &App, key: &str) -> Vec<(String, String)> {
    app.read(|connection| {
        query_all(
            connection,
            "SELECT coalesce(c.old_value, '') || '>' || coalesce(c.new_value, ''), c.created_at FROM change c JOIN issue i ON i.id = c.issue_id WHERE i.key = ?1 ORDER BY c.id",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    })
    .unwrap()
}

/// How far the issue's written history goes: the last changelog id and instant written.
fn history_mark(app: &App, key: &str) -> (i64, String) {
    app.read(|connection| {
        Ok(connection.query_row(
            "SELECT j.last_history, j.history_through FROM jira_issue j JOIN issue i ON i.id = j.issue_id WHERE i.key = ?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_history_that_did_not_all_come_through_is_written_whole_by_a_later_import() {
    // A search result carries the newest 100 of the issue's 150 changes, and says so in the
    // only way it does (100 on the page); the changelog itself will not answer.
    let mut busy = remote_issue("WEB-20", "A hundred and fifty changes", "03-27T10:00");

    busy.history = flip_flops(150);
    busy.status = "Open".into();

    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    fake.with(|upstream| {
        upstream.issues.push(busy);
        upstream.forbidden = vec!["/changelog".into()];
    });

    let job = again(&admin, json!({})).await;

    // The issue is stored, but not as fully imported, and no step of a history that is not
    // whole is written: the oldest ones would never be written after it.
    assert_eq!(counts(&job), (1, 0, 1, 0, 0), "{job}");
    assert_eq!(summary(&app, "WEB-20").as_deref(), Some("A hundred and fifty changes"));
    assert_eq!(steps(&app, "WEB-20"), vec![]);
    assert_eq!(history_mark(&app, "WEB-20"), (0, String::new()));
    assert_eq!(remote_updated(&app, "WEB-20"), None);
    assert_eq!(said_of(&job, "WEB-20"), vec![format!("its history is incomplete: {REFUSED}")]);
    assert_eq!(cursor(&app).as_deref(), Some(local("03-27T10:00").as_str()));

    fake.with(|upstream| upstream.forbidden.clear());

    let completed = again(&admin, json!({})).await;

    let written = steps(&app, "WEB-20");

    assert_eq!(written.len(), 150, "every change, once");
    assert_eq!(written[0], ("Open>In Progress".to_string(), utc("03-01T00:00")));
    assert_eq!(written[149], ("In Progress>Open".to_string(), utc("03-13T10:00")));
    assert_eq!(history_mark(&app, "WEB-20"), (1150, utc("03-13T10:00")));
    assert_eq!(remote_updated(&app, "WEB-20").as_deref(), Some("2024-03-27T09:00:00.000Z"));
    assert_eq!(notes(&completed, "failed"), vec![], "{completed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_incomplete_history_leaves_the_count_of_what_was_written_as_it_was() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    // Imported whole first: 100 changes, all of them in the search result.
    let mut busy = remote_issue("WEB-20", "A busy issue", "03-21T10:00");

    busy.history = flip_flops(100);
    busy.status = "Open".into();
    again(&admin, json!({})).await;
    fake.with(|upstream| upstream.issues.push(busy));
    assert_eq!(counts(&again(&admin, json!({})).await), (1, 0, 1, 0, 0));
    assert_eq!(history_mark(&app, "WEB-20"), (1100, utc("03-09T06:00")));

    // Sixty more changes, then; the search result carries the newest 100, and the changelog
    // will not answer.
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-20");

        issue.history = flip_flops(160);
        issue.updated = local("03-22T10:00");
        upstream.forbidden = vec!["/changelog".into()];
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(steps(&app, "WEB-20").len(), 100, "nothing of a history that is not whole: {job}");
    assert_eq!(history_mark(&app, "WEB-20"), (1100, utc("03-09T06:00")));
    assert_eq!(remote_updated(&app, "WEB-20"), None);
    assert_eq!(cursor(&app).as_deref(), Some(local("03-22T10:00").as_str()));

    fake.with(|upstream| upstream.forbidden.clear());
    again(&admin, json!({})).await;

    assert_eq!(steps(&app, "WEB-20").len(), 160, "the rest, once");
    assert_eq!(history_mark(&app, "WEB-20"), (1160, utc("03-14T06:00")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_got_only_part_of_itself_stays_so_when_a_later_issue_cannot_be_stored() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    // The database refuses WEB-9, as any failure on its way in would. Its child WEB-8 waits for it.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch(
            "CREATE TRIGGER refuse_web9 BEFORE INSERT ON issue WHEN NEW.key = 'WEB-9'
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        )?;

        Ok(())
    })
    .unwrap();

    let first = again(&admin, json!({})).await;

    assert_eq!(notes(&first, "failed").len(), 1, "{first}");
    // Whole as Jira gave it, but its parent is not here: it is not passed for whole, and waits for the next import.
    assert_eq!(remote_updated(&app, "WEB-8"), None, "{first}");
    assert!(said(&first).iter().any(|line| line == "WEB-8: its parent WEB-9 was not imported"), "{first}");
    assert_eq!(
        waiting(&app),
        vec![("WEB-8".to_string(), "its parent is not here yet".to_string()), ("WEB-9".to_string(), notes(&first, "failed")[0].1.clone())],
        "{first}"
    );

    let written = steps(&app, "WEB-8");

    // WEB-8 changes, and comes with a history that is not whole. WEB-9, read after it, is
    // refused again.
    fake.with(|upstream| {
        let mut history = flip_flops(150);

        history.push(status_change(1201, "03-26T10:00", "In Progress", "Done"));
        let issue = upstream.issue("WEB-8");

        issue.history = history;
        issue.updated = local("03-26T10:00");
        upstream.forbidden = vec!["/changelog".into()];
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(notes(&job, "failed").len(), 1, "{job}");
    // Taking back what the failed one added does not take the one before it for whole.
    assert_eq!(remote_updated(&app, "WEB-8"), None, "{job}");
    assert_eq!(steps(&app, "WEB-8"), written, "nothing of a history that is not whole: {job}");
    // The mark is not held by the issues that did not come through: both are asked for again on their own.
    assert_eq!(cursor(&app).as_deref(), Some(local("03-26T10:00").as_str()), "{job}");
    // It waits now for what it lacks, and that is what is said of it; its parent is still not here.
    assert_eq!(
        waiting(&app),
        vec![("WEB-8".to_string(), "its history is missing".to_string()), ("WEB-9".to_string(), notes(&job, "failed")[0].1.clone())],
        "{job}"
    );

    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch("DROP TRIGGER refuse_web9")?;

        Ok(())
    })
    .unwrap();
    fake.with(|upstream| upstream.forbidden.clear());

    let whole = again(&admin, json!({})).await;

    assert_eq!(steps(&app, "WEB-8").len(), written.len() + 151, "{whole}");
    assert_eq!(remote_updated(&app, "WEB-8").as_deref(), Some("2024-03-26T09:00:00.000Z"), "{whole}");
    assert_eq!(
        count(&app, "SELECT count(*) FROM issue WHERE key = 'WEB-8' AND parent_id = (SELECT id FROM issue WHERE key = 'WEB-9')"),
        1,
        "under its parent at last: {whole}"
    );
    assert_eq!(cursor(&app).as_deref(), Some(local("03-26T10:00").as_str()), "{whole}");
}

// ---------- 5. lists a search result only starts ----------

fn comments(count: i64) -> Vec<fake::FakeComment> {
    (1..=count)
        .map(|step| fake::FakeComment {
            id: 9500 + step,
            author: "acc-ada".into(),
            body: fake::Text::plain(&format!("Comment {step}")),
            created: local("03-05T09:00"),
            updated: local("03-05T09:00"),
        })
        .collect()
}

fn worklogs(count: i64) -> Vec<fake::FakeWorklog> {
    (1..=count)
        .map(|step| fake::FakeWorklog { id: 9000 + step, author: "acc-ada".into(), seconds: 1800, started: local("03-05T09:00"), comment: None })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_page_of_comments_is_asked_for_however_many_jira_says_there_are() {
    // A search result shows a page of WEB-20's 25 comments and says there are 20: Atlassian
    // describes `total` as the number on the page. A full page is asked for, whatever it says.
    let mut upstream = small(true);

    upstream.embedded_comments = 20;
    upstream.no_totals = true;

    let mut chatty = remote_issue("WEB-20", "Twenty-five comments", "03-21T10:00");

    chatty.comments = comments(25);
    upstream.issues.push(chatty);

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    fake.take_requests();
    let job = again(&admin, json!({})).await;
    let requests = fake.take_requests();

    assert_eq!(count(&app, "SELECT count(*) FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = 'WEB-20'"), 25, "{job}");
    assert_eq!(job["report"]["comments"], 28);
    // Asked of the issue whose page is full, in pages of three from the first; not of WEB-2, whose two comments are all there are.
    assert!(requests.iter().any(|request| request.contains("/issue/WEB-20/comment?startAt=0")), "{requests:?}");
    assert!(!requests.iter().any(|request| request.contains("/issue/WEB-2/comment")), "{requests:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_changelog_is_whole_in_the_search_result_and_is_never_asked_for() {
    // Server and Data Center put the whole changelog into a search result, however long, and
    // say so: `maxResults` = `total` = the count. The fake's embedded lists of comments and work
    // logs are cut to one, so that WEB-5's one comment and WEB-2's one work log are described
    // the same way.
    let mut upstream = small(false);

    upstream.embedded_comments = 1;
    upstream.embedded_worklogs = 1;

    let mut busy = remote_issue("WEB-20", "A hundred and fifty changes", "03-27T10:00");

    busy.history = flip_flops(150);
    busy.status = "Open".into();
    upstream.issues.push(busy);

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    fake.take_requests();
    let job = again(&admin, json!({})).await;
    let requests = fake.take_requests();

    // All 150 changes arrive, and Jira is not asked for the changelog (Server has no such resource to ask).
    assert!(!requests.iter().any(|request| request.contains("/changelog")), "{requests:?}");
    assert_eq!(steps(&app, "WEB-20").len(), 150, "{job}");
    assert_eq!(history_mark(&app, "WEB-20"), (1150, utc("03-13T10:00")));
    assert_eq!(remote_updated(&app, "WEB-20").as_deref(), Some("2024-03-27T09:00:00.000Z"), "fully imported: {job}");
    assert!(said_of(&job, "WEB-20").is_empty(), "{job}");
    // WEB-2's two comments do not fit the page of one: asked. What fills the page the fake cuts,
    // and no page of Jira's, is not asked about: WEB-5's one comment, WEB-2's one work log.
    assert_eq!(requests.iter().filter(|request| request.contains("/issue/WEB-2/comment")).count(), 1, "{requests:?}");
    assert!(!requests.iter().any(|request| request.contains("/worklog")), "{requests:?}");
    assert!(!requests.iter().any(|request| request.contains("/issue/WEB-5/")), "{requests:?}");
    assert!(said_of(&job, "WEB-2").is_empty() && said_of(&job, "WEB-5").is_empty() && said_of(&job, "WEB-20").is_empty(), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_work_logs_or_changes_is_asked_for_however_many_jira_says_there_are() {
    // Jira Cloud's pages: 20 work logs and 100 changes, the newest first, each said to be all
    // there are.
    let mut upstream = small(true);

    upstream.no_totals = true;

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    fake.with(|upstream| {
        let mut late = remote_issue("WEB-20", "Long lists", "03-27T10:00");

        late.worklogs = worklogs(25);
        late.history = flip_flops(150);
        late.status = "Open".into();
        upstream.issues.push(late);
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(count(&app, "SELECT count(*) FROM worklog w JOIN issue i ON i.id = w.issue_id WHERE i.key = 'WEB-20'"), 25, "{job}");
    assert_eq!(steps(&app, "WEB-20").len(), 150, "the oldest fifty too: {job}");
    assert_eq!(history_mark(&app, "WEB-20"), (1150, utc("03-13T10:00")));
    // Nothing of it is left for a later import, so the issue is fully imported.
    assert_eq!(remote_updated(&app, "WEB-20").as_deref(), Some("2024-03-27T09:00:00.000Z"));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_max_results_jiras_own_page_counts_as_full() {
    let mut upstream = small(true);

    upstream.no_max_results = true;

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    // Exactly a page of comments and of work logs, and just under a page of changes.
    fake.with(|upstream| {
        let mut late = remote_issue("WEB-20", "Full pages", "03-27T10:00");

        late.comments = comments(20);
        late.worklogs = worklogs(20);
        late.history = flip_flops(99);
        late.status = "In Progress".into();
        upstream.issues.push(late);
    });

    fake.take_requests();
    again(&admin, json!({})).await;
    let requests = fake.take_requests();

    // Read in pages of three, from the first page.
    assert!(requests.iter().any(|request| request.contains("/issue/WEB-20/comment?startAt=0")), "{requests:?}");
    assert!(requests.iter().any(|request| request.contains("/issue/WEB-20/worklog?startAt=0")), "{requests:?}");
    assert!(!requests.iter().any(|request| request.contains("/issue/WEB-20/changelog")), "{requests:?}");
    assert_eq!(count(&app, "SELECT count(*) FROM worklog w JOIN issue i ON i.id = w.issue_id WHERE i.key = 'WEB-20'"), 20);
}

// ---------- 6. what Jira shows to some people only ----------

fn worklog_notes(app: &App, key: &str) -> Vec<String> {
    list(app, &format!("SELECT w.note FROM worklog w JOIN issue i ON i.id = w.issue_id WHERE i.key = '{key}' ORDER BY w.id"))
}

async fn comments_work_logs_and_issues_with_a_visibility_rule_are_imported_like_all_others(cloud: bool) {
    let mut upstream = small(cloud);

    // WEB-2's first comment is for a role only and its work log for a group; WEB-5's only
    // comment is one a service desk keeps from the customer; WEB-7 has a security level.
    upstream.restricted = vec![upstream.issue("WEB-2").comments[0].id];
    upstream.restricted_worklogs = vec![upstream.issue("WEB-2").worklogs[0].id];
    upstream.internal_comments = vec![upstream.issue("WEB-5").comments[0].id];
    upstream.overrides.insert("WEB-7".into(), json!({ "security": { "id": "1", "name": "Board only" } }));

    let Setup { app, admin, .. } = connected(upstream).await;

    let job = again(&admin, json!({})).await;

    // The account behind the token may read all of it, so all of it comes: seven issues, three
    // comments and the work log, each knowing what it came from.
    assert_eq!(counts(&job), (7, 0, 0, 0, 0), "{job}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{job}");
    assert_eq!(worklog_notes(&app, "WEB-2"), vec!["Cart endpoints"], "{job}");
    assert_eq!(bodies(&app, "WEB-5"), vec!["Rounds half down instead of half up."], "{job}");
    assert_eq!(summary(&app, "WEB-7").as_deref(), Some("Refunds"), "{job}");
    assert_eq!((job["report"]["comments"].as_i64(), job["report"]["worklogs"].as_i64()), (Some(3), Some(1)), "{job}");
    assert_eq!(count(&app, "SELECT count(*) FROM jira_item WHERE remote_id IN ('901', '801', '903')"), 3, "{job}");
    assert_eq!(cursor(&app).as_deref(), Some(local("03-20T12:00").as_str()), "{job}");

    // And it stays, import after import.
    assert_eq!(counts(&again(&admin, json!({ "full": true })).await), (0, 0, 7, 0, 0));
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."]);
    assert_eq!(worklog_notes(&app, "WEB-2"), vec!["Cart endpoints"]);
    assert_eq!(bodies(&app, "WEB-5"), vec!["Rounds half down instead of half up."]);
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_work_logs_and_issues_with_a_visibility_rule_are_imported_like_all_others_cloud() {
    comments_work_logs_and_issues_with_a_visibility_rule_are_imported_like_all_others(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_work_logs_and_issues_with_a_visibility_rule_are_imported_like_all_others_server() {
    comments_work_logs_and_issues_with_a_visibility_rule_are_imported_like_all_others(false).await;
}

// ---------- 7. comments edited here ----------

/// The first comment of an issue, by id.
fn first_comment(app: &App, key: &str) -> i64 {
    count(app, &format!("SELECT min(c.id) FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = '{key}'"))
}

/// What links a comment to Jira: which version of it was read (`-` for none), and the digest of
/// the body the import wrote (`-` for none).
fn comment_link(app: &App, local_id: i64) -> (String, String) {
    let link = text(
        app,
        &format!("SELECT coalesce(remote_updated, '-') || '|' || coalesce(body_digest, '-') FROM jira_item WHERE kind = 'comment' AND local_id = {local_id}"),
    )
    .unwrap_or_else(|| "-|-".to_string());
    let (seen, digest) = link.split_once('|').unwrap_or_default();

    (seen.to_string(), digest.to_string())
}

/// A comment is edited here while no import runs. It is dated a minute from now: of an edit made in
/// the very millisecond an import starts or finishes in, the import cannot say that it is not its own.
fn edit_between_imports(app: &App, admin: &Client, comment: i64, text: &str) {
    let at = (chrono::Utc::now() + chrono::Duration::minutes(1)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    app.write_at(admin.user.actor(), at, |tx| update_comment(tx, &admin.user, comment, text)).unwrap();
}

/// Zofia's comment on WEB-2 is edited here; then in Jira too.
async fn comment_edited_here_and_in_jira(app: &App, admin: &Client, fake: &common::fake::Fake, text: &str) -> i64 {
    let comment = first_comment(app, "WEB-2");

    app.write(admin.user.actor(), |tx| update_comment(tx, &admin.user, comment, "LOCAL edit of an imported comment")).unwrap();

    // Jira unchanged: a full import has nothing to do, and nothing to say.
    let job = admin.import(json!({ "projectKey": "WEB", "full": true })).await;

    assert_eq!(counts(&job), (0, 0, 7, 0, 0), "{job}");
    assert!(said(&job).iter().all(|line| !line.starts_with("WEB-2:")), "{job}");

    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.comments[0].body = fake::Text::plain(text);
        issue.comments[0].updated = local("03-28T10:00");
        issue.updated = local("03-28T10:00");
    });

    comment
}

async fn a_comment_edited_here_and_in_jira_keeps_the_text_here(cloud: bool) {
    let Setup { app, admin, fake, .. } = connected(small(cloud)).await;

    again(&admin, json!({})).await;

    let comment = comment_edited_here_and_in_jira(&app, &admin, &fake, "JIRA edit of the comment").await;
    let link = comment_link(&app, comment);

    assert_eq!(link.0, utc("03-05T15:30"), "the version of the comment the import read");
    assert_ne!(link.1, "-", "the import remembers the body it wrote");

    let job = again(&admin, json!({})).await;

    // The text here is kept, and the report says so; the rest of the issue is brought up to date.
    assert_eq!(bodies(&app, "WEB-2"), vec!["LOCAL edit of an imported comment", "Merged."], "{job}");
    assert!(said(&job).iter().any(|line| line == "WEB-2: 1 comment was edited here and in Jira; the text here was kept"), "{job}");
    assert!(!job.to_string().contains("JIRA edit of the comment"), "{job}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-28T10:00").as_str()));
    // What is known of Jira's comment is not moved on: Jira's edit is still to be dealt with.
    assert_eq!(comment_link(&app, comment), link);

    // It stays that way, import after import, until the administrator lets Jira win.
    assert_eq!(counts(&again(&admin, json!({ "full": true })).await), (0, 0, 7, 0, 0));
    assert_eq!(bodies(&app, "WEB-2"), vec!["LOCAL edit of an imported comment", "Merged."]);

    let forced = again(&admin, json!({ "full": true, "overwriteLocal": true })).await;

    assert_eq!(counts(&forced), (0, 1, 6, 0, 0), "{forced}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["JIRA edit of the comment", "Merged."]);
    assert!(said(&forced).iter().all(|line| !line.starts_with("WEB-2:")), "{forced}");
    assert_eq!(comment_link(&app, comment).0, utc("03-28T10:00"));

    // Settled: nothing is left to do or to say.
    let settled = again(&admin, json!({ "full": true })).await;

    assert_eq!(counts(&settled), (0, 0, 7, 0, 0), "{settled}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["JIRA edit of the comment", "Merged."]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_edited_here_and_in_jira_keeps_the_text_here_cloud() {
    a_comment_edited_here_and_in_jira_keeps_the_text_here(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_edited_here_and_in_jira_keeps_the_text_here_server() {
    a_comment_edited_here_and_in_jira_keeps_the_text_here(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_edited_in_jira_only_take_jiras_text_as_often_as_it_changes() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    let comment = first_comment(&app, "WEB-2");
    let (before, body) = (comment_link(&app, comment), "JIRA edit, the first");

    assert_ne!(before.1, "-", "the import remembers the body it wrote");

    // Edited in Jira: the text arrives, at Jira's time, so that it is not taken for an edit made here.
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.comments[0].body = fake::Text::plain(body);
        issue.comments[0].updated = local("03-28T10:00");
        issue.updated = local("03-28T10:00");
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(bodies(&app, "WEB-2"), vec!["JIRA edit, the first", "Merged."], "{job}");
    assert_eq!(text(&app, &format!("SELECT updated_at FROM comment WHERE id = {comment}")).as_deref(), Some(utc("03-28T10:00").as_str()));
    assert_eq!(comment_link(&app, comment).0, utc("03-28T10:00"));
    assert_ne!(comment_link(&app, comment).1, before.1, "the digest is of the body written now");
    assert!(said(&job).iter().all(|line| !line.starts_with("WEB-2:")), "{job}");

    // And a second time.
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.comments[0].body = fake::Text::plain("JIRA edit, the second");
        issue.comments[0].updated = local("03-29T10:00");
        issue.updated = local("03-29T10:00");
    });

    let again_job = again(&admin, json!({})).await;

    assert_eq!(bodies(&app, "WEB-2"), vec!["JIRA edit, the second", "Merged."], "{again_job}");
    assert!(said(&again_job).iter().all(|line| !line.starts_with("WEB-2:")), "{again_job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_of_an_import_that_remembered_no_body_is_told_by_its_time() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    // What an import left before it wrote digests.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute("UPDATE jira_item SET body_digest = NULL", [])?;
        Ok(())
    })
    .unwrap();

    let comment = first_comment(&app, "WEB-2");

    assert_eq!(comment_link(&app, comment).1, "-");

    // Edited in Jira: the text differs from what Jira sends now, but the comment was not touched
    // here since the import read it, so it is Jira's edit and it arrives.
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.comments[0].body = fake::Text::plain("JIRA edit");
        issue.comments[0].updated = local("03-28T10:00");
        issue.updated = local("03-28T10:00");
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(bodies(&app, "WEB-2"), vec!["JIRA edit", "Merged."], "{job}");
    assert_ne!(comment_link(&app, comment).1, "-", "and the import starts remembering");

    // One of those older comments, edited here and then in Jira, is told by both: the text
    // differs from Jira's and the comment was touched since the import read it.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute("UPDATE jira_item SET body_digest = NULL", [])?;
        Ok(())
    })
    .unwrap();
    edit_between_imports(&app, &admin, comment, "LOCAL edit of an imported comment");
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.comments[0].body = fake::Text::plain("JIRA edit, again");
        issue.comments[0].updated = local("03-29T10:00");
        issue.updated = local("03-29T10:00");
    });

    let both = again(&admin, json!({})).await;

    assert_eq!(bodies(&app, "WEB-2"), vec!["LOCAL edit of an imported comment", "Merged."], "{both}");
    assert!(said(&both).iter().any(|line| line == "WEB-2: 1 comment was edited here and in Jira; the text here was kept"), "{both}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_an_older_import_updated_is_not_taken_for_edited_here() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    let comment = first_comment(&app, "WEB-2");

    // What the older importer left of a comment Jira had edited: no digest, and the time of its
    // own run in the comment's place. The text is Jira's, as it was then.
    app.write(hub_app::Actor::system("test"), |tx| {
        let run: String = tx.query_row("SELECT created_at FROM jira_job ORDER BY id DESC LIMIT 1", [], |row| row.get(0))?;

        tx.execute("UPDATE comment SET updated_at = ?1 WHERE id = ?2", (run, comment))?;
        tx.execute("UPDATE jira_item SET body_digest = NULL WHERE kind = 'comment' AND local_id = ?1", [comment])?;

        Ok(())
    })
    .unwrap();

    assert_eq!(comment_link(&app, comment).1, "-");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."]);

    // Jira edits it again.
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.comments[0].body = fake::Text::plain("JIRA edit, the second one");
        issue.comments[0].updated = local("03-28T10:00");
        issue.updated = local("03-28T10:00");
    });

    let job = again(&admin, json!({})).await;

    // Nobody here touched it: Jira's text arrives, and nothing is said of an edit made here.
    assert_eq!(bodies(&app, "WEB-2"), vec!["JIRA edit, the second one", "Merged."], "{job}");
    assert!(said(&job).iter().all(|line| !line.contains("edited here")), "{job}");
    assert_eq!(comment_link(&app, comment).0, utc("03-28T10:00"));
    assert_ne!(comment_link(&app, comment).1, "-", "and the import starts remembering");
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_edited_here_are_said_together_once_per_issue() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // Both comments of WEB-2, and the one of WEB-5.
    for (key, position) in [("WEB-2", 0), ("WEB-2", 1), ("WEB-5", 0)] {
        let comment = count(
            &app,
            &format!("SELECT c.id FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = '{key}' ORDER BY c.id LIMIT 1 OFFSET {position}"),
        );

        app.write(admin.user.actor(), |tx| update_comment(tx, &admin.user, comment, "LOCAL edit")).unwrap();
    }

    fake.with(|upstream| {
        for key in ["WEB-2", "WEB-5"] {
            let issue = upstream.issue(key);

            for comment in &mut issue.comments {
                comment.body = fake::Text::plain("JIRA edit");
                comment.updated = local("03-28T10:00");
            }

            issue.updated = local("03-28T10:00");
        }
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(bodies(&app, "WEB-2"), vec!["LOCAL edit", "LOCAL edit"]);
    assert_eq!(bodies(&app, "WEB-5"), vec!["LOCAL edit"], "{job}");

    let mut lines: Vec<String> = said(&job).into_iter().filter(|line| line.starts_with("WEB-")).collect();

    lines.sort();

    assert_eq!(
        lines,
        vec![
            "WEB-2: 2 comments were edited here and in Jira; the texts here were kept".to_string(),
            "WEB-5: 1 comment was edited here and in Jira; the text here was kept".to_string()
        ]
    );
}

// ---------- 8. sprints planned here ----------

/// The team moved on here: Sprint 2 completed and Sprint 3 started, through the services
/// people use. In Jira Sprint 2 still runs and Sprint 3 is still planned.
async fn planned_here(app: &App, admin: &Client) {
    let user = admin.user.clone();
    let goal = SprintInput { goal: Some("LOCAL goal".into()), ..Default::default() };

    app.write(user.actor(), |tx| update_sprint(tx, &user, sprint_id(app, "Sprint 3"), &goal)).unwrap();
    app.write(user.actor(), |tx| complete_sprint(tx, &user, sprint_id(app, "Sprint 2"), None)).unwrap();
    app.write(user.actor(), |tx| start_sprint(tx, &user, sprint_id(app, "Sprint 3"), &SprintInput::default())).unwrap();

    assert_eq!(running(app), vec!["Sprint 3"]);
}

async fn sprints_planned_here_stay_planned(cloud: bool) {
    let Setup { app, admin, .. } = connected(small(cloud)).await;

    again(&admin, json!({})).await;

    assert_eq!(running(&app), vec!["Sprint 2"]);
    planned_here(&app, &admin).await;

    // Nothing changed in Jira: nothing changes here, and there is nothing to say.
    for options in [json!({}), json!({ "full": true })] {
        let job = again(&admin, options.clone()).await;

        assert_eq!(running(&app), vec!["Sprint 3"], "{options}: {job}");
        assert_eq!(sprint(&app, "Sprint 2").0, "closed", "{options}: {job}");
        assert_eq!(sprint(&app, "Sprint 3"), ("active".to_string(), "LOCAL goal".to_string()), "{options}: {job}");
        assert!(said(&job).iter().all(|line| !line.contains("Sprint")), "{options}: {job}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sprints_planned_here_stay_planned_cloud() {
    sprints_planned_here_stay_planned(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sprints_planned_here_stay_planned_server() {
    sprints_planned_here_stay_planned(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_changed_here_is_left_alone_while_jira_does_not_change() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    app.write(admin.user.actor(), |tx| {
        update_sprint(tx, &admin.user, sprint_id(&app, "Sprint 3"), &SprintInput { goal: Some("LOCAL goal".into()), ..Default::default() })
    })
    .unwrap();

    // Jira's Sprint 3 is still planned, as it was: what was planned here stays, silently.
    for options in [json!({}), json!({ "full": true })] {
        let job = again(&admin, options.clone()).await;

        assert_eq!(sprint(&app, "Sprint 3"), ("future".to_string(), "LOCAL goal".to_string()), "{options}: {job}");
        assert!(said_of_sprint(&job, "Sprint 3").is_empty(), "{options}: {job}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_changed_here_and_in_jira_is_left_here_until_jira_is_set_to_win() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    app.write(admin.user.actor(), |tx| {
        update_sprint(tx, &admin.user, sprint_id(&app, "Sprint 3"), &SprintInput { goal: Some("LOCAL goal".into()), ..Default::default() })
    })
    .unwrap();
    fake.with(|upstream| upstream.projects[0].sprints[2].goal = "JIRA goal".into());

    let job = again(&admin, json!({})).await;

    // Left as it is here, and said so.
    assert_eq!(sprint(&app, "Sprint 3"), ("future".to_string(), "LOCAL goal".to_string()), "{job}");
    assert_eq!(said_of_sprint(&job, "Sprint 3"), vec!["Sprint “Sprint 3” was changed here and in Jira; it was left as it is here".to_string()]);

    // The import with Jira set to win applies Jira's values; from then on Jira's changes arrive again.
    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(sprint(&app, "Sprint 3"), ("future".to_string(), "JIRA goal".to_string()), "{forced}");
    assert!(said_of_sprint(&forced, "Sprint 3").is_empty(), "{forced}");

    fake.with(|upstream| upstream.projects[0].sprints[2].goal = "JIRA goal, revised".into());

    let after = again(&admin, json!({})).await;

    assert_eq!(sprint(&app, "Sprint 3"), ("future".to_string(), "JIRA goal, revised".to_string()), "{after}");
    assert!(said_of_sprint(&after, "Sprint 3").is_empty(), "{after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_of_an_import_that_remembered_nothing_is_left_alone_once_it_differs_from_jira() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    // An import from before it wrote down what it wrote to a sprint.
    let forget = |app: &App| {
        app.write(hub_app::Actor::system("test"), |tx| {
            tx.execute("UPDATE jira_sprint SET snapshot = NULL", [])?;
            Ok(())
        })
        .unwrap();
    };

    forget(&app);
    assert_eq!(snapshot(&app, "Sprint 3"), None);

    // A sprint as Jira has it needs no keeping, and is remembered from now on.
    let job = again(&admin, json!({})).await;

    assert!(snapshot(&app, "Sprint 3").is_some(), "{job}");
    assert!(said(&job).iter().all(|line| !line.contains("Sprint")), "{job}");

    // One that differs may have been planned here: it is left as it is, and said so.
    forget(&app);
    app.write(admin.user.actor(), |tx| {
        update_sprint(tx, &admin.user, sprint_id(&app, "Sprint 3"), &SprintInput { goal: Some("LOCAL goal".into()), ..Default::default() })
    })
    .unwrap();

    let differing = again(&admin, json!({})).await;

    assert_eq!(sprint(&app, "Sprint 3"), ("future".to_string(), "LOCAL goal".to_string()), "{differing}");
    assert_eq!(
        said_of_sprint(&differing, "Sprint 3"),
        vec!["Sprint “Sprint 3” differs from Jira and may have been planned here; it was left as it is here".to_string()]
    );

    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(sprint(&app, "Sprint 3"), ("future".to_string(), String::new()), "{forced}");
    assert!(snapshot(&app, "Sprint 3").is_some());
    assert!(said_of_sprint(&forced, "Sprint 3").is_empty(), "{forced}");
}

async fn jiras_sprint_changes_arrive_when_nothing_was_planned_here(cloud: bool) {
    let Setup { app, admin, fake, .. } = connected(small(cloud)).await;

    again(&admin, json!({})).await;
    assert_eq!(sprint_row(&app, "Sprint 2"), "active||2024-03-18|2024-04-01|-");

    // Jira completes Sprint 2 and starts Sprint 3.
    fake.with(|upstream| {
        upstream.projects[0].sprints[1].state = "closed".into();
        upstream.projects[0].sprints[1].complete = Some(local("04-01T09:00"));
        upstream.projects[0].sprints[2].state = "active".into();
        upstream.projects[0].sprints[2].start = Some(local("03-19T09:00"));
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(sprint_row(&app, "Sprint 2"), "closed||2024-03-18|2024-04-01|2024-04-01T08:00:00.000Z", "{job}");
    assert_eq!(sprint_row(&app, "Sprint 3"), "active||2024-03-19|-|-", "{job}");
    assert_eq!(running(&app), vec!["Sprint 3"]);
    assert!(said(&job).iter().all(|line| !line.contains("Sprint")), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn jiras_sprint_changes_arrive_when_nothing_was_planned_here_cloud() {
    jiras_sprint_changes_arrive_when_nothing_was_planned_here(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn jiras_sprint_changes_arrive_when_nothing_was_planned_here_server() {
    jiras_sprint_changes_arrive_when_nothing_was_planned_here(false).await;
}

/// Why Jira's running sprint is only planned here.
fn one_at_a_time(name: &str) -> String {
    format!("a project here runs one sprint at a time, so “{name}” is planned, not running")
}

#[tokio::test(flavor = "multi_thread")]
async fn jira_is_said_to_run_two_sprints_only_when_it_does() {
    let mut upstream = small(true);

    // Jira itself runs Sprint 2 and Sprint 3 at the same time.
    upstream.projects[0].sprints[2].state = "active".into();
    upstream.projects[0].sprints[2].start = Some(local("03-19T09:00"));

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    let job = again(&admin, json!({})).await;

    assert_eq!(running(&app), vec!["Sprint 2"]);
    assert_eq!(sprint(&app, "Sprint 3").0, "future");
    assert_eq!(said_of_sprints(&job), vec![format!("Jira runs “Sprint 2” and “Sprint 3” at the same time; {}", one_at_a_time("Sprint 3"))], "{job}");

    // The team moved on here: Sprint 2 completed, Sprint 3 started. Jira goes the same way and
    // then starts a sprint of its own, Sprint 4, which does not run here.
    fake.with(|upstream| {
        upstream.projects[0].sprints[1].state = "closed".into();
        upstream.projects[0].sprints[1].complete = Some(local("04-01T09:00"));
    });
    planned_here(&app, &admin).await;
    fake.with(|upstream| {
        upstream.projects[0].sprints[2].state = "closed".into();
        upstream.projects[0].sprints[2].complete = Some(local("04-05T09:00"));
        upstream.projects[0].sprints.push(fake::FakeSprint {
            id: 44,
            board: 7,
            name: "Sprint 4".into(),
            state: "active".into(),
            start: Some(local("04-02T09:00")),
            end: Some(local("04-16T09:00")),
            ..Default::default()
        });
    });

    let later = again(&admin, json!({})).await;

    // Sprint 3 runs here and keeps running; Sprint 4 waits, and the report says why without
    // claiming that Jira runs the two of them.
    assert_eq!(running(&app), vec!["Sprint 3"], "{later}");
    assert_eq!(sprint(&app, "Sprint 4").0, "future");
    assert_eq!(
        said_of_sprints(&later),
        vec![
            "Sprint “Sprint 2” was changed here and in Jira; it was left as it is here".to_string(),
            "Sprint “Sprint 3” was changed here and in Jira; it was left as it is here".to_string(),
            format!("“Sprint 3” runs here but not in Jira; {}", one_at_a_time("Sprint 4")),
        ],
        "{later}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_that_ran_here_is_never_planned_without_saying_so() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    planned_here(&app, &admin).await;

    // Jira is set to win: its planned Sprint 3 is planned here too, and the report says it.
    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(running(&app), vec!["Sprint 2"], "{forced}");
    assert_eq!(sprint(&app, "Sprint 3").0, "future", "{forced}");
    assert_eq!(
        said_of_sprints(&forced),
        vec!["Sprint “Sprint 3” ran here before the import and is planned now, as Jira has it".to_string()],
        "{forced}"
    );

    // Jira completes Sprint 2 and starts Sprint 3: nothing was planned here since, so it arrives.
    fake.with(|upstream| {
        upstream.projects[0].sprints[1].state = "closed".into();
        upstream.projects[0].sprints[1].complete = Some(local("04-01T09:00"));
        upstream.projects[0].sprints[2].state = "active".into();
        upstream.projects[0].sprints[2].start = Some(local("03-19T09:00"));
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(running(&app), vec!["Sprint 3"], "{job}");
    assert!(said_of_sprints(&job).is_empty(), "{job}");

    // Jira takes its start back: the sprint is planned here as it is there, and it is said.
    fake.with(|upstream| {
        upstream.projects[0].sprints[2].state = "future".into();
        upstream.projects[0].sprints[2].start = None;
    });

    let back = again(&admin, json!({})).await;

    assert!(running(&app).is_empty(), "{back}");
    assert_eq!(sprint(&app, "Sprint 3").0, "future", "{back}");
    assert_eq!(said_of_sprints(&back), vec!["Sprint “Sprint 3” ran here before the import and is planned now, as Jira has it".to_string()], "{back}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_of_jiras_name_in_a_project_that_existed_is_left_once_it_differs() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    // A project with Jira's key is already here, with a sprint of Jira's name that runs here.
    let new = NewProject {
        key: "WEB".to_string(),
        name: "Our web".to_string(),
        description: String::new(),
        board_mode: None,
        is_private: false,
        lead_id: None,
        template: None,
        language: None,
    };
    let project = app.write(admin.user.actor(), |tx| create_project(tx, &admin.user, &new)).unwrap();
    let access = ProjectAccess { id: project.summary.id, key: "WEB".into(), role: ProjectRole::Admin };
    let made = app
        .write(admin.user.actor(), |tx| {
            create_sprint(tx, &access, &SprintInput { name: Some("Sprint 2".into()), goal: Some("LOCAL goal".into()), ..Default::default() })
        })
        .unwrap();

    app.write(admin.user.actor(), |tx| start_sprint(tx, &admin.user, made.id, &SprintInput::default())).unwrap();

    let job = admin.import(json!({ "projectKey": "WEB", "intoExisting": true })).await;

    // The import never wrote to it, and Jira's dates are not ours: it is left as planned here.
    assert_eq!(sprint(&app, "Sprint 2"), ("active".to_string(), "LOCAL goal".to_string()), "{job}");
    assert_eq!(sprint(&app, "Sprint 1").0, "closed", "{job}");
    assert_eq!(
        said_of_sprints(&job),
        vec!["Sprint “Sprint 2” differs from Jira and may have been planned here; it was left as it is here".to_string()],
        "{job}"
    );
    assert!(snapshot(&app, "Sprint 2").is_none(), "{job}");

    // Jira set to win writes Jira's values, and remembers them.
    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(sprint_row(&app, "Sprint 2"), "active||2024-03-18|2024-04-01|-", "{forced}");
    assert!(said_of_sprints(&forced).is_empty(), "{forced}");
    assert!(snapshot(&app, "Sprint 2").is_some(), "{forced}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_that_runs_here_is_not_planned_by_a_conflict_over_its_own_row() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    app.write(admin.user.actor(), |tx| {
        update_sprint(tx, &admin.user, sprint_id(&app, "Sprint 2"), &SprintInput { goal: Some("LOCAL goal".into()), ..Default::default() })
    })
    .unwrap();

    // Jira completes Sprint 2, whose goal was edited here, and starts Sprint 3.
    fake.with(|upstream| {
        upstream.projects[0].sprints[1].state = "closed".into();
        upstream.projects[0].sprints[1].complete = Some(local("04-01T09:00"));
        upstream.projects[0].sprints[1].goal = "JIRA goal".into();
        upstream.projects[0].sprints[2].state = "active".into();
        upstream.projects[0].sprints[2].start = Some(local("03-19T09:00"));
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(sprint(&app, "Sprint 2"), ("active".to_string(), "LOCAL goal".to_string()), "{job}");
    assert_eq!(running(&app), vec!["Sprint 2"], "it ran here before, so it runs here still");
    assert_eq!(sprint(&app, "Sprint 3").0, "future");
    assert_eq!(
        said(&job),
        vec![
            "Sprint “Sprint 2” was changed here and in Jira; it was left as it is here".to_string(),
            "“Sprint 2” runs here but not in Jira; a project here runs one sprint at a time, so “Sprint 3” is planned, not running".to_string(),
        ],
        "{job}"
    );
}

/// What an import from before it wrote snapshots left: the same rows, nothing remembered.
fn forget_sprints(app: &App) {
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute("UPDATE jira_sprint SET snapshot = NULL", [])?;
        Ok(())
    })
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_an_older_import_planned_because_jira_ran_two_raises_no_false_note() {
    let mut upstream = small(true);

    // Jira runs Sprint 2 and Sprint 3 at the same time, so one of them is planned here.
    upstream.projects[0].sprints[2].state = "active".into();
    upstream.projects[0].sprints[2].start = Some(local("03-19T09:00"));

    let Setup { app, admin, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    assert_eq!(running(&app), vec!["Sprint 2"]);
    assert_eq!(sprint(&app, "Sprint 3").0, "future");

    // An import from before it wrote snapshots would have left the same rows.
    forget_sprints(&app);

    let job = again(&admin, json!({ "full": true })).await;

    // A planned row where Jira runs the sprint is what that import wrote whenever another ran
    // too: nobody planned it here, so it is no conflict, and there is nothing to say of the kind.
    assert!(said_of_sprints(&job).iter().all(|line| !line.contains("differs from Jira") && !line.contains("changed here")), "{job}");
    assert!(snapshot(&app, "Sprint 3").is_some(), "remembered from now on: {job}");
    assert_eq!(running(&app), vec!["Sprint 2"], "{job}");
    assert_eq!(sprint(&app, "Sprint 3").0, "future", "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_of_another_board_that_runs_here_and_in_jira_is_said_to_run_in_jira() {
    let mut upstream = small(true);

    // A sprint of another board, which Jira runs. No issue is in it, so the import has not heard of it.
    upstream.projects[0].sprints.push(fake::FakeSprint {
        id: 50,
        board: 8,
        name: "Sprint 50".into(),
        state: "active".into(),
        start: Some(local("03-19T09:00")),
        end: Some(local("03-29T09:00")),
        ..Default::default()
    });

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    assert_eq!(running(&app), vec!["Sprint 2"]);
    assert_eq!(count(&app, "SELECT count(*) FROM jira_sprint"), 3, "the board's three sprints");

    // Jira completes Sprint 2, and an issue moves to the other board's sprint: that sprint runs here from then on.
    fake.with(|upstream| {
        upstream.projects[0].sprints[1].state = "closed".into();
        upstream.projects[0].sprints[1].complete = Some(local("03-22T09:00"));

        let mut moved = remote_issue("WEB-20", "In the other board's sprint", "03-23T10:00");

        moved.sprints = vec![50];
        upstream.issues.push(moved);
    });

    let second = again(&admin, json!({})).await;

    assert_eq!(running(&app), vec!["Sprint 50"], "{second}");
    assert_eq!(count(&app, "SELECT count(*) FROM jira_sprint"), 4, "{second}");

    // Jira starts Sprint 3 too. It is planned here, as Sprint 50 runs here; but Jira runs both.
    fake.with(|upstream| {
        upstream.projects[0].sprints[2].state = "active".into();
        upstream.projects[0].sprints[2].start = Some(local("03-25T09:00"));
    });

    let third = again(&admin, json!({})).await;

    assert_eq!(running(&app), vec!["Sprint 50"], "{third}");
    assert_eq!(sprint(&app, "Sprint 3").0, "future", "{third}");
    assert_eq!(
        said_of_sprints(&third),
        vec![format!("Jira runs “Sprint 50” and “Sprint 3” at the same time; {}", one_at_a_time("Sprint 3"))],
        "{third}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_jira_set_to_win_an_issue_with_an_empty_comment_is_not_updated_every_time() {
    let mut upstream = small(true);

    // Jira has a comment on WEB-7 that says nothing. There is nothing here to keep of it.
    upstream.issue("WEB-7").comments.push(fake::FakeComment {
        id: 905,
        author: "acc-ada".into(),
        body: fake::Text::new(serde_json::json!({ "type": "doc", "version": 1, "content": [] }), ""),
        created: local("03-02T12:00"),
        updated: local("03-02T12:00"),
    });

    let Setup { app, admin, .. } = connected(upstream).await;

    assert_eq!(counts(&again(&admin, json!({})).await), (7, 0, 0, 0, 0));
    assert!(bodies(&app, "WEB-7").is_empty());
    assert_eq!(count(&app, "SELECT count(*) FROM jira_item WHERE remote_id = '905'"), 0, "nothing links an empty comment back to Jira");

    // Twice over, with Jira set to win: nothing of the issue changes, so nothing is written.
    for _ in 0..2 {
        let job = again(&admin, json!({ "full": true, "overwriteLocal": true })).await;

        assert_eq!(counts(&job), (0, 0, 7, 0, 0), "{job}");
        assert!(bodies(&app, "WEB-7").is_empty(), "{job}");
    }
}

// ---------- 9. the second review ----------

/// The version of an issue kept with what waits for the next import: Jira's, as its fields were stored here.
fn pending_version(app: &App, key: &str) -> Option<String> {
    text(app, &format!("SELECT remote_updated FROM jira_pending WHERE remote_key = '{key}'"))
}

/// How many issues an import asked Jira for on their own (`GET …/issue/KEY?…`).
fn own_reads(requests: &[String]) -> usize {
    requests.iter().filter(|request| request.starts_with("GET ") && request.contains("/issue/") && request.contains('?')).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_whose_fields_were_never_stored_does_not_pass_for_stored() {
    let Setup { app, admin, fake, .. } = incomplete_and_edited_here(true).await;

    assert_eq!(pending_version(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()));

    // Jira changes WEB-2 while it still will not give the rest of the comments. The change is not
    // applied, as the issue was edited here.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "changed in Jira".into();
        upstream.issue("WEB-2").updated = local("03-27T10:00");
        upstream.issue("WEB-9").summary = "newer".into();
        upstream.issue("WEB-9").updated = local("03-28T11:00");
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(counts(&job), (0, 1, 1, 1, 0), "{job}");
    assert_eq!(notes(&job, "skipped"), vec![("WEB-2".to_string(), EDITED_HERE.to_string())], "{job}");
    // The version kept with what waits is still the one whose fields were stored: Jira's change is not stored.
    assert_eq!(pending_version(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{job}");
    assert_eq!(remote_updated(&app, "WEB-2"), None, "{job}");

    // Jira gives the comments now, and left the issue alone since. The search no longer brings
    // WEB-2: it is read on its own.
    fake.with(|upstream| upstream.forbidden.clear());

    let whole = again(&admin, json!({})).await;

    assert_eq!(reads_of(&fake.take_requests(), "WEB-2"), 1, "{whole}");
    assert_eq!(counts(&whole), (0, 0, 1, 1, 0), "{whole}");
    assert_eq!(notes(&whole, "skipped"), vec![("WEB-2".to_string(), EDITED_HERE.to_string())], "{whole}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("local edit"), "{whole}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging."], "Jira's change is not made whole over the edit: {whole}");
    assert_eq!(remote_updated(&app, "WEB-2"), None, "{whole}");
    assert_eq!(waiting(&app), vec![("WEB-2".to_string(), EDITED_HERE.to_string())], "{whole}");

    // With Jira set to win, Jira's change is applied at last, and the issue is whole.
    let forced = again(&admin, json!({ "overwriteLocal": true })).await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("changed in Jira"), "{forced}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{forced}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-27T10:00").as_str()), "{forced}");
    assert!(waiting(&app).is_empty(), "{forced}");
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_that_wait_in_every_import_do_not_starve_an_issue_that_began_waiting_later() {
    let mut upstream = small(true);

    // The search result carries only the first comment of WEB-2, which has two.
    upstream.embedded_comments = 1;

    let Setup { app, admin, fake, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    fake.take_requests();

    // Five hundred issues have waited since January, one a second, and never come through: Jira
    // refuses each on its own.
    app.write(hub_app::Actor::system("test"), |tx| {
        for number in 1000..1500 {
            let since = (chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap() + chrono::Duration::seconds(number as i64)).to_rfc3339();

            tx.execute(
                "INSERT INTO jira_pending (project_id, remote_key, reason, since) VALUES ((SELECT project_id FROM jira_project), ?1, 'left over', ?2)",
                [&format!("WEB-{number}"), &since],
            )?;
        }

        Ok(())
    })
    .unwrap();
    // Jira changes WEB-2, and will not give the rest of its comments; WEB-9 changes later still,
    // so that the next window no longer brings WEB-2.
    fake.with(|upstream| {
        upstream.forbidden = (1000..1500).map(|number| format!("/issue/WEB-{number}")).collect();
        upstream.forbidden.push("/comment".into());
        upstream.issue("WEB-2").summary = "changed, comments missing".into();
        upstream.issue("WEB-2").updated = local("03-27T10:00");
        upstream.issue("WEB-9").summary = "newer".into();
        upstream.issue("WEB-9").updated = local("03-28T11:00");
    });

    let job = again(&admin, json!({})).await;

    assert_eq!(remote_updated(&app, "WEB-2"), None, "{job}");
    assert_eq!(waiting(&app).len(), 501, "{job}");
    // The five hundred on their own; WEB-2 came with the search.
    assert_eq!(own_reads(&fake.take_requests()), 501, "{job}");

    // Jira gives the comments again. The five hundred are tried in every import: ordered by how
    // long they have waited, they would be read first in every one, and WEB-2, later to wait,
    // would always be the one more that waits for the next import.
    fake.with(|upstream| upstream.forbidden.retain(|part| part != "/comment"));

    let next = again(&admin, json!({})).await;

    let requests = fake.take_requests();
    let first = |key: &str| requests.iter().position(|request| request.contains(&format!("/issue/{key}?"))).unwrap_or(usize::MAX);

    assert_eq!(reads_of(&requests, "WEB-2"), 1, "{next}");
    assert!(first("WEB-2") < first("WEB-1000"), "read on its own, before those that wait for ever: {requests:?}");
    // One of those is still the one more: there are more of them than an import reads again.
    assert!(
        said(&next)
            .iter()
            .any(|line| line == "An import reads at most 500 issues again that did not come through whole; 1 more of them wait for the next one"),
        "{next}"
    );
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{next}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-27T10:00").as_str()), "{next}");
    assert_eq!(waiting(&app).len(), 500, "{next}");
}

/// Three issues wait from earlier imports, each for another reason: an issue under the key of one
/// made here, one Jira sends without a creation date, and one edited here and in Jira. Returns
/// what waits, as it waits.
async fn three_waiting() -> (Setup, Vec<(String, String)>) {
    let setup = connected(small(true)).await;
    let Setup { app, admin, fake, .. } = &setup;

    again(admin, json!({})).await;
    issue_edited_here_and_in_jira(admin, app, fake).await;

    let made = app
        .write(admin.user.actor(), |tx| {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".into(), fields: plain("LOCAL issue") })
        })
        .unwrap();

    // Numbered before TEAM-85, with the next of Jira's numbers.
    assert_eq!(common::numbered_the_old_way(app, made, 10), "WEB-10");
    // Dated inside the coming window, and another issue later still, so that the next one does not bring them.
    fake.with(|upstream| {
        upstream.issues.push(remote_issue("WEB-10", "JIRA unrelated issue", "03-28T11:00"));
        upstream.issues.push(remote_issue("WEB-20", "Broken", "03-28T11:00"));
        upstream.overrides.insert("WEB-20".into(), json!({ "created": null }));
        upstream.issue("WEB-9").summary = "newer".into();
        upstream.issue("WEB-9").updated = local("03-29T11:00");
    });

    let job = again(admin, json!({})).await;
    let before = vec![
        ("WEB-10".to_string(), NOT_FROM_JIRA.to_string()),
        ("WEB-20".to_string(), BROKEN.to_string()),
        ("WEB-5".to_string(), EDITED_HERE.to_string()),
    ];

    // The search brings the two new ones; WEB-5, behind the window, is read on its own.
    assert_eq!((notes(&job, "skipped"), notes(&job, "failed")), (vec![before[0].clone(), before[2].clone()], vec![before[1].clone()]), "{job}");
    assert_eq!(waiting(app), before, "{job}");
    fake.take_requests();

    (setup, before)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_issue_whose_key_is_taken_here_is_a_clash_not_one_of_jiras_that_waits_for_another_reason() {
    let (Setup { admin, .. }, _) = three_waiting().await;

    // WEB-5 came from Jira and waits too, but the issue here under its key is that same issue.
    let listed = admin.get("/jira/write-back").await;
    let clashes: Vec<(&str, &str)> = listed[0]["clashes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|clash| (clash["remoteKey"].as_str().unwrap(), clash["issueKey"].as_str().unwrap()))
        .collect();

    assert_eq!(clashes, vec![("WEB-10", "WEB-10")], "{listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn when_jira_rejects_the_token_no_other_issue_is_read_again_and_what_waits_waits() {
    let (Setup { app, admin, fake, .. }, before) = three_waiting().await;

    // The token is rejected as the issues that wait are read again: any other would be answered the same.
    fake.with(|upstream| upstream.issue_failures = vec![(401, None)]);
    fake.take_requests();

    let job = again(&admin, json!({})).await;

    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(own_reads(&fake.take_requests()), 1, "one, and then no other: {job}");
    assert_eq!(notes(&job, "failed"), vec![], "{job}");
    assert_eq!(notes(&job, "skipped"), vec![], "{job}");
    assert_eq!(waiting(&app), before, "the rows and their reasons as they were: {job}");
    assert_eq!(
        said(&job),
        vec!["Jira did not answer while the issues that did not come through whole were read again: Jira rejected the token. The others wait for the next import (3 of them)".to_string()],
        "{job}"
    );

    // Jira answers again: the next import reads the list as before.
    let next = again(&admin, json!({})).await;

    assert_eq!(own_reads(&fake.take_requests()), 3, "{next}");
    assert_eq!(waiting(&app), before, "{next}");
}

#[tokio::test(flavor = "multi_thread")]
async fn when_jira_keeps_refusing_no_other_issue_is_read_again() {
    let (Setup { app, admin, fake, .. }, before) = three_waiting().await;

    // Jira is overloaded: it answers 429 to every try for the first issue read on its own.
    fake.with(|upstream| upstream.issue_failures = vec![(429, Some(0)); 4]);
    fake.take_requests();

    let job = again(&admin, json!({})).await;

    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(own_reads(&fake.take_requests()), 4, "every try of the first, and then no other: {job}");
    assert_eq!(notes(&job, "failed"), vec![], "{job}");
    assert_eq!(waiting(&app), before, "{job}");
    assert_eq!(
        said(&job),
        vec![
            "Jira did not answer while the issues that did not come through whole were read again: Jira kept answering with status 429; try again later. The others wait for the next import (3 of them)"
                .to_string()
        ],
        "{job}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_the_re_reads_before_the_next_issue() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    issue_edited_here_and_in_jira(&admin, &app, &fake).await;

    // Twenty issues more wait, and Jira takes a third of a second to answer.
    app.write(hub_app::Actor::system("test"), |tx| {
        for number in 1000..1020 {
            tx.execute(
                "INSERT INTO jira_pending (project_id, remote_key, reason, since) VALUES ((SELECT project_id FROM jira_project), ?1, 'left over', ?2)",
                [&format!("WEB-{number}"), "2026-01-01T00:00:00Z"],
            )?;
        }

        Ok(())
    })
    .unwrap();
    fake.with(|upstream| upstream.delay = 300);

    let job = admin.post("/jira/import", json!({ "projectKey": "WEB" })).await;

    // The re-reads have begun: one is under way.
    for _ in 0..2000 {
        if fake.with(|upstream| own_reads(&upstream.requests) > 0) {
            break;
        }

        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    admin.post(&format!("/jira/jobs/{}/cancel", job["id"].as_i64().unwrap()), json!({})).await;

    let cancelled = admin.finished(&job).await;
    let reads = fake.with(|upstream| own_reads(&upstream.requests));

    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert!(reads <= 2, "the one under way, at most one more, and then no page of them: {reads}");
    assert_eq!(waiting(&app).len(), 21, "{cancelled}");
}

async fn a_child_whose_parent_did_not_come_is_given_it_when_it_arrives(cloud: bool) {
    let mut upstream = small(cloud);

    // WEB-2 changes last of all, so that later windows start past WEB-8: the child is not
    // brought by a search again, only read on its own.
    upstream.issue("WEB-2").updated = local("03-28T11:00");
    let Setup { app, admin, fake, .. } = connected(upstream).await;

    // The database refuses WEB-9, as any failure on its way in would. Its child WEB-8 is read before it.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch(
            "CREATE TRIGGER refuse_web9 BEFORE INSERT ON issue WHEN NEW.key = 'WEB-9'
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        )?;

        Ok(())
    })
    .unwrap();

    let first = again(&admin, json!({})).await;
    let under = |app: &App| count(app, "SELECT count(*) FROM issue WHERE key = 'WEB-8' AND parent_id = (SELECT id FROM issue WHERE key = 'WEB-9')");

    assert_eq!(notes(&first, "failed").len(), 1, "{first}");
    assert_eq!(under(&app), 0, "{first}");
    assert!(said(&first).iter().any(|line| line == "WEB-8: its parent WEB-9 was not imported"), "{first}");
    // Whole as Jira gave it, but not here as long as its parent is missing: it waits for it.
    assert_eq!(remote_updated(&app, "WEB-8"), None, "{first}");
    assert_eq!(
        waiting(&app),
        vec![("WEB-8".to_string(), "its parent is not here yet".to_string()), ("WEB-9".to_string(), notes(&first, "failed")[0].1.clone())],
        "{first}"
    );
    let written = steps(&app, "WEB-8").len();

    assert!(written > 0, "its history came whole: {first}");

    // The parent comes with the next import. Jira left the child alone since, so the search does
    // not bring it: it is read on its own, and given its parent.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch("DROP TRIGGER refuse_web9")?;

        Ok(())
    })
    .unwrap();

    let next = again(&admin, json!({})).await;

    assert_eq!(reads_of(&fake.take_requests(), "WEB-8"), 1, "{next}");
    assert_eq!(under(&app), 1, "{next}");
    assert_eq!(remote_updated(&app, "WEB-8").as_deref(), Some("2024-03-20T11:00:00.000Z"), "{next}");
    assert!(waiting(&app).is_empty(), "{next}");
    assert!(said(&next).iter().all(|line| !line.starts_with("WEB-8: ")), "{next}");
    assert_eq!(steps(&app, "WEB-8").len(), written, "its history, and no more: {next}");

    // Nothing is left to read again.
    let after = again(&admin, json!({})).await;

    assert_eq!(own_reads(&fake.take_requests()), 0, "{after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_whose_parent_did_not_come_is_given_it_when_it_arrives_cloud() {
    a_child_whose_parent_did_not_come_is_given_it_when_it_arrives(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_whose_parent_did_not_come_is_given_it_when_it_arrives_server() {
    a_child_whose_parent_did_not_come_is_given_it_when_it_arrives(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_older_than_the_version_stored_here_never_overwrites_it() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()));

    // Jira's search index still has WEB-2 from before its last change: the answer is older than
    // the version stored here, and says something else.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "an older answer".into();
        upstream.issue("WEB-2").updated = local("03-01T10:00");
    });

    for options in [json!({ "full": true }), json!({ "full": true, "overwriteLocal": true })] {
        let job = again(&admin, options.clone()).await;

        assert_eq!(counts(&job), (0, 0, 7, 0, 0), "{options}: {job}");
        assert_eq!(summary(&app, "WEB-2").as_deref(), Some("Cart"), "{options}: {job}");
        assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "the version does not go back: {options}: {job}");
        assert!(waiting(&app).is_empty(), "{options}: {job}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_that_is_not_whole_is_not_made_whole_by_an_older_answer() {
    let Setup { app, admin, fake, .. } = incomplete_and_edited_here(true).await;

    // The edit is taken back, so nothing keeps Jira's version from the issue but its age.
    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-2"), &plain("Cart"))).unwrap();

    // Jira now gives the comments, but of the issue as it was before the change that was stored here.
    fake.with(|upstream| {
        upstream.forbidden.clear();
        upstream.issue("WEB-2").summary = "an older answer".into();
        upstream.issue("WEB-2").updated = local("03-01T10:00");
    });

    let stale = again(&admin, json!({ "full": true })).await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("Cart"), "{stale}");
    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging."], "not made whole from an older answer: {stale}");
    assert_eq!(remote_updated(&app, "WEB-2"), None, "{stale}");
    assert_eq!(waiting(&app), vec![("WEB-2".to_string(), LACKING.to_string())], "{stale}");
    assert_eq!(pending_version(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{stale}");

    // Jira's current version: made whole now.
    fake.with(|upstream| {
        upstream.issue("WEB-2").summary = "Cart".into();
        upstream.issue("WEB-2").updated = local("03-08T12:00");
    });

    let whole = again(&admin, json!({})).await;

    assert_eq!(bodies(&app, "WEB-2"), vec!["Looks good on staging.", "Merged."], "{whole}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{whole}");
    assert!(waiting(&app).is_empty(), "{whole}");
}

#[tokio::test(flavor = "multi_thread")]
async fn to_the_same_version_jiras_fields_are_applied_only_where_jira_is_set_to_win() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-2"), &plain("local edit"))).unwrap();

    // Jira's version is the one stored here: there is nothing of Jira's to apply, and the edit stays.
    let same = again(&admin, json!({ "full": true })).await;

    assert_eq!(counts(&same), (0, 0, 7, 0, 0), "{same}");
    assert_eq!(notes(&same, "skipped"), vec![], "{same}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("local edit"), "{same}");

    // With Jira set to win, its fields are applied to the same version all the same.
    let forced = again(&admin, json!({ "full": true, "overwriteLocal": true })).await;

    assert_eq!(counts(&forced), (0, 1, 6, 0, 0), "{forced}");
    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("Cart"), "{forced}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{forced}");
}

// ---------- once more, with nothing changed ----------

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_reimport_changes_nothing_and_says_nothing() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    let tables = ["issue", "comment", "change", "worklog", "issue_link", "sprint", "jira_item"];
    let totals = |app: &App| tables.iter().map(|table| count(app, &format!("SELECT count(*) FROM {table}"))).collect::<Vec<i64>>();
    let before = totals(&app);
    let mark = cursor(&app);

    for options in [json!({ "full": true }), json!({ "full": true }), json!({})] {
        let job = again(&admin, options.clone()).await;
        let report = &job["report"];

        assert_eq!((report["created"].as_i64(), report["updated"].as_i64()), (Some(0), Some(0)), "{options}: {job}");
        assert_eq!(report["failed"], json!([]), "{options}: {job}");
        assert_eq!(report["skipped"], json!([]), "{options}: {job}");
        assert_eq!(report["unmapped"], json!([]), "{options}: {job}");
        // A full run reads all seven issues; the incremental one what changed at the mark.
        let read = if options["full"] == json!(true) { 7 } else { 1 };

        assert_eq!(report["unchanged"], read, "{options}: {job}");
        assert_eq!(totals(&app), before, "{options}: {job}");
        assert_eq!(cursor(&app), mark, "{options}: {job}");
    }
}

/// WEB-8 is here and its parent WEB-9 is not: the database refuses it.
async fn child_without_its_parent(cloud: bool) -> Setup {
    let mut upstream = small(cloud);

    upstream.issue("WEB-2").updated = local("03-28T11:00");
    let setup = connected(upstream).await;

    setup
        .app
        .write(hub_app::Actor::system("test"), |tx| {
            tx.execute_batch(
                "CREATE TRIGGER refuse_web9 BEFORE INSERT ON issue WHEN NEW.key = 'WEB-9'
                 BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
            )?;

            Ok(())
        })
        .unwrap();

    let first = again(&setup.admin, json!({})).await;

    assert_eq!(remote_updated(&setup.app, "WEB-8"), None, "{first}");

    setup
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_edited_here_while_its_parent_is_missing_is_no_conflict_and_still_gets_the_parent() {
    for cloud in [true, false] {
        let Setup { app, admin, .. } = child_without_its_parent(cloud).await;
        let under =
            |app: &App| count(app, "SELECT count(*) FROM issue WHERE key = 'WEB-8' AND parent_id = (SELECT id FROM issue WHERE key = 'WEB-9')");

        app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-8"), &plain("local edit"))).unwrap();

        // Jira left the child alone: there is no newer version of it to speak of.
        let waits = again(&admin, json!({})).await;

        assert!(notes(&waits, "skipped").is_empty(), "{waits}");
        assert!(waiting(&app).iter().any(|(key, reason)| key == "WEB-8" && reason == "its parent is not here yet"), "{waits}");
        assert_eq!(remote_updated(&app, "WEB-8"), None, "{waits}");

        app.write(hub_app::Actor::system("test"), |tx| {
            tx.execute_batch("DROP TRIGGER refuse_web9")?;

            Ok(())
        })
        .unwrap();

        // The parent arrives in this import, after the child was read or before it: by the next
        // one at the latest the child is under it, and the edit stays.
        again(&admin, json!({})).await;
        let last = again(&admin, json!({})).await;

        assert_eq!(under(&app), 1, "{last}");
        assert_eq!(summary(&app, "WEB-8").as_deref(), Some("local edit"), "{last}");
        assert!(notes(&last, "skipped").is_empty(), "{last}");
        assert!(waiting(&app).is_empty(), "{last}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parent_taken_away_here_is_not_given_back_when_the_rest_of_the_issue_arrives() {
    let mut upstream = small(true);

    upstream.embedded_comments = 1;
    upstream.forbidden = vec!["/comment".into()];
    let parented = list_of_children(&mut upstream);
    let Setup { app, admin, fake, .. } = connected(upstream).await;

    let first = again(&admin, json!({})).await;

    assert_eq!(remote_updated(&app, &parented), None, "{first}");
    assert_eq!(count(&app, &format!("SELECT count(*) FROM issue WHERE key = '{parented}' AND parent_id IS NOT NULL")), 1, "{first}");
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute(&format!("UPDATE issue SET parent_id = NULL WHERE key = '{parented}'"), [])?;

        Ok(())
    })
    .unwrap();
    fake.with(|upstream| upstream.forbidden.clear());

    let whole = again(&admin, json!({})).await;

    assert!(waiting(&app).is_empty(), "{whole}");
    assert_eq!(count(&app, &format!("SELECT count(*) FROM issue WHERE key = '{parented}' AND parent_id IS NOT NULL")), 0, "{whole}");
}

/// Gives a child of the small project more comments than an answer holds; its key.
fn list_of_children(upstream: &mut fake::Upstream) -> String {
    let child = upstream.issue("WEB-8");

    child.comments = comments(3);

    child.key.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_read_again_is_kept_page_by_page() {
    let mut upstream = small(true);

    for number in 100..230 {
        upstream.issues.push(remote_issue(&format!("WEB-{number}"), "one of many", "02-01T10:00"));
    }

    let Setup { app, admin, .. } = connected(upstream).await;

    again(&admin, json!({})).await;
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute_batch(
            "INSERT INTO jira_pending (project_id, remote_key, reason, since)
             SELECT project_id, key, 'for the test', '2024-01-01' FROM issue WHERE number >= 100;
             CREATE TABLE test_progress (processed INTEGER);
             CREATE TRIGGER note_progress AFTER UPDATE ON jira_job BEGIN INSERT INTO test_progress VALUES (NEW.processed); END",
        )?;

        Ok(())
    })
    .unwrap();

    let job = again(&admin, json!({})).await;

    assert!(waiting(&app).is_empty(), "{job}");
    // Not all of it in one transaction: what was read is kept on the way.
    assert!(count(&app, "SELECT count(DISTINCT processed) FROM test_progress WHERE processed BETWEEN 10 AND 129") >= 2, "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_imported_before_versions_said_their_zone_does_not_pass_for_newer_than_jira() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    from_file(
        &admin,
        "old.csv",
        "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-2,From the file,Story,Done,2024-02-21 09:00,08/Mar/24 11:00 PM\n",
    )
    .await;
    // As the importer before this one kept it.
    app.write(hub_app::Actor::system("test"), |tx| {
        tx.execute("UPDATE jira_issue SET remote_updated = '2024-03-08T23:00:00.000Z'", [])?;
        tx.execute_batch(hub_mod_jira::FILE_VERSIONS_SAY_NO_ZONE)?;

        Ok(())
    })
    .unwrap();

    let job = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("Cart"), "{job}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()), "{job}");

    // Of what came from Jira, the version stays as Jira dated it.
    app.write(hub_app::Actor::system("test"), |tx| Ok(tx.execute_batch(hub_mod_jira::FILE_VERSIONS_SAY_NO_ZONE)?)).unwrap();
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("03-08T12:00").as_str()));
}

// ---------- what happens while an import runs, or when it stops half-way ----------

fn sql(app: &App, text: &str) {
    app.write(hub_app::Actor::system("test"), |tx| Ok(tx.execute_batch(text)?)).unwrap();
}

fn under_its_parent(app: &App) -> i64 {
    count(app, "SELECT count(*) FROM issue WHERE key = 'WEB-8' AND parent_id = (SELECT id FROM issue WHERE key = 'WEB-9')")
}

/// Somebody changes the summary of WEB-8 after its page was stored and before the import ends.
const EDIT_MEANWHILE: &str = "CREATE TRIGGER edit_meanwhile AFTER UPDATE ON jira_job WHEN NEW.step = 'relations' AND OLD.step != 'relations'
     BEGIN UPDATE issue SET summary = 'edited meanwhile' WHERE key = 'WEB-8'; END";

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_made_while_the_import_runs_is_not_undone_when_the_parent_arrives() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    sql(&app, EDIT_MEANWHILE);
    let job = again(&admin, json!({})).await;

    sql(&app, "DROP TRIGGER edit_meanwhile");
    assert_eq!(summary(&app, "WEB-8").as_deref(), Some("edited meanwhile"), "{job}");
    assert_eq!(under_its_parent(&app), 1, "{job}");
    assert!(waiting(&app).is_empty(), "{job}");

    // It still counts as an edit made here: Jira's later change does not go over it.
    fake.with(|upstream| {
        upstream.issue("WEB-8").summary = "changed in Jira".into();
        upstream.issue("WEB-8").updated = local("04-05T10:00");
    });
    let later = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-8").as_deref(), Some("edited meanwhile"), "{later}");
    assert_eq!(notes(&later, "skipped").len(), 1, "{later}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_made_while_the_import_runs_stays_an_edit_when_the_parent_does_not_arrive() {
    let mut upstream = small(true);

    upstream.issue("WEB-2").updated = local("03-28T11:00");
    let Setup { app, admin, fake, .. } = connected(upstream).await;

    sql(&app, EDIT_MEANWHILE);
    sql(&app, "CREATE TRIGGER refuse_web9 BEFORE INSERT ON issue WHEN NEW.key = 'WEB-9' BEGIN SELECT RAISE(ABORT, 'refused for the test'); END");
    again(&admin, json!({})).await;
    sql(&app, "DROP TRIGGER edit_meanwhile");

    fake.with(|upstream| {
        upstream.issue("WEB-8").summary = "changed in Jira".into();
        upstream.issue("WEB-8").updated = local("04-05T10:00");
    });
    let later = again(&admin, json!({})).await;

    assert_eq!(summary(&app, "WEB-8").as_deref(), Some("edited meanwhile"), "{later}");
    assert_eq!(notes(&later, "skipped").len(), 1, "{later}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_that_stops_before_the_parents_and_links_is_made_good_by_the_next() {
    let mut upstream = small(true);

    upstream.issue("WEB-2").updated = local("03-28T11:00");
    let Setup { app, admin, .. } = connected(upstream).await;

    sql(
        &app,
        "CREATE TRIGGER stop_here BEFORE UPDATE ON jira_job WHEN NEW.step = 'relations' BEGIN SELECT RAISE(ABORT, 'stopped for the test'); END",
    );
    let stopped = admin.finished(&admin.post("/jira/import", json!({ "projectKey": "WEB" })).await).await;

    assert_eq!(stopped["state"], "failed", "{stopped}");
    sql(&app, "DROP TRIGGER stop_here");

    again(&admin, json!({})).await;
    let last = again(&admin, json!({})).await;
    let Setup { app: other, admin: reference, .. } = connected(small(true)).await;

    again(&reference, json!({})).await;
    let links = "SELECT count(*) FROM issue_link";

    assert!(count(&other, links) > 0, "the small project has links");
    assert_eq!(count(&app, links), count(&other, links), "{last}");
    assert_eq!(under_its_parent(&app), 1, "{last}");
    assert!(waiting(&app).is_empty(), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_read_again_keeps_waiting_when_the_import_stops_before_its_parent() {
    let Setup { app, admin, .. } = child_without_its_parent(true).await;

    sql(
        &app,
        "CREATE TRIGGER stop_here BEFORE UPDATE ON jira_job WHEN NEW.step = 'relations' BEGIN SELECT RAISE(ABORT, 'stopped for the test'); END",
    );
    let stopped = admin.finished(&admin.post("/jira/import", json!({ "projectKey": "WEB" })).await).await;

    assert_eq!(stopped["state"], "failed", "{stopped}");
    assert!(waiting(&app).iter().any(|(key, _)| key == "WEB-8"), "{:?}", waiting(&app));
    sql(&app, "DROP TRIGGER stop_here; DROP TRIGGER refuse_web9");

    again(&admin, json!({})).await;
    let last = again(&admin, json!({})).await;

    assert_eq!(under_its_parent(&app), 1, "{last}");
    assert!(waiting(&app).is_empty(), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_lacks_its_parent_and_its_comments_gets_both_though_it_was_edited_here() {
    let mut upstream = small(true);

    upstream.embedded_comments = 1;
    upstream.forbidden = vec!["/issue/WEB-8/comment".into()];
    upstream.issue("WEB-8").comments = comments(3);
    upstream.issue("WEB-2").updated = local("03-28T11:00");
    let Setup { app, admin, fake, .. } = connected(upstream).await;

    sql(&app, "CREATE TRIGGER refuse_web9 BEFORE INSERT ON issue WHEN NEW.key = 'WEB-9' BEGIN SELECT RAISE(ABORT, 'refused for the test'); END");
    again(&admin, json!({})).await;
    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-8"), &plain("local edit"))).unwrap();
    sql(&app, "DROP TRIGGER refuse_web9");
    fake.with(|upstream| upstream.forbidden.clear());

    again(&admin, json!({})).await;
    let last = again(&admin, json!({})).await;

    assert_eq!(under_its_parent(&app), 1, "{last}");
    assert_eq!(bodies(&app, "WEB-8").len(), 3, "{last}");
    assert_eq!(summary(&app, "WEB-8").as_deref(), Some("local edit"), "{last}");
    assert!(waiting(&app).is_empty(), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_waits_for_its_parent_still_waits_after_a_read_of_it_was_refused() {
    let Setup { app, admin, fake, .. } = child_without_its_parent(true).await;

    app.write(admin.user.actor(), |tx| update_issue(tx, id_of(&app, "WEB-8"), &plain("local edit"))).unwrap();
    fake.with(|upstream| upstream.forbidden = vec!["/issue/WEB-8".into()]);
    again(&admin, json!({})).await;
    fake.with(|upstream| upstream.forbidden.clear());
    sql(&app, "DROP TRIGGER refuse_web9");

    again(&admin, json!({})).await;
    let last = again(&admin, json!({})).await;

    assert_eq!(under_its_parent(&app), 1, "{last}");
    assert_eq!(summary(&app, "WEB-8").as_deref(), Some("local edit"), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_jira_always_fails_on_does_not_hold_up_those_behind_it() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    sql(
        &app,
        "INSERT INTO jira_pending (project_id, remote_key, reason, since)
         SELECT project_id, key, 'for the test', '2024-01-0' || number FROM issue WHERE key IN ('WEB-1', 'WEB-2', 'WEB-3')",
    );
    let first = list(&app, "SELECT remote_key FROM jira_pending ORDER BY since")[0].clone();

    fake.with(|upstream| upstream.issue_failures = vec![(503, Some(0)); 4]);
    again(&admin, json!({})).await;
    assert_eq!(waiting(&app).len(), 3, "none was read: the first did not answer");
    assert_eq!(waiting(&app).iter().find(|(key, _)| *key == first).unwrap().1, "for the test");
    fake.take_requests();

    let next = again(&admin, json!({})).await;
    let order: Vec<String> = fake
        .take_requests()
        .iter()
        .filter_map(|request| request.split_once("/issue/WEB-").map(|(_, rest)| format!("WEB-{}", rest.split(['?', '/', ' ']).next().unwrap())))
        .collect();

    assert_eq!(order.last(), Some(&first), "the one that failed goes to the end of the line: {order:?} {next}");
    assert!(waiting(&app).is_empty(), "{next}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_of_an_import_that_remembered_nothing_goes_on_with_jira() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    app.write(hub_app::Actor::system("test"), |tx| Ok(tx.execute("UPDATE jira_sprint SET snapshot = NULL", [])?)).unwrap();
    fake.with(|upstream| {
        for sprint in &mut upstream.projects[0].sprints {
            match sprint.id {
                42 => sprint.state = "closed".into(),
                43 => sprint.state = "active".into(),
                _ => {}
            }
        }
    });

    let job = again(&admin, json!({})).await;

    assert_eq!((sprint(&app, "Sprint 2").0.as_str(), sprint(&app, "Sprint 3").0.as_str()), ("closed", "active"), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_of_another_issue_is_not_taken_for_one_deleted_here() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    // The id of a deleted comment, given out again before anything here noticed.
    let id: i64 = app
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT c.id FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = 'WEB-2' ORDER BY c.id LIMIT 1",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();

    app.write(hub_app::Actor::system("test"), |tx| {
        Ok(tx.execute("UPDATE comment SET issue_id = (SELECT id FROM issue WHERE key = 'WEB-7'), body = 'Another' WHERE id = ?1", [id])?)
    })
    .unwrap();
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.updated = local("04-02T10:00");
        issue.comments[0].updated = local("04-02T10:00");
        issue.comments[0].body = fake::Text::plain("Edited in Jira");
    });
    again(&admin, json!({ "overwriteLocal": true })).await;

    let body: String = app.read(|connection| Ok(connection.query_row("SELECT body FROM comment WHERE id = ?1", [id], |row| row.get(0))?)).unwrap();

    assert_eq!(body, "Another");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_file_does_not_undo_what_jira_has_since() {
    let Setup { app, admin, fake, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;
    fake.with(|upstream| {
        let issue = upstream.issue("WEB-2");

        issue.summary = "Changed in Jira".into();
        issue.updated = local("04-02T10:00");
    });
    again(&admin, json!({})).await;

    let job = from_file(
        &admin,
        "old.csv",
        "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-2,From the file,Story,Done,2024-02-21 09:00,08/Mar/24 12:00 PM\n",
    )
    .await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("Changed in Jira"), "{job}");
    assert_eq!(remote_updated(&app, "WEB-2").as_deref(), Some(utc("04-02T10:00").as_str()), "{job}");
    assert_eq!(notes(&job, "skipped").len(), 1, "{job}");

    // One that is newer whatever zone its times are in still counts.
    let job = from_file(
        &admin,
        "new.csv",
        "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-2,From the file,Story,Done,2024-02-21 09:00,08/Apr/24 12:00 PM\n",
    )
    .await;

    assert_eq!(summary(&app, "WEB-2").as_deref(), Some("From the file"), "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_earlier_import_left_wrong_is_mended() {
    let Setup { app, admin, .. } = connected(small(true)).await;

    again(&admin, json!({})).await;

    let of = |key: &str| format!("(SELECT c.id FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = '{key}' ORDER BY c.id LIMIT 1)");
    let pointed = |app: &App| count(app, "SELECT count(*) FROM jira_item WHERE kind = 'comment' AND local_id != 0");
    let before = pointed(&app);

    assert_eq!(before, 3);
    sql(&app, &format!("UPDATE jira_item SET local_id = 999999 WHERE kind = 'comment' AND local_id = {}", of("WEB-2")));
    sql(&app, &format!("UPDATE jira_item SET issue_id = (SELECT id FROM issue WHERE key = 'WEB-7') WHERE kind = 'comment' AND local_id = (SELECT max(local_id) FROM jira_item WHERE kind = 'comment' AND local_id != 999999)"));
    assert!(cursor(&app).is_some());

    sql(&app, hub_mod_jira::MEND_IMPORTS);

    assert_eq!(pointed(&app), before - 2);
    assert!(count(&app, "SELECT count(*) FROM jira_item WHERE kind = 'worklog' AND local_id != 0") > 0, "what is in its place stays");
    assert_eq!(cursor(&app), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_made_while_another_project_was_imported_is_kept() {
    for (project, kept) in [("OPS", "LOCAL edit"), ("web", "Edited in Jira")] {
        let Setup { app, admin, fake, .. } = connected(small(true)).await;

        again(&admin, json!({})).await;

        let comment = count(&app, "SELECT c.id FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.key = 'WEB-2' ORDER BY c.id LIMIT 1");

        edit_between_imports(&app, &admin, comment, "LOCAL edit");
        // An import from before it remembered what it wrote; another ran when this was edited.
        sql(
            &app,
            &format!(
                "UPDATE jira_item SET body_digest = NULL;
                 DELETE FROM jira_job;
                 INSERT INTO jira_job (kind, project_key, state, created_at, finished_at, org_id, project_id)
                     SELECT 'import', '{project}', 'done', updated_at, updated_at, 1,
                         (SELECT id FROM project WHERE key = '{project}' COLLATE NOCASE AND org_id = 1) FROM comment WHERE id = {comment};"
            ),
        );
        fake.with(|upstream| {
            let issue = upstream.issue("WEB-2");

            issue.updated = local("04-02T10:00");
            issue.comments[0].updated = local("04-02T10:00");
            issue.comments[0].body = fake::Text::plain("Edited in Jira");
        });
        again(&admin, json!({})).await;

        assert_eq!(bodies(&app, "WEB-2")[0], kept, "{project}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_of_the_history_is_known_by_its_id() {
    let mut upstream = small(true);

    // Jira translates the names of statuses, and not those in the changelog.
    for entry in &mut upstream.issue("WEB-2").history {
        for item in entry.items.iter_mut().filter(|item| item.0 == "status") {
            item.2 = item.2.as_ref().map(|name| format!("{name} in English"));
            item.4 = item.4.as_ref().map(|name| format!("{name} in English"));
        }
    }

    let Setup { app, admin, .. } = connected(upstream).await;
    let job = again(&admin, json!({})).await;

    assert_eq!(count(&app, "SELECT count(*) FROM status WHERE name LIKE '%in English'"), 0, "{job}");
    assert!(steps(&app, "WEB-2").iter().any(|(step, _)| step == "Open>In Progress"), "{:?}", steps(&app, "WEB-2"));
}
