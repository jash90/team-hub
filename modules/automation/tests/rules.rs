//! Saving and reading rules: what is refused, who may do it, and what the audit log says.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use hub_app::App;
use hub_core::ProjectRole;
use serde_json::{json, Value};

/// A project WEB with its owner, and a rule's input that is in order.
fn scene() -> (App, Client, Value) {
    let app = test_app();
    let ada = person(&app, "Ada", true);
    let web = project(&app, &ada, "WEB", false);
    let done = status(&app, web, "Done");
    let input = json!({
        "name": "  Close it  ", "trigger": { "kind": "statusChanged", "to": done }, "condition": " priority = 1 ",
        "actions": [{ "kind": "setStatus", "statusId": done }, { "kind": "addLabels", "labels": [" urgent ", "urgent"] }],
    });

    (app, ada, input)
}

fn with(input: &Value, field: &str, value: Value) -> Value {
    let mut input = input.clone();
    input[field] = value;

    input
}

#[tokio::test]
async fn a_rule_is_saved_changed_listed_and_deleted() {
    let (app, ada, input) = scene();
    let (status_code, saved) = ada.send(Method::POST, "/projects/WEB/rules", Some(input.clone())).await;

    assert_eq!(status_code, StatusCode::OK, "{saved}");
    assert_eq!((&saved["name"], &saved["condition"], &saved["enabled"]), (&json!("Close it"), &json!("priority = 1"), &json!(true)));
    assert_eq!(saved["trigger"], input["trigger"]);
    assert_eq!(saved["actions"][1], json!({ "kind": "addLabels", "labels": ["urgent"] }));
    assert_eq!((&saved["runAsId"], &saved["failures"], &saved["offReason"]), (&json!(ada.user.id), &json!(0), &Value::Null));
    assert_eq!(ada.get("/projects/WEB/rules").await, json!([saved]));

    // What is left out stays; whoever saves is whose rights the rule has from then on.
    let bob = person(&app, "Bob", true);
    let path = format!("/rules/{}", saved["id"]);
    let renamed = bob.patch(&path, json!({ "name": "Closing", "enabled": false })).await;

    assert_eq!((&renamed["name"], &renamed["enabled"], &renamed["runAsId"]), (&json!("Closing"), &json!(false), &json!(bob.user.id)));
    assert_eq!((&renamed["trigger"], &renamed["actions"], &renamed["condition"]), (&saved["trigger"], &saved["actions"], &saved["condition"]));

    let waiting = json!({ "kind": "fieldChanged", "fields": ["priority", "labels"] });
    assert_eq!(ada.patch(&path, json!({ "trigger": waiting })).await["trigger"], waiting);

    ada.delete(&path).await;
    assert_eq!(ada.get("/projects/WEB/rules").await, json!([]));
    assert_eq!(ada.refused(Method::PATCH, &path, Some(json!({}))).await, (StatusCode::NOT_FOUND, "Rule not found".into()));
}

