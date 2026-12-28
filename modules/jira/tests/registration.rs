//! Each organization's Jira registers its dynamic webhooks through its Atlassian connection and
//! refreshes them before Jira lets them run out after 30 days (TEAM-57), against the fake Jira
//! and the stand-in for Atlassian: what is registered and with which filter and events, refreshing,
//! registering again when the projects change or Jira lost them, removal on disconnect, failures
//! that are stored while the pull goes on, a grant that can no longer be used, and another
//! organization on the same site that nothing here touches.
mod common;

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use common::fake::FakeWebhook;
use common::{connected, other_company, small, Client, Setup, CLOUD_ID, SITE};
use hub_app::db::query_one;
use hub_app::services::atlassian::{self, SCOPES, WEBHOOK_SCOPE};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::services::projects::{create_project, NewProject};
use hub_app::{Actor, App, Module};
use hub_core::Id;
use hub_mod_jira::registration::{self, DELIVERY_PATH, ISSUE_EVENTS, SITE_EVENTS};
use hub_mod_jira::{write_back, JiraModule};
use serde_json::{json, Value};
use tokio::sync::Notify;

const DELIVERIES: &str = "http://localhost/hooks/jira/events";
/// The filters of WEB alone, and of OPS and WEB: keys always quoted.
const WEB_ONLY: &str = r#"project IN ("WEB")"#;
const OPS_AND_WEB: &str = r#"project IN ("OPS", "WEB")"#;
/// The filter of organization 2's own project on the same site.
const THEIRS_ONLY: &str = r#"project IN ("THR")"#;
const CHOOSING: &str = "An owner still has to choose the Atlassian site of this organization";
const REFUSED: &str = "Jira refused the change; the token's account may not be allowed to make it";
const OWNER_LEFT: &str = "The owner who connected Atlassian is no longer in this organization, so Jira's webhooks stopped; an owner connects to Atlassian again";
const NO_WEBHOOK_SCOPE: &str = "Reconnect to Atlassian to grant manage:jira-webhook: the organization's connection was made before Jira's webhooks needed it";
const BROKEN: &str = "The connection to Atlassian has stopped working; an owner of the organization connects it again";

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

fn number(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn execute(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap();
}

/// The webhook requests the fake Jira got since the last call, as `METHOD path`, with the bodies
/// of the changes.
fn webhook_calls(setup: &Setup) -> Vec<String> {
    setup.fake.take_requests().into_iter().filter(|request| request.contains("/webhook")).collect()
}

fn bodies(setup: &Setup, call: &str) -> Vec<Value> {
    setup.fake.with(|upstream| upstream.writes.iter().filter(|(made, _)| made.starts_with(call)).map(|(_, body)| body.clone()).collect())
}

fn webhooks(setup: &Setup) -> Vec<FakeWebhook> {
    setup.fake.with(|upstream| upstream.webhooks.clone())
}

/// What organization `org` stores of its webhooks: ids, filters, error.
fn stored(app: &App, org: Id) -> Option<(Vec<i64>, String, Option<String>)> {
    app.read(|connection| {
        query_one(connection, "SELECT webhook_ids, jql, error FROM jira_webhook WHERE org_id = ?1", [org], |row| {
            let ids: String = row.get(0)?;

            Ok((serde_json::from_str(&ids).unwrap(), row.get(1)?, row.get(2)?))
        })
    })
    .unwrap()
}

fn expires(app: &App, org: Id) -> DateTime<Utc> {
    let at = text(app, &format!("SELECT expires_at FROM jira_webhook WHERE org_id = {org}")).expect("an expiry");

    DateTime::parse_from_rfc3339(&at).unwrap().with_timezone(&Utc)
}

/// The organization's log entries about Jira's webhooks: from and to.
fn logged(app: &App, org: Id) -> Vec<(Value, Value)> {
    let entries: Vec<String> = app
        .read(|connection| {
            hub_app::db::query_all(
                connection,
                "SELECT detail FROM org_audit WHERE org_id = ?1 AND kind = 'settings.changed' AND target_label = 'jira' AND actor_label = 'Jira' ORDER BY id",
                [org],
                |row| row.get(0),
            )
        })
        .unwrap();

    entries
        .iter()
        .map(|detail| {
            let detail: Value = serde_json::from_str(detail).unwrap();
            let change = &detail["changes"]["jira:webhook"];

            (change["from"].clone(), change["to"].clone())
        })
        .collect()
}

/// One look of the worker at organization `org`, at `now`.
async fn reconcile_at(app: &App, org: Id, now: DateTime<Utc>) {
    let app = app.clone();

    tokio::task::spawn_blocking(move || registration::reconcile(&app, org, now).unwrap()).await.unwrap()
}

async fn reconcile(app: &App, org: Id) {
    reconcile_at(app, org, Utc::now()).await
}

/// A project of `owner`'s organization with key `key`, tied to Jira's project `remote` of `site`.
fn tie(app: &App, owner: &Client, key: &str, remote: &str, site: &str) -> Id {
    let new = NewProject {
        key: key.to_string(),
        name: key.to_string(),
        description: String::new(),
        board_mode: None,
        is_private: false,
        lead_id: None,
        template: None,
        language: None,
    };

    app.write(owner.user.actor(), |tx| {
        let id = create_project(tx, &owner.user, &new)?.summary.id;

        tx.execute("INSERT INTO jira_project (project_id, remote_key, base_url) VALUES (?1, ?2, ?3)", (id, remote, site))?;

        Ok(id)
    })
    .unwrap()
}

/// Organization `org` connected to Atlassian by `by`, as their consent leaves it.
fn connect(setup: &Setup, org: Id, by: Id) {
    setup.connect_atlassian(org, CLOUD_ID, SITE, "at-1");
    execute(&setup.app, &format!("UPDATE atlassian_connection SET connected_by = {by} WHERE org_id = {org}"));
}

/// The small project's Jira; organization 1 connected to Atlassian by its owner Ada, and WEB
/// imported through it, its changes not sent to Jira; nothing asked of Jira's webhooks yet.
async fn imported() -> Setup {
    let setup = connected(small(true)).await;

    connect(&setup, FIRST_ORG, setup.admin.user.id);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    setup.fake.take_requests();

    setup
}

/// Organization 1's webhooks registered.
async fn registered() -> Setup {
    let setup = imported().await;

    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(stored(&setup.app, FIRST_ORG).map(|(ids, _, error)| (ids.len(), error)), Some((1, None)));
    webhook_calls(&setup);

    setup
}

#[tokio::test]
async fn a_connected_organization_registers_one_webhook_for_its_tied_projects() {
    let setup = imported().await;

    // Neither a project from a file (no site to compare) nor one of another site is in the filter.
    tie(&setup.app, &setup.admin, "CSV", "CSV", "");
    tie(&setup.app, &setup.admin, "ELS", "ELS", "https://elsewhere.atlassian.net");
    // Before the worker looks, the settings say it is coming.
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "pending");

    reconcile(&setup.app, FIRST_ORG).await;

    let made = webhooks(&setup);

    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!((made[0].url.as_str(), made[0].jql.as_str()), (DELIVERIES, WEB_ONLY));
    assert!(DELIVERIES.ends_with(DELIVERY_PATH));

    for event in ISSUE_EVENTS.iter().chain(SITE_EVENTS) {
        assert!(made[0].events.iter().any(|made| made == event), "{event} in {:?}", made[0].events);
    }

    // Through the connection, with its token.
    assert!(webhook_calls(&setup).iter().all(|call| call.contains(&format!("/ex/jira/{CLOUD_ID}/rest/api/3/webhook"))));
    // WEB does not send its changes to Jira: covered all the same.
    assert_eq!(number(&setup.app, "SELECT write_back FROM jira_project p JOIN project q ON q.id = p.project_id WHERE q.key = 'WEB'"), 0);
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![made[0].id], WEB_ONLY.to_string(), None)));
    assert_eq!(number(&setup.app, "SELECT registered_by FROM jira_webhook"), setup.admin.user.id);
    assert!((expires(&setup.app, FIRST_ORG) - (Utc::now() + Duration::days(30))).num_minutes().abs() < 5);
    assert_eq!(logged(&setup.app, FIRST_ORG), vec![(Value::Null, json!(WEB_ONLY))]);

    let status = setup.admin.get("/jira/settings").await["webhook"].clone();

    assert_eq!((status["state"].as_str(), status["projects"].as_i64(), status["leftOut"].as_i64()), (Some("registered"), Some(1), Some(0)), "{status}");
    assert_eq!((status["registeredBy"].as_str(), status["error"].as_str()), (Some("Ada Admin"), None));

    // Looked at again, nothing is asked of Jira.
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(webhooks(&setup).len(), 1);
}