#[tokio::test]
async fn a_rule_that_could_not_work_is_refused() {
    let (app, ada, input) = scene();
    let other = project(&app, &ada, "OPS", false);
    let foreign = status(&app, other, "Done");
    let stranger = person_in(&app, OTHER_ORG, "Eve", true);
    let long = "x".repeat(101);
    let cases = [
        ("name", json!(" "), "rule_name", "The rule needs a name"),
        ("name", json!(long), "rule_name", "The name is longer than 100 characters"),
        ("trigger", Value::Null, "rule_trigger", "The rule needs a trigger"),
        ("trigger", json!({ "kind": "statusChanged", "to": foreign }), "rule_trigger", "That status does not belong to this project"),
        ("trigger", json!({ "kind": "fieldChanged", "fields": [] }), "rule_trigger", "Choose at least one field for the rule to wait for"),
        ("actions", json!([]), "rule_actions", "The rule needs at least one action"),
        ("actions", json!([{ "kind": "setStatus", "statusId": foreign }]), "rule_status", "That status does not belong to this project"),
        ("actions", json!([{ "kind": "assign", "userId": stranger.user.id }]), "rule_assignee", "That person does not exist or is no longer active"),
        ("actions", json!([{ "kind": "setPriority", "priority": 9 }]), "rule_priority", "Priority goes from 1 (highest) to 5 (lowest)"),
        ("actions", json!([{ "kind": "addLabels", "labels": [] }]), "rule_add_labels", "Name at least one label"),
        ("actions", json!([{ "kind": "removeLabels", "labels": [" "] }]), "rule_remove_labels", "Name at least one label"),
        ("actions", json!([{ "kind": "addComment", "body": " " }]), "rule_comment", "The comment is empty"),
        ("actions", json!([{ "kind": "unassign" }, { "kind": "assignReporter" }]), "rule_actions", "A rule can set each thing only once"),
    ];

    // The code names the part of the rule that is wrong: the form shows the message there.
    for (field, value, code, message) in cases {
        let (status, refused) = ada.send(Method::POST, "/projects/WEB/rules", Some(with(&input, field, value.clone()))).await;
        assert_eq!((status, &refused["error"]["code"], &refused["error"]["message"]), (StatusCode::BAD_REQUEST, &json!(code), &json!(message)), "{field} = {value}");
    }

    assert_eq!(ada.get("/projects/WEB/rules").await, json!([]));
}