#[tokio::test]
async fn webhooks_are_refreshed_a_week_before_they_run_out() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;

    // Twenty days left: nothing to do.
    execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", (Utc::now() + Duration::days(20)).to_rfc3339()));
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhook_calls(&setup), Vec::<String>::new());

    // Three left: Jira is asked whether it still has them, and to extend them.
    execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", (Utc::now() + Duration::days(3)).to_rfc3339()));
    setup.fake.with(|upstream| upstream.webhooks[0].expires = Utc::now() + Duration::days(3));
    reconcile(&setup.app, FIRST_ORG).await;

    let calls = webhook_calls(&setup);

    assert!(calls[0].starts_with("GET ") && calls[1].starts_with("PUT ") && calls[1].ends_with("/rest/api/3/webhook/refresh"), "{calls:?}");
    assert_eq!(calls.len(), 2);
    assert_eq!(bodies(&setup, "PUT"), vec![json!({ "webhookIds": [id] })]);
    assert!((expires(&setup.app, FIRST_ORG) - (Utc::now() + Duration::days(30))).num_minutes().abs() < 5);
    assert!(webhooks(&setup)[0].expires > Utc::now() + Duration::days(29));
    // The same webhook, and nothing for the log.
    assert_eq!(stored(&setup.app, FIRST_ORG).unwrap().0, vec![id]);
    assert_eq!(logged(&setup.app, FIRST_ORG).len(), 1);
}

#[tokio::test]
async fn webhooks_jira_no_longer_has_are_registered_again() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;

    setup.fake.with(|upstream| upstream.webhooks.clear());
    execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", (Utc::now() + Duration::days(2)).to_rfc3339()));
    reconcile(&setup.app, FIRST_ORG).await;

    let made = webhooks(&setup);

    assert_eq!(made.len(), 1);
    assert_ne!(made[0].id, id);
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![made[0].id], WEB_ONLY.to_string(), None)));
    // The old id was let go of first: Jira ignores it.
    assert_eq!(bodies(&setup, "DELETE"), vec![json!({ "webhookIds": [id] })]);
}

#[tokio::test]
async fn a_refresh_that_fails_for_a_moment_shows_live_webhooks_as_registered_until_they_run_out() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;
    let settings = || async { setup.admin.get("/jira/settings").await["webhook"].clone() };

    // Three days left, and Jira refuses the refresh itself.
    let left = Utc::now() + Duration::days(3);
    execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", left.to_rfc3339()));
    setup.fake.with(|upstream| {
        upstream.webhooks[0].expires = left;
        upstream.forbidden = vec!["/rest/api/3/webhook/refresh".to_string()];
    });
    let now = Utc::now();
    reconcile_at(&setup.app, FIRST_ORG, now).await;

    // The failure is stored and tried again, but the webhooks still send: not shown as failed.
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), Some(REFUSED.to_string()))));
    let status = settings().await;
    assert_eq!((status["state"].as_str(), status["error"].clone(), status["retrying"].as_str()), (Some("registered"), Value::Null, Some(REFUSED)), "{status}");
    assert!(status["expiresAt"].is_string(), "{status}");

    // An hour later Jira does not even list them: the same.
    setup.fake.with(|upstream| upstream.forbidden = vec!["/rest/api/3/webhook".to_string()]);
    webhook_calls(&setup);
    reconcile_at(&setup.app, FIRST_ORG, now + Duration::minutes(61)).await;
    assert!(webhook_calls(&setup).iter().any(|call| call.starts_with("GET ")), "the listing was asked for");
    let (ids, _, error) = stored(&setup.app, FIRST_ORG).unwrap();
    assert_eq!(ids, vec![id]);
    let status = settings().await;
    assert_eq!((status["state"].as_str(), status["error"].clone()), (Some("registered"), Value::Null), "{status}");
    assert_eq!(status["retrying"].as_str(), error.as_deref());
    assert!(error.is_some());

    // Once they have run out, they are failed: Jira is read on a timer.
    execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", (Utc::now() - Duration::minutes(1)).to_rfc3339()));
    let status = settings().await;
    assert_eq!((status["state"].as_str(), status["error"].as_str(), status["retrying"].clone()), (Some("failed"), error.as_deref(), Value::Null), "{status}");

    // Jira takes the refresh again: registered, with nothing to note.
    setup.fake.with(|upstream| upstream.forbidden.clear());
    reconcile_at(&setup.app, FIRST_ORG, now + Duration::hours(3)).await;
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), None)));
    let status = settings().await;
    assert_eq!((status["state"].as_str(), status["retrying"].clone()), (Some("registered"), Value::Null), "{status}");
}