#[tokio::test]
async fn a_condition_that_cannot_be_understood_says_where() {
    let (_, ada, input) = scene();
    let (status, refused) = ada.send(Method::POST, "/projects/WEB/rules", Some(with(&input, "condition", json!("priority = 1 AND colour = red")))).await;

    assert_eq!((status, &refused["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("rule_condition")));
    assert!(refused["error"]["message"].as_str().is_some_and(|message| message.starts_with("The condition cannot be understood at character 18: ")), "{refused}");

    // A date out of reach (TEAM-217).
    let refused = ada.refused(Method::POST, "/projects/WEB/rules", Some(with(&input, "condition", json!("due > 99999999999999999w")))).await;
    let expected = "The condition cannot be understood at character 1: \"due\" needs a date such as 2026-11-30, -7d or startOfWeek()";
    assert_eq!(refused, (StatusCode::BAD_REQUEST, expected.to_string()));
}

#[tokio::test]
async fn a_rule_whose_status_is_gone_can_be_switched_off_but_not_on() {
    let (app, ada, _) = scene();
    let web: i64 = scalar(&app, "SELECT id FROM project WHERE key = 'WEB'", []);
    execute(&app, "INSERT INTO status (project_id, name, category, position) VALUES (?1, 'Parked', 'todo', 9)", [web]);
    let rule = ada.rule("WEB", json!({ "kind": "issueCreated" }), "", json!([{ "kind": "setStatus", "statusId": status(&app, web, "Parked") }])).await;
    let path = format!("/rules/{rule}");
    execute(&app, "DELETE FROM status WHERE name = 'Parked'", []);

    assert_eq!(ada.patch(&path, json!({ "enabled": false })).await["enabled"], json!(false));
    assert_eq!(
        ada.refused(Method::PATCH, &path, Some(json!({ "enabled": true }))).await,
        (StatusCode::BAD_REQUEST, "That status does not belong to this project".into())
    );
}

#[tokio::test]
async fn a_project_has_at_most_fifty_rules() {
    let (app, ada, input) = scene();
    let first = ada.rule("WEB", json!({ "kind": "commentAdded" }), "", json!([{ "kind": "unassign" }])).await;

    for _ in 1..50 {
        execute(
            &app,
            "INSERT INTO automation_rule (project_id, name, trigger, actions, run_as, seen_event, created_at, updated_at)
             SELECT project_id, name, trigger, actions, run_as, seen_event, created_at, updated_at FROM automation_rule WHERE id = ?1",
            [first],
        );
    }

    assert_eq!(ada.refused(Method::POST, "/projects/WEB/rules", Some(input)).await, (StatusCode::CONFLICT, "A project has at most 50 rules".into()));
}

#[tokio::test]
async fn whoever_sees_the_project_reads_its_rules_and_only_its_administrators_change_them() {
    let (app, ada, input) = scene();
    let bob = person(&app, "Bob", false);
    member(&app, &ada, "WEB", &bob, Some(ProjectRole::Member));
    let rule = ada.rule("WEB", json!({ "kind": "issueCreated" }), "", json!([{ "kind": "unassign" }])).await;
    let path = format!("/rules/{rule}");

    assert_eq!(bob.get("/projects/WEB/rules").await[0]["id"], json!(rule));
    assert_eq!(bob.get(&format!("{path}/runs")).await, json!([]));

    for (method, path, body) in [
        (Method::POST, "/projects/WEB/rules", Some(input.clone())),
        (Method::PATCH, path.as_str(), Some(json!({ "enabled": false }))),
        (Method::DELETE, path.as_str(), None),
    ] {
        assert_eq!(bob.refused(method.clone(), path, body).await.0, StatusCode::FORBIDDEN, "{method} {path}");
    }

    member(&app, &ada, "WEB", &bob, Some(ProjectRole::Admin));
    assert_eq!(bob.patch(&path, json!({ "enabled": false })).await["enabled"], json!(false));
}

#[tokio::test]
async fn a_rule_of_a_project_somebody_cannot_see_is_as_missing_as_none() {
    let (app, ada, input) = scene();
    project(&app, &ada, "SEC", true);
    let rule = ada.rule("SEC", json!({ "kind": "issueCreated" }), "", json!([{ "kind": "unassign" }])).await;
    let path = format!("/rules/{rule}");
    let runs = format!("{path}/runs");

    // Somebody of the organization outside the private project, and the owner of another organization.
    for who in [person(&app, "Bob", false), person_in(&app, OTHER_ORG, "Eve", true)] {
        for (method, path, body) in [
            (Method::GET, runs.as_str(), None),
            (Method::PATCH, path.as_str(), Some(json!({ "enabled": false }))),
            (Method::DELETE, path.as_str(), None),
        ] {
            assert_eq!(who.refused(method, path, body).await, (StatusCode::NOT_FOUND, "Rule not found".into()));
        }

        assert_eq!(who.refused(Method::GET, "/projects/SEC/rules", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(who.refused(Method::POST, "/projects/SEC/rules", Some(input.clone())).await.0, StatusCode::NOT_FOUND);
    }

    assert!(scalar::<bool>(&app, "SELECT enabled FROM automation_rule WHERE id = ?1", [rule]));
}

#[tokio::test]
async fn a_project_without_the_module_has_no_rules_to_show() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", json!({ "kind": "issueCreated" }), "", json!([{ "kind": "unassign" }])).await;
    execute(&app, "INSERT INTO project_module_off (project_id, module_id) SELECT id, 'automation' FROM project WHERE key = 'WEB'", []);

    assert_eq!(ada.refused(Method::GET, "/projects/WEB/rules", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(ada.refused(Method::PATCH, &format!("/rules/{rule}"), Some(json!({}))).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_audit_log_says_what_changed_in_a_rule() {
    let (app, ada, input) = scene();
    let (_, saved) = ada.send(Method::POST, "/projects/WEB/rules", Some(input)).await;
    let path = format!("/rules/{}", saved["id"]);
    let entries = || -> Vec<(String, Value)> {
        app.read(|connection| {
            hub_app::db::query_all(
                connection,
                "SELECT target_label, detail FROM org_audit WHERE kind = 'settings.changed' ORDER BY id",
                [],
                |row| Ok((row.get(0)?, serde_json::from_str(&row.get::<_, String>(1)?).expect("JSON"))),
            )
        })
        .expect("the audit log")
    };
    assert_eq!(entries().len(), 1);

    // Saved again as it was: nothing to tell.
    ada.patch(&path, json!({ "name": "Close it" })).await;
    assert_eq!(entries().len(), 1);

    ada.patch(&path, json!({ "enabled": false })).await;
    let (label, detail) = entries().pop().expect("an entry");
    assert_eq!(label, "automation: Close it");
    assert_eq!(detail["changes"], json!({ "enabled": { "from": true, "to": false } }));

    ada.delete(&path).await;
    assert_eq!(entries().len(), 3);
}