#[tokio::test]
async fn webhooks_jira_no_longer_lists_are_failed_even_when_registering_them_again_fails() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;

    // Jira lost them, and refuses to delete the old id before new ones are made.
    execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", (Utc::now() + Duration::days(2)).to_rfc3339()));
    setup.fake.with(|upstream| {
        upstream.webhooks.clear();
        upstream.forbidden = vec!["DELETE /rest/api/3/webhook".to_string()];
    });
    reconcile(&setup.app, FIRST_ORG).await;

    assert!(webhooks(&setup).is_empty(), "nothing made while the old one was not deleted");
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), Some(REFUSED.to_string()))));
    // Not kept alive any more: Jira said they are gone.
    assert_eq!(text(&setup.app, "SELECT expires_at FROM jira_webhook"), None);
    let status = setup.admin.get("/jira/settings").await["webhook"].clone();
    assert_eq!((status["state"].as_str(), status["error"].as_str(), status["retrying"].clone()), (Some("failed"), Some(REFUSED), Value::Null), "{status}");
}

#[tokio::test]
async fn a_new_address_of_the_instance_registers_them_again() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;
    let url = |app: &App| text(app, "SELECT url FROM jira_webhook");

    assert_eq!(url(&setup.app).as_deref(), Some(DELIVERIES));

    // Registered while the instance had another address.
    execute(&setup.app, "UPDATE jira_webhook SET url = 'https://old.example/hooks/jira/events'");
    reconcile(&setup.app, FIRST_ORG).await;

    let made = webhooks(&setup);

    assert_eq!(made.len(), 1);
    assert_ne!(made[0].id, id);
    assert_eq!(made[0].url, DELIVERIES);
    assert_eq!(bodies(&setup, "DELETE"), vec![json!({ "webhookIds": [id] })]);
    assert_eq!(url(&setup.app).as_deref(), Some(DELIVERIES));
}

#[tokio::test]
async fn webhooks_jira_made_only_some_of_after_a_lost_answer_are_registered_again() {
    let setup = imported().await;

    // Keys long enough for two webhooks.
    for letter in 'A'..='L' {
        tie(&setup.app, &setup.admin, &format!("K{letter}"), &format!("{}{letter}", "R".repeat(190)), SITE);
    }

    // Jira makes the first and refuses the second for its limit, and the answer is lost.
    setup.fake.with(|upstream| {
        upstream.webhook_limit = 1;
        upstream.lost_answers = vec!["/rest/api/3/webhook".to_string()];
    });
    let now = Utc::now();
    reconcile_at(&setup.app, FIRST_ORG, now).await;

    let (ids, _, error) = stored(&setup.app, FIRST_ORG).unwrap();
    assert_eq!(ids, webhooks(&setup).iter().map(|webhook| webhook.id).collect::<Vec<_>>());
    assert_eq!((ids.len(), error.as_deref()), (1, Some("Jira registered only 1 of 2 webhooks")));
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "failed");

    // An hour later, with room at Jira: both, the one taken over deleted first.
    setup.fake.with(|upstream| upstream.webhook_limit = 5);
    reconcile_at(&setup.app, FIRST_ORG, now + Duration::hours(2)).await;

    let (again, _, error) = stored(&setup.app, FIRST_ORG).unwrap();
    assert_eq!((again.len(), error), (2, None));
    assert_eq!(webhooks(&setup).len(), 2);
    assert_eq!(bodies(&setup, "DELETE"), vec![json!({ "webhookIds": ids })]);
}

#[tokio::test]
async fn a_change_of_the_tied_projects_registers_them_again_and_none_left_removes_them() {
    let setup = registered().await;
    let first = webhooks(&setup)[0].id;

    tie(&setup.app, &setup.admin, "OPS", "OPS", SITE);
    reconcile(&setup.app, FIRST_ORG).await;

    let made = webhooks(&setup);

    assert_eq!(made.len(), 1, "the old one went: {made:?}");
    assert_eq!(made[0].jql, OPS_AND_WEB);
    assert_eq!(bodies(&setup, "DELETE"), vec![json!({ "webhookIds": [first] })]);
    assert_eq!(stored(&setup.app, FIRST_ORG).unwrap().0, vec![made[0].id]);

    // The module switched off for OPS: OPS is no longer covered.
    let ops: Id = number(&setup.app, "SELECT id FROM project WHERE key = 'OPS'");
    execute(&setup.app, &format!("INSERT INTO project_module_off (project_id, module_id) VALUES ({ops}, 'jira')"));
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhooks(&setup).iter().map(|webhook| webhook.jql.as_str()).collect::<Vec<_>>(), vec![WEB_ONLY]);

    // WEB let go of: nothing is tied any more, so nothing is registered.
    setup.admin.post("/jira/projects/WEB/release", json!({})).await;
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhooks(&setup), Vec::new());
    assert_eq!(stored(&setup.app, FIRST_ORG), None);
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "polling");
    assert_eq!(
        logged(&setup.app, FIRST_ORG),
        vec![
            (Value::Null, json!(WEB_ONLY)),
            (json!(WEB_ONLY), json!(OPS_AND_WEB)),
            (json!(OPS_AND_WEB), json!(WEB_ONLY)),
            (json!(WEB_ONLY), Value::Null),
        ]
    );
}

#[tokio::test]
async fn disconnecting_deletes_the_webhooks_while_the_connection_still_works() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;

    // As the route does: the modules first, holding what they answer, then the connection goes.
    let app = setup.app.clone();
    tokio::task::spawn_blocking(move || {
        let held = JiraModule.atlassian_disconnecting(&app, FIRST_ORG);
        app.db.write(|tx| atlassian::disconnect(tx, &Actor::system("tests"), FIRST_ORG)).unwrap();
        drop(held);
    })
    .await
    .unwrap();

    assert_eq!(webhooks(&setup), Vec::new());
    assert_eq!(bodies(&setup, "DELETE"), vec![json!({ "webhookIds": [id] })]);
    assert_eq!(stored(&setup.app, FIRST_ORG), None);
    assert_eq!(logged(&setup.app, FIRST_ORG).last(), Some(&(json!(WEB_ONLY), Value::Null)));

    // Nothing is left to do, and nothing is asked of Jira.
    webhook_calls(&setup);
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "polling");
}

#[tokio::test]
async fn a_refusal_is_stored_tried_again_an_hour_later_and_the_pull_goes_on() {
    let setup = imported().await;
    let web: Id = number(&setup.app, "SELECT id FROM project WHERE key = 'WEB'");

    execute(&setup.app, "UPDATE jira_project SET write_back = 1");
    setup.fake.with(|upstream| upstream.forbidden = vec!["/rest/api/3/webhook".to_string()]);
    reconcile(&setup.app, FIRST_ORG).await;

    assert_eq!(stored(&setup.app, FIRST_ORG), Some((Vec::new(), WEB_ONLY.to_string(), Some(REFUSED.to_string()))));

    let status = setup.admin.get("/jira/settings").await["webhook"].clone();
    assert_eq!((status["state"].as_str(), status["error"].as_str()), (Some("failed"), Some(REFUSED)));
    // The pull of the project is as it was: due, and nothing noted against it.
    assert_eq!(write_back::due_now(&setup.app, &HashMap::new()), vec![web]);
    assert_eq!(text(&setup.app, "SELECT write_back_error FROM jira_project"), None);
    assert_eq!(logged(&setup.app, FIRST_ORG), Vec::new());

    // Not tried again at once ...
    webhook_calls(&setup);
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhook_calls(&setup), Vec::<String>::new());

    // ... but an hour later, and once Jira takes it, it is registered.
    setup.fake.with(|upstream| upstream.forbidden.clear());
    reconcile_at(&setup.app, FIRST_ORG, Utc::now() + Duration::minutes(61)).await;
    assert_eq!(stored(&setup.app, FIRST_ORG).map(|(ids, _, error)| (ids.len(), error)), Some((1, None)));
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "registered");
}

#[tokio::test]
async fn what_jira_refuses_of_a_registration_is_stored_in_its_words() {
    let setup = imported().await;

    setup.fake.with(|upstream| upstream.refused_filters = vec!["WEB".to_string()]);
    reconcile(&setup.app, FIRST_ORG).await;

    let (ids, _, error) = stored(&setup.app, FIRST_ORG).unwrap();

    assert_eq!(ids, Vec::<i64>::new());
    assert_eq!(error.as_deref(), Some("Jira did not register the webhooks: The value 'WEB' does not exist for the field 'project'."));
}

#[tokio::test]
async fn a_grant_that_can_no_longer_be_used_stops_the_webhooks_until_an_owner_connects_again() {
    let setup = imported().await;

    // Made by Marek, who then leaves the organization.
    execute(&setup.app, &format!("UPDATE atlassian_connection SET connected_by = {}", setup.member.user.id));
    reconcile(&setup.app, FIRST_ORG).await;
    let id = webhooks(&setup)[0].id;
    webhook_calls(&setup);

    let marek = setup.member.user.id;
    setup.app.write(setup.admin.user.actor(), |tx| hub_app::services::membership::remove(tx, FIRST_ORG, marek)).unwrap();
    reconcile(&setup.app, FIRST_ORG).await;

    assert_eq!(webhook_calls(&setup), Vec::<String>::new(), "nothing is asked with the grant of somebody who left");
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), Some(OWNER_LEFT.to_string()))));

    let status = setup.admin.get("/jira/settings").await["webhook"].clone();
    assert_eq!((status["state"].as_str(), status["error"].as_str()), (Some("failed"), Some(OWNER_LEFT)));

    // Ada connects again: they are registered anew with her grant, the old ones let go of. The
    // fake lets her token delete Marek's webhook; whether Jira lets one person delete another's
    // is not documented, and what it does not delete it lets run out.
    execute(
        &setup.app,
        &format!("UPDATE atlassian_connection SET connected_by = {}, connected_at = '{}'", setup.admin.user.id, Utc::now().to_rfc3339()),
    );
    reconcile(&setup.app, FIRST_ORG).await;

    let made = webhooks(&setup);
    assert_eq!(made.len(), 1);
    assert_ne!(made[0].id, id);
    assert_eq!(stored(&setup.app, FIRST_ORG).map(|(_, _, error)| error), Some(None));
    assert_eq!(number(&setup.app, "SELECT registered_by FROM jira_webhook"), setup.admin.user.id);
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "registered");

    // A broken connection, or one waiting for its site: the same, nothing asked of Jira.
    webhook_calls(&setup);
    setup.atlassian_state(FIRST_ORG, "broken");
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["error"], BROKEN);
}

#[tokio::test]
async fn a_reconnect_that_waits_for_its_site_keeps_the_webhooks_and_says_why() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;

    // Ada connects again with an account that reaches two sites: the connection as Atlassian's
    // callback leaves it (services/atlassian.rs, `finish`), with no site yet.
    let sites = json!([
        { "cloudId": CLOUD_ID, "name": "Acme", "url": SITE },
        { "cloudId": "cloud-other", "name": "Other", "url": "https://other.atlassian.net" },
    ]);
    let ada = setup.admin.user.id;
    setup
        .app
        .db
        .write(|tx| {
            Ok(tx.execute(
                "UPDATE atlassian_connection SET state = 'choosing', cloud_id = NULL, site_url = NULL, site_name = NULL, sites = ?1,
                     connected_by = ?2, connected_at = ?3 WHERE org_id = 1",
                (sites.to_string(), ada, Utc::now().to_rfc3339()),
            )?)
        })
        .unwrap();
    reconcile(&setup.app, FIRST_ORG).await;

    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), Some(CHOOSING.to_string()))));
    assert_eq!(logged(&setup.app, FIRST_ORG).len(), 1, "they are not logged as gone");

    let status = setup.admin.get("/jira/settings").await["webhook"].clone();
    assert_eq!((status["state"].as_str(), status["error"].as_str()), (Some("failed"), Some(CHOOSING)));

    // She picks the same site: the same webhook is refreshed, none made twice.
    setup.app.db.write(|tx| atlassian::choose_site(tx, &Actor::system("tests"), FIRST_ORG, CLOUD_ID)).unwrap();

    // Until then the reason stays a failure, not a refresh that is tried again, though the
    // webhook is the wanted one and still sends.
    let status = setup.admin.get("/jira/settings").await["webhook"].clone();
    assert_eq!((status["state"].as_str(), status["error"].as_str(), status["retrying"].clone()), (Some("failed"), Some(CHOOSING), Value::Null), "{status}");

    reconcile(&setup.app, FIRST_ORG).await;

    assert!(webhook_calls(&setup).iter().all(|call| !call.starts_with("POST") && !call.starts_with("DELETE")));
    assert_eq!(webhooks(&setup).iter().map(|webhook| webhook.id).collect::<Vec<_>>(), vec![id]);
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), None)));
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "registered");
}

#[tokio::test]
async fn a_connection_made_before_the_webhook_permission_reaches_jira_and_asks_for_a_reconnect() {
    let setup = imported().await;
    let without: Vec<&str> = SCOPES.iter().copied().filter(|scope| *scope != WEBHOOK_SCOPE).collect();

    execute(&setup.app, &format!("UPDATE atlassian_connection SET scopes = '{}'", without.join(" ")));
    reconcile(&setup.app, FIRST_ORG).await;

    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(stored(&setup.app, FIRST_ORG), None);

    let settings = setup.admin.get("/jira/settings").await;

    // Jira itself still goes through the connection.
    assert_eq!((settings["source"].as_str(), settings["missingScopes"].clone()), (Some("atlassian"), json!([])));
    assert_eq!((settings["webhook"]["state"].as_str(), settings["webhook"]["error"].as_str()), (Some("failed"), Some(NO_WEBHOOK_SCOPE)));
}

#[tokio::test]
async fn jira_data_center_keeps_being_read_on_a_timer() {
    let setup = connected(small(false)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    setup.fake.take_requests();
    reconcile(&setup.app, FIRST_ORG).await;

    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(stored(&setup.app, FIRST_ORG), None);
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["state"], "polling");
}

#[tokio::test]
async fn another_organization_on_the_same_site_keeps_its_webhooks() {
    let setup = imported().await;
    let olga = other_company(&setup.app, "Olga Other");

    // Organization 2 is connected to the same site (by a person with the same Atlassian account).
    connect(&setup, 2, olga.user.id);
    tie(&setup.app, &olga, "THEIRS", "WEB", SITE);
    reconcile(&setup.app, 2).await;
    let theirs = stored(&setup.app, 2).expect("their registration");

    assert_eq!(theirs.0.len(), 1);

    // Organization 1's registration is lost on the way back: what Jira made is found again, and
    // the identical one of organization 2 is not taken for it.
    setup.fake.with(|upstream| upstream.lost_answers = vec!["/rest/api/3/webhook".to_string()]);
    reconcile(&setup.app, FIRST_ORG).await;
    let ours = stored(&setup.app, FIRST_ORG).expect("our registration");

    assert_eq!(webhooks(&setup).len(), 2, "made once: {:?}", webhooks(&setup));
    assert_eq!(ours.0.len(), 1);
    assert_ne!(ours.0, theirs.0);
    assert_eq!(ours.2, None);

    // Organization 1 registers again, then disconnects: organization 2's webhook is never touched.
    tie(&setup.app, &setup.admin, "OPS", "OPS", SITE);
    reconcile(&setup.app, FIRST_ORG).await;

    let app = setup.app.clone();
    tokio::task::spawn_blocking(move || {
        let held = JiraModule.atlassian_disconnecting(&app, FIRST_ORG);
        app.db.write(|tx| atlassian::disconnect(tx, &Actor::system("tests"), FIRST_ORG)).unwrap();
        drop(held);
    })
    .await
    .unwrap();

    for (_, body) in setup.fake.with(|upstream| upstream.writes.clone()).iter().filter(|(call, _)| call.starts_with("DELETE")) {
        assert!(!body["webhookIds"].as_array().unwrap().contains(&json!(theirs.0[0])), "{body}");
    }

    assert_eq!(webhooks(&setup).iter().map(|webhook| webhook.id).collect::<Vec<_>>(), theirs.0);
    assert_eq!(stored(&setup.app, 2), Some(theirs));
    assert!(logged(&setup.app, 2).len() == 1, "only their own registration is in their log");
}

#[tokio::test]
async fn ids_of_another_site_are_never_sent_to_this_one() {
    let setup = imported().await;
    let olga = other_company(&setup.app, "Olga Other");

    // Organization 2 has webhook X on this site, for a project of its own.
    connect(&setup, 2, olga.user.id);
    tie(&setup.app, &olga, "THEIRS", "THR", SITE);
    reconcile(&setup.app, 2).await;
    let theirs = stored(&setup.app, 2).unwrap().0;

    // Each organization's filter names its own projects only.
    reconcile(&setup.app, FIRST_ORG).await;
    assert_eq!(stored(&setup.app, FIRST_ORG).unwrap().1, WEB_ONLY);
    assert_eq!(stored(&setup.app, 2).unwrap().1, THEIRS_ONLY);
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["projects"], 1);

    tie(&setup.app, &setup.admin, "OPS", "OPS", SITE);
    reconcile(&setup.app, FIRST_ORG).await;
    reconcile(&setup.app, 2).await;
    assert_eq!(stored(&setup.app, FIRST_ORG).unwrap().1, OPS_AND_WEB);
    assert_eq!(setup.admin.get("/jira/settings").await["webhook"]["projects"], 2);
    assert_eq!(stored(&setup.app, 2), Some((theirs.clone(), THEIRS_ONLY.to_string(), None)));
    setup.fake.with(|upstream| upstream.writes.clear());

    // Organization 1 registered on another site, where its webhook happens to have the same id;
    // then an owner connected it to this site.
    let stale = |app: &App| {
        execute(
            app,
            &format!(
                "INSERT INTO jira_webhook (org_id, cloud_id, webhook_ids, jql, expires_at, registered_by, registered_at)
                 VALUES (1, 'cloud-old', '[{}]', 'project IN (WEB)', '{}', {}, '2026-12-01T00:00:00Z')
                 ON CONFLICT (org_id) DO UPDATE SET cloud_id = excluded.cloud_id, webhook_ids = excluded.webhook_ids",
                theirs[0],
                (Utc::now() + Duration::days(20)).to_rfc3339(),
                setup.admin.user.id
            ),
        )
    };

    stale(&setup.app);
    reconcile(&setup.app, FIRST_ORG).await;

    let ours = stored(&setup.app, FIRST_ORG).unwrap().0;
    assert_eq!(ours.len(), 1);
    assert_ne!(ours, theirs);

    // Disconnecting with such an id stored deletes nothing of theirs either.
    stale(&setup.app);
    let app = setup.app.clone();
    tokio::task::spawn_blocking(move || {
        let held = JiraModule.atlassian_disconnecting(&app, FIRST_ORG);
        app.db.write(|tx| atlassian::disconnect(tx, &Actor::system("tests"), FIRST_ORG)).unwrap();
        drop(held);
    })
    .await
    .unwrap();

    assert_eq!(bodies(&setup, "DELETE"), Vec::<Value>::new());
    assert!(webhooks(&setup).iter().any(|webhook| webhook.id == theirs[0]));
    assert_eq!(stored(&setup.app, 2).unwrap().0, theirs);
    assert_eq!(stored(&setup.app, FIRST_ORG), None);
}

#[tokio::test]
async fn a_reconnect_to_another_site_while_the_token_is_renewed_sends_nothing_there() {
    let setup = registered().await;
    let id = webhooks(&setup)[0].id;

    // A reason to register again, and an access token that is renewed first.
    tie(&setup.app, &setup.admin, "OPS", "OPS", SITE);
    execute(&setup.app, "UPDATE atlassian_connection SET expires_at = '2020-01-01T00:00:00Z'");
    let gate = Arc::new(Notify::new());
    setup.atlassian.state().refresh_gate = Some(gate.clone());

    let app = setup.app.clone();
    let looking = tokio::task::spawn_blocking(move || registration::reconcile(&app, FIRST_ORG, Utc::now()).unwrap());

    // While the renewal is on its way, an owner connects the organization to another site; the
    // fake Jira answers as that site from now on.
    setup.atlassian.renewals_asked(1).await;
    setup.connect_atlassian(FIRST_ORG, "cloud-other", "https://other.atlassian.net", "at-50");
    gate.notify_one();
    looking.await.unwrap();

    // Nothing planned for this site is asked of the other one: no ids of this site deleted there,
    // nothing registered there.
    assert_eq!(webhook_calls(&setup), Vec::<String>::new());
    assert_eq!(webhooks(&setup).iter().map(|webhook| webhook.id).collect::<Vec<_>>(), vec![id]);
    assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), None)));
}

#[tokio::test]
async fn an_organization_waiting_to_be_deleted_or_suspended_is_left_alone_until_that_is_over() {
    for column in ["delete_after", "suspended_at"] {
        let setup = registered().await;
        let id = webhooks(&setup)[0].id;

        // Its projects changed and its webhooks about to run out, while it waits to be deleted, or is
        // suspended.
        tie(&setup.app, &setup.admin, "OPS", "OPS", SITE);
        execute(&setup.app, &format!("UPDATE jira_webhook SET expires_at = '{}'", (Utc::now() + Duration::days(2)).to_rfc3339()));
        execute(&setup.app, &format!("UPDATE organization SET {column} = '2099-01-01T00:00:00.000Z' WHERE id = 1"));

        let app = setup.app.clone();
        tokio::task::spawn_blocking(move || registration::reconcile_all(&app, Utc::now())).await.unwrap();

        assert_eq!(webhook_calls(&setup), Vec::<String>::new(), "{column}");
        assert_eq!(stored(&setup.app, FIRST_ORG), Some((vec![id], WEB_ONLY.to_string(), None)), "{column}");
        assert_eq!(logged(&setup.app, FIRST_ORG).len(), 1);

        // Taken back, or restored: looked after again.
        execute(&setup.app, &format!("UPDATE organization SET {column} = NULL WHERE id = 1"));
        reconcile(&setup.app, FIRST_ORG).await;
        assert_eq!(stored(&setup.app, FIRST_ORG).unwrap().1, OPS_AND_WEB, "{column}");
    }
}
