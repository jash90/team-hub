//! Carrying the rules out: what each trigger takes and each action does, that an event is acted
//! on once, and whose rights a rule has.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use hub_app::access::project_access;
use hub_app::services::issues::update_issue;
use hub_app::services::limits::set_org_module;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::project_modules::set_project_module;
use hub_app::{Actor, ApiResult, App, Event, FieldSql, Module, ModuleChange, ModuleMeta, QueryScope, Tx};
use hub_core::query::Clause;
use hub_core::{Id, IssuePatch, ProjectRole};
use hub_mod_automation::engine::run_due;
use hub_mod_automation::MODULE;
use rusqlite::Connection;
use serde_json::{json, Value};

/// A project WEB and its owner.
fn scene() -> (App, Client, Id) {
    let app = test_app();
    let ada = person(&app, "Ada", true);
    let web = project(&app, &ada, "WEB", false);

    (app, ada, web)
}

fn run(app: &App) {
    run_due(app).expect("the rules run");
}

fn created() -> Value {
    json!({ "kind": "issueCreated" })
}

fn priority(priority: i64) -> IssuePatch {
    IssuePatch { priority: Some(priority), ..Default::default() }
}

/// Whether the rule is on, its failures in a row, and why it is off.
fn state(app: &App, rule: Id) -> (bool, i64, Option<String>) {
    (
        scalar(app, "SELECT enabled FROM automation_rule WHERE id = ?1", [rule]),
        scalar(app, "SELECT failures FROM automation_rule WHERE id = ?1", [rule]),
        scalar(app, "SELECT off_reason FROM automation_rule WHERE id = ?1", [rule]),
    )
}

const LOST: &str = "Whoever last saved this rule can no longer change issues in this project; save it again to run it with your access";

#[tokio::test]
async fn each_trigger_takes_its_own_event() {
    let (app, ada, web) = scene();
    let done = status(&app, web, "Done");
    let issue = issue(&app, &ada, "WEB", summary("First"));
    let rules = [
        ada.rule("WEB", created(), "", commented("created")).await,
        ada.rule("WEB", json!({ "kind": "statusChanged", "to": null }), "", commented("moved")).await,
        ada.rule("WEB", json!({ "kind": "statusChanged", "to": done }), "", commented("closed")).await,
        ada.rule("WEB", json!({ "kind": "fieldChanged", "fields": ["priority", "labels"] }), "", commented("changed")).await,
        ada.rule("WEB", json!({ "kind": "commentAdded" }), "", commented("answered")).await,
    ];
    let seen = || {
        run(&app);
        rules.map(|rule| runs_of(&app, rule).0)
    };

    // Nothing from before the rules were saved.
    assert_eq!(seen(), [0, 0, 0, 0, 0]);

    common::issue(&app, &ada, "WEB", summary("Second"));
    assert_eq!(seen(), [1, 0, 0, 0, 0]);

    move_to(&app, &ada, issue, "In Progress");
    assert_eq!(seen(), [1, 1, 0, 0, 0]);

    move_to(&app, &ada, issue, "Done");
    assert_eq!(seen(), [1, 2, 1, 0, 0]);

    change(&app, &ada, issue, summary("Renamed"));
    assert_eq!(seen(), [1, 2, 1, 0, 0]);

    change(&app, &ada, issue, priority(1));
    assert_eq!(seen(), [1, 2, 1, 1, 0]);

    comment(&app, &ada, issue, "Hello");
    assert_eq!(seen(), [1, 2, 1, 1, 1]);
}

/// Every field a rule can wait for is named as the event names it.
#[tokio::test]
async fn a_rule_can_wait_for_each_field() {
    let (app, ada, web) = scene();
    let bug: Id = scalar(&app, "SELECT id FROM issue_type WHERE project_id = ?1 AND name = 'Bug'", [web]);
    let epic: Id = scalar(&app, "SELECT id FROM issue_type WHERE project_id = ?1 AND level = 'epic'", [web]);
    execute(&app, "INSERT INTO sprint (project_id, name, state) VALUES (?1, 'One', 'future')", [web]);
    execute(&app, "INSERT INTO component (project_id, name) VALUES (?1, 'Shop')", [web]);
    execute(&app, "INSERT INTO version (project_id, name) VALUES (?1, '1.0')", [web]);
    let sprint: Id = scalar(&app, "SELECT id FROM sprint", []);
    let version: Id = scalar(&app, "SELECT id FROM version", []);
    let component: Id = scalar(&app, "SELECT id FROM component", []);
    let parent = issue(&app, &ada, "WEB", IssuePatch { type_id: Some(epic), ..summary("Epic") });
    let parent: String = scalar(&app, "SELECT key FROM issue WHERE id = ?1", [parent]);
    let bob = person(&app, "Bob", false);
    let issue = issue(&app, &ada, "WEB", summary("First"));

    let changes = [
        ("summary", summary("Other")),
        ("description", IssuePatch { description: Some("Text".into()), ..Default::default() }),
        ("type", IssuePatch { type_id: Some(bug), ..Default::default() }),
        ("parent", IssuePatch { parent_key: Some(Some(parent)), ..Default::default() }),
        ("priority", priority(1)),
        ("assignee", IssuePatch { assignee_id: Some(Some(bob.user.id)), ..Default::default() }),
        ("reporter", IssuePatch { reporter_id: Some(Some(bob.user.id)), ..Default::default() }),
        ("sprint", IssuePatch { sprint_id: Some(Some(sprint)), ..Default::default() }),
        ("version", IssuePatch { version_id: Some(Some(version)), ..Default::default() }),
        ("points", IssuePatch { points: Some(Some(3.0)), ..Default::default() }),
        ("due", IssuePatch { due_date: Some(Some("2027-01-01".into())), ..Default::default() }),
        ("estimate", IssuePatch { estimate_minutes: Some(Some(60)), ..Default::default() }),
        ("labels", IssuePatch { labels: Some(vec!["a".into()]), ..Default::default() }),
        ("components", IssuePatch { component_ids: Some(vec![component]), ..Default::default() }),
    ];

    for (field, patch) in changes {
        let rule = ada.rule("WEB", json!({ "kind": "fieldChanged", "fields": [field] }), "", json!([{ "kind": "removeLabels", "labels": ["none"] }])).await;
        change(&app, &ada, issue, patch);
        run(&app);

        assert_eq!(runs_of(&app, rule), (1, 0), "{field}");
        ada.delete(&format!("/rules/{rule}")).await;
    }
}

#[tokio::test]
async fn a_rule_does_all_its_actions_at_once() {
    let (app, ada, web) = scene();
    let bob = person(&app, "Bob", false);
    let actions = json!([
        { "kind": "setStatus", "statusId": status(&app, web, "In Progress") },
        { "kind": "assign", "userId": bob.user.id },
        { "kind": "setPriority", "priority": 1 },
        { "kind": "addLabels", "labels": ["new", "kept"] },
        { "kind": "removeLabels", "labels": ["old"] },
        { "kind": "addComment", "body": "Bob takes it" },
    ]);
    let rule = ada.rule("WEB", created(), "", actions).await;
    let issue = issue(&app, &ada, "WEB", IssuePatch { labels: Some(vec!["old".into(), "kept".into()]), ..summary("First") });
    run(&app);

    assert_eq!((status_of(&app, issue), assignee_of(&app, issue), priority_of(&app, issue)), ("In Progress".into(), Some(bob.user.id), 1));
    assert_eq!(scalar::<String>(&app, "SELECT group_concat(label, ',') FROM (SELECT label FROM issue_label WHERE issue_id = ?1 ORDER BY label)", [issue]), "kept,new");
    assert_eq!(scalar::<String>(&app, "SELECT body FROM comment WHERE issue_id = ?1", [issue]), "Bob takes it");

    // The history names the automation, and the log the issue.
    assert_eq!(
        scalar::<i64>(&app, "SELECT count(*) FROM change WHERE issue_id = ?1 AND actor_id IS NULL AND actor_label = 'Automation' AND field = 'status'", [issue]),
        1
    );
    let runs = ada.get(&format!("/rules/{rule}/runs")).await;
    assert_eq!((&runs[0]["issueKey"], &runs[0]["state"], &runs[0]["message"]), (&json!("WEB-1"), &json!("done"), &Value::Null));
    assert_eq!(runs.as_array().map(Vec::len), Some(1));
}

#[tokio::test]
async fn an_issue_goes_to_its_reporter_or_to_nobody() {
    let (app, ada, _) = scene();
    let bob = person(&app, "Bob", false);
    let rule = ada.rule("WEB", created(), "", json!([{ "kind": "assignReporter" }, { "kind": "setPriority", "priority": 1 }])).await;
    ada.rule("WEB", json!({ "kind": "commentAdded" }), "", json!([{ "kind": "unassign" }])).await;
    let reported = issue(&app, &ada, "WEB", IssuePatch { reporter_id: Some(Some(bob.user.id)), ..summary("First") });
    let by_nobody = issue(&app, &ada, "WEB", IssuePatch { reporter_id: Some(None), assignee_id: Some(Some(ada.user.id)), ..summary("Second") });
    execute(&app, "UPDATE issue SET reporter_id = NULL WHERE id = ?1", [by_nobody]);
    run(&app);

    assert_eq!(assignee_of(&app, reported), Some(bob.user.id));
    assert_eq!(assignee_of(&app, by_nobody), Some(ada.user.id));

    comment(&app, &ada, reported, "Never mind");
    run(&app);
    assert_eq!(assignee_of(&app, reported), None);

    // Whoever left the organization, or has no account any more, is like nobody: the rest is done.
    for (name, leaves) in [
        ("Cid", "UPDATE org_member SET active = 0 WHERE user_id = ?1"),
        ("Dan", "DELETE FROM org_member WHERE user_id = ?1"),
        ("Fay", "UPDATE user SET active = 0 WHERE id = ?1"),
    ] {
        let reporter = person(&app, name, false).user.id;
        let issue = issue(&app, &ada, "WEB", IssuePatch { reporter_id: Some(Some(reporter)), assignee_id: Some(Some(ada.user.id)), ..summary(name) });
        execute(&app, leaves, [reporter]);
        run(&app);

        assert_eq!((assignee_of(&app, issue), priority_of(&app, issue)), (Some(ada.user.id), 1), "{name}");
    }
    assert_eq!((runs_of(&app, rule), state(&app, rule)), ((5, 0), (true, 0, None)));
}

#[tokio::test]
async fn the_condition_is_asked_of_the_issue_as_it_is_when_the_rule_runs() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "priority = 1 OR summary ~ \"urgent\"", commented("Look here")).await;
    let plain = issue(&app, &ada, "WEB", summary("Plain"));
    let raised = issue(&app, &ada, "WEB", summary("Raised"));
    change(&app, &ada, raised, priority(1));
    run(&app);

    assert_eq!((comments_of(&app, plain), comments_of(&app, raised)), (0, 1));
    // What the rule did not take is not in its log.
    assert_eq!(runs_of(&app, rule), (1, 0));
}

#[tokio::test]
async fn a_rule_never_sets_off_a_rule() {
    let (app, ada, web) = scene();
    let (progress, done) = (status(&app, web, "In Progress"), status(&app, web, "Done"));
    let moves = |to: Id| json!([{ "kind": "setStatus", "statusId": to }]);
    let changed = json!({ "kind": "statusChanged", "to": null });
    let first = ada.rule("WEB", created(), "", moves(progress)).await;
    // Each would undo the other for ever.
    let there = ada.rule("WEB", changed.clone(), "status = \"In Progress\"", moves(done)).await;
    let back = ada.rule("WEB", changed, "status = Done", moves(progress)).await;
    let talks = ada.rule("WEB", json!({ "kind": "commentAdded" }), "", commented("Me too")).await;
    let issue = issue(&app, &ada, "WEB", summary("First"));

    for _ in 0..3 {
        run(&app);
    }

    assert_eq!(status_of(&app, issue), "In Progress");
    assert_eq!([first, there, back, talks].map(|rule| runs_of(&app, rule).0), [1, 0, 0, 0]);

    comment(&app, &ada, issue, "Hello");
    for _ in 0..3 {
        run(&app);
    }
    assert_eq!(comments_of(&app, issue), 2);
}

/// The server stops after the change is saved and before the rule acts: the event is still in the
/// journal, and is acted on once, however often and from however many threads the rules run then.
#[tokio::test]
async fn an_event_is_acted_on_exactly_once() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "", commented("Welcome")).await;
    let issues: Vec<Id> = (0..5).map(|number| issue(&app, &ada, "WEB", summary(&format!("Issue {number}")))).collect();

    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| run(&app));
        }
    });
    run(&app);

    assert_eq!(issues.iter().map(|issue| comments_of(&app, *issue)).collect::<Vec<_>>(), [1; 5]);
    assert_eq!(runs_of(&app, rule), (5, 0));
}

/// Stopped in the middle of the work: whatever a transaction did not finish it never began, so the
/// next start does it, and does not repeat what was finished.
#[tokio::test]
async fn the_next_start_takes_up_what_was_left() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "", commented("Welcome")).await;
    let issues: Vec<Id> = (0..5).map(|number| issue(&app, &ada, "WEB", summary(&format!("Issue {number}")))).collect();
    let asked = Mutex::new(0);
    let stop = || {
        let mut asked = asked.lock().expect("a lock");
        *asked += 1;
        *asked > 2
    };
    hub_mod_automation::engine::run_until(&app, &stop).expect("the first part");
    assert_eq!(runs_of(&app, rule).0, 2);

    // The run was undone with everything it had done, as when the process ends before the commit.
    let before: i64 = scalar(&app, "SELECT seen_event FROM automation_rule WHERE id = ?1", [rule]);
    execute(&app, "CREATE TRIGGER crash BEFORE INSERT ON automation_run WHEN NEW.state = 'done' BEGIN SELECT RAISE(ABORT, 'crash'); END", []);
    execute(&app, "CREATE TRIGGER crash_again BEFORE INSERT ON automation_run WHEN NEW.state = 'failed' BEGIN SELECT RAISE(ABORT, 'crash'); END", []);
    run(&app);
    assert_eq!(scalar::<i64>(&app, "SELECT seen_event FROM automation_rule WHERE id = ?1", [rule]), before);
    assert_eq!(comments_of(&app, issues[2]), 0);
    execute(&app, "DROP TRIGGER crash", []);
    execute(&app, "DROP TRIGGER crash_again", []);

    run(&app);
    assert_eq!(issues.iter().map(|issue| comments_of(&app, *issue)).collect::<Vec<_>>(), [1; 5]);
    assert_eq!(runs_of(&app, rule), (5, 0));
}

#[tokio::test]
async fn a_rule_keeps_to_its_project_and_organization() {
    let (app, ada, _) = scene();
    let eve = person_in(&app, OTHER_ORG, "Eve", true);
    project(&app, &ada, "OPS", false);
    project(&app, &eve, "OTH", false);
    let rule = ada.rule("WEB", created(), "", commented("Mine")).await;
    let next_door = issue(&app, &ada, "OPS", summary("Next door"));
    let abroad = issue(&app, &eve, "OTH", summary("Abroad"));
    let moved = issue(&app, &ada, "WEB", summary("Moved away"));
    // Created in the project, but in another one by the time the rule runs.
    execute(&app, "UPDATE issue SET project_id = (SELECT id FROM project WHERE key = 'OPS'), key = 'OPS-9', number = 9 WHERE id = ?1", [moved]);
    let home = issue(&app, &ada, "WEB", summary("Home"));
    run(&app);

    assert_eq!([next_door, abroad, moved, home].map(|issue| comments_of(&app, issue)), [0, 0, 0, 1]);
    assert_eq!(runs_of(&app, rule), (1, 0));

    // An issue that leaves after the run is no longer named in the rule's log.
    execute(&app, "UPDATE issue SET project_id = (SELECT id FROM project WHERE key = 'OPS'), key = 'OPS-10', number = 10 WHERE id = ?1", [home]);
    assert_eq!(ada.get(&format!("/rules/{rule}/runs")).await[0]["issueKey"], Value::Null);
}

/// Each way to lose the rights a rule acts with, and that the rule then changes nothing, goes off
/// and says why without a name.
#[tokio::test]
async fn a_rule_goes_off_when_whoever_saved_it_loses_their_rights() {
    for how in ["viewer", "out of the project", "out of the organization", "account off"] {
        let (app, ada, _) = scene();
        let web = project(&app, &ada, "SEC", true);
        let bob = person(&app, "Bob", false);
        member(&app, &ada, "SEC", &bob, Some(ProjectRole::Admin));
        // Membership of another organization gives no rights here.
        join(&app, OTHER_ORG, &bob);
        let rule = bob.rule("SEC", created(), "", commented("Welcome")).await;
        let before = issue(&app, &ada, "SEC", summary("Before"));
        run(&app);
        assert_eq!(comments_of(&app, before), 1, "{how}");

        match how {
            "viewer" => member(&app, &ada, "SEC", &bob, Some(ProjectRole::Viewer)),
            "out of the project" => member(&app, &ada, "SEC", &bob, None),
            "out of the organization" => execute(&app, "UPDATE org_member SET active = 0 WHERE user_id = ?1 AND org_id = ?2", (bob.user.id, FIRST_ORG)),
            _ => execute(&app, "UPDATE user SET active = 0 WHERE id = ?1", [bob.user.id]),
        }

        let after = issue(&app, &ada, "SEC", summary("After"));
        run(&app);

        assert_eq!(comments_of(&app, after), 0, "{how}");
        assert_eq!(runs_of(&app, rule), (1, 1), "{how}");
        assert_eq!(state(&app, rule), (false, 1, Some(LOST.into())), "{how}");
        assert_eq!(
            scalar::<String>(&app, "SELECT text FROM notification WHERE user_id = ?1 AND kind = 'automation' AND issue_id = ?2", (ada.user.id, after)),
            format!("The automation rule \"The rule\" was switched off: {LOST}")
        );

        // Somebody else saves it, and it works again with their rights, for what comes next.
        let saved = ada.patch(&format!("/rules/{rule}"), json!({ "enabled": true })).await;
        assert_eq!((&saved["failures"], &saved["offReason"], &saved["runAsId"]), (&json!(0), &Value::Null, &json!(ada.user.id)));
        let last = issue(&app, &ada, "SEC", summary("Last"));
        run(&app);
        assert_eq!((comments_of(&app, after), comments_of(&app, last)), (0, 1), "{how}: {web}");
    }
}

#[tokio::test]
async fn somebody_of_two_organizations_acts_with_the_rights_they_have_in_the_projects_own() {
    let (app, ada, _) = scene();
    let eve = person_in(&app, OTHER_ORG, "Eve", true);
    project(&app, &eve, "OTH", false);
    // Eve owns the other organization and is a plain member here, outside the private project.
    app.write(Actor::default(), |tx| hub_app::services::orgs::add_member(tx, FIRST_ORG, eve.user.id, OrgRole::Member)).expect("a membership");
    project(&app, &ada, "SEC", true);
    let rule = ada.rule("SEC", created(), "", commented("Welcome")).await;
    execute(&app, "UPDATE automation_rule SET run_as = ?2 WHERE id = ?1", (rule, eve.user.id));
    let issue = issue(&app, &ada, "SEC", summary("First"));
    run(&app);

    assert_eq!(comments_of(&app, issue), 0);
    assert_eq!(state(&app, rule), (false, 1, Some(LOST.into())));
}

#[tokio::test]
async fn five_failures_in_a_row_switch_the_rule_off_and_a_success_starts_the_count_again() {
    let (app, ada, web) = scene();
    let bob = person(&app, "Bob", false);
    member(&app, &ada, "WEB", &bob, Some(ProjectRole::Member));
    execute(&app, "INSERT INTO status (project_id, name, category, position) VALUES (?1, 'Parked', 'todo', 9)", [web]);
    let parked = status(&app, web, "Parked");
    let actions = json!([{ "kind": "setStatus", "statusId": parked }, { "kind": "addComment", "body": "Parked" }]);
    let rule = ada.rule("WEB", created(), "", actions).await;
    let fails = |times: usize| {
        for _ in 0..times {
            let issue = issue(&app, &ada, "WEB", summary("Fails"));
            run(&app);
            assert_eq!(comments_of(&app, issue), 0);
        }
    };

    execute(&app, "DELETE FROM status WHERE id = ?1", [parked]);
    fails(4);
    assert_eq!(state(&app, rule), (true, 4, None));

    execute(&app, "INSERT INTO status (id, project_id, name, category, position) VALUES (?1, ?2, 'Parked', 'todo', 9)", (parked, web));
    let works = issue(&app, &ada, "WEB", summary("Works"));
    run(&app);
    assert_eq!((status_of(&app, works), state(&app, rule)), ("Parked".into(), (true, 0, None)));

    execute(&app, "UPDATE issue SET status_id = ?1 WHERE id = ?2", (status(&app, web, "Done"), works));
    execute(&app, "DELETE FROM status WHERE id = ?1", [parked]);
    fails(5);
    assert_eq!(state(&app, rule), (false, 5, Some("It failed five times in a row".into())));
    assert_eq!(runs_of(&app, rule), (1, 9));
    assert_eq!(ada.get(&format!("/rules/{rule}/runs")).await[0]["message"], json!("That status does not belong to this project"));

    // The administrators are told, once; the others are not.
    let told = |who: &Client| scalar::<i64>(&app, "SELECT count(*) FROM notification WHERE user_id = ?1 AND kind = 'automation'", [who.user.id]);
    assert_eq!((told(&ada), told(&bob)), (1, 0));

    fails(1);
    assert_eq!(runs_of(&app, rule), (1, 9));
}

#[tokio::test]
async fn a_condition_that_no_longer_makes_sense_fails_the_run() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "", commented("Welcome")).await;

    // A field that is gone, and a date out of reach.
    for (times, condition) in [(1, "colour = red"), (2, "due > 99999999999999999w")] {
        execute(&app, "UPDATE automation_rule SET condition = ?2 WHERE id = ?1", (rule, condition));
        let issue = issue(&app, &ada, "WEB", summary("First"));
        run(&app);

        assert_eq!((comments_of(&app, issue), runs_of(&app, rule)), (0, (0, times)), "{condition}");
        let message = ada.get(&format!("/rules/{rule}/runs")).await[0]["message"].clone();
        assert!(message.as_str().is_some_and(|message| message.starts_with("The condition cannot be understood at character 1: ")), "{message}");
    }
}

/// Keeps a text on an issue that people may call what they like (`IssuePatch::ext`), here "priority".
struct Notes;

impl Module for Notes {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "notes", name: "Notes", description: "", version: "0", depends_on: &[], default_enabled: true }
    }

    fn write_issue(&self, _tx: &Tx, _project_id: Id, _issue_id: Id, value: &Value) -> ApiResult<Vec<ModuleChange>> {
        Ok(vec![ModuleChange { name: "priority".to_string(), old: None, new: value.as_str().map(str::to_string) }])
    }
}

fn noted(note: &str) -> IssuePatch {
    IssuePatch { ext: Some([("notes".to_string(), json!(note))].into()), ..Default::default() }
}

/// What a module keeps on an issue is in `issue.updated` under the module's id: no field a rule waits
/// for, and nothing that keeps one from the field changed beside it.
#[tokio::test]
async fn a_module_s_value_is_no_change_of_a_field() {
    let app = app_with(vec![Arc::new(Notes)]);
    let ada = person(&app, "Ada", true);
    project(&app, &ada, "WEB", false);
    let issue = issue(&app, &ada, "WEB", IssuePatch { summary: Some("First".into()), ..noted("One") });
    let fields = ["summary", "description", "type", "parent", "priority", "assignee", "reporter", "sprint", "version", "points", "due", "estimate", "labels", "components"];
    let rule = ada.rule("WEB", json!({ "kind": "fieldChanged", "fields": fields }), "", commented("Changed")).await;

    change(&app, &ada, issue, noted("Two"));
    assert_eq!(scalar::<String>(&app, "SELECT json_extract(payload, '$.fields') FROM event WHERE kind = 'issue.updated'", []), r#"["notes"]"#);
    run(&app);
    assert_eq!(runs_of(&app, rule), (0, 0));

    change(&app, &ada, issue, IssuePatch { priority: Some(1), ..noted("Three") });
    run(&app);
    assert_eq!(runs_of(&app, rule), (1, 0));
}

/// Two query fields that panic: `broken` whenever a condition with it is read, `brittle` only in the
/// transaction that acts on the event.
struct Fragile;

impl Module for Fragile {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "fragile", name: "Fragile", description: "", version: "0", depends_on: &[], default_enabled: true }
    }

    fn compile_field(&self, connection: &Connection, clause: &Clause, _scope: &QueryScope) -> Option<ApiResult<FieldSql>> {
        assert!(clause.field == "brittle" && connection.is_autocommit(), "the field {} panics", clause.field);

        Some(Ok(FieldSql { sql: "1".to_string(), params: Vec::new() }))
    }
}

/// A panic is one failed run of the one rule: the event is dealt with, and the other rules, of
/// this organization and of others, go on in the same pass.
#[tokio::test]
async fn a_rule_that_panics_fails_and_holds_up_no_other() {
    for condition in ["broken = 1", "brittle = 1"] {
        let app = app_with(vec![Arc::new(Fragile)]);
        let ada = person(&app, "Ada", true);
        let eve = person_in(&app, OTHER_ORG, "Eve", true);
        project(&app, &ada, "WEB", false);
        project(&app, &eve, "OTH", false);
        // The oldest rule goes first.
        let panics = ada.rule("WEB", created(), "", commented("Never")).await;
        let beside = ada.rule("WEB", created(), "", commented("Welcome")).await;
        let abroad = eve.rule("OTH", created(), "", commented("Welcome")).await;
        execute(&app, "UPDATE automation_rule SET condition = ?2 WHERE id = ?1", (panics, condition));

        for times in 1..=5 {
            let issues = [issue(&app, &ada, "WEB", summary("Here")), issue(&app, &eve, "OTH", summary("There"))];
            // The second pass finds the event dealt with.
            run(&app);
            run(&app);

            assert_eq!(issues.map(|issue| comments_of(&app, issue)), [1, 1], "{condition}");
            assert_eq!([panics, beside, abroad].map(|rule| runs_of(&app, rule)), [(0, times), (times, 0), (times, 0)], "{condition}");
            assert_eq!(state(&app, panics).1, times, "{condition}");
        }

        assert_eq!(state(&app, panics), (false, 5, Some("It failed five times in a row".into())), "{condition}");
        assert_eq!(ada.get(&format!("/rules/{panics}/runs")).await[0]["message"], json!("The server could not finish this run"), "{condition}");
    }
}

#[tokio::test]
async fn a_move_the_strict_workflow_forbids_undoes_the_whole_run() {
    let (app, ada, web) = scene();
    execute(&app, "UPDATE project SET strict_workflow = 1 WHERE id = ?1", [web]);
    execute(&app, "DELETE FROM transition WHERE project_id = ?1", [web]);
    let actions = json!([{ "kind": "setStatus", "statusId": status(&app, web, "Done") }, { "kind": "setPriority", "priority": 1 }]);
    let rule = ada.rule("WEB", created(), "", actions).await;
    let issue = issue(&app, &ada, "WEB", summary("First"));
    run(&app);

    assert_eq!((status_of(&app, issue).as_str(), priority_of(&app, issue)), ("To Do", 3));
    assert_eq!(runs_of(&app, rule), (0, 1));
}

/// Switches the rules off and on in every way there is.
fn switch_by(app: &App, ada: &Client, how: &str, on: bool) {
    match how {
        "project" => app.write(ada.user.actor(), |tx| set_project_module(tx, &project_access(tx, &ada.user, "WEB")?, MODULE, on)).expect("switched"),
        "organization" => app.write(ada.user.actor(), |tx| set_org_module(tx, FIRST_ORG, MODULE, on)).expect("switched"),
        "organization, another module still off" => app
            .write(ada.user.actor(), |tx| {
                if !on {
                    set_org_module(tx, FIRST_ORG, "probe", false)?;
                }

                set_org_module(tx, FIRST_ORG, MODULE, on)
            })
            .expect("switched"),
        "instance" => switch(app, on),
        "archive" => execute(app, "UPDATE project SET archived = ?1 WHERE key = 'WEB'", [!on]),
        "suspension" => execute(app, "UPDATE organization SET suspended_at = ?1 WHERE id = 1", [(!on).then_some("2026-01-01")]),
        _ => execute(app, "UPDATE organization SET delete_after = ?1 WHERE id = 1", [(!on).then_some("2099-01-01")]),
    }

    // Switched on for an organization, the module starts its worker; the tests carry the rules out themselves.
    app.stop_modules(Duration::from_secs(10));
}

/// Says how many runs the rules had written each time the module announced something: one
/// more each time when every issue is a transaction of its own.
#[derive(Default)]
struct Probe {
    heard: Arc<Mutex<Vec<i64>>>,
}

impl Module for Probe {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "probe", name: "Probe", description: "", version: "0", depends_on: &[], default_enabled: true }
    }

    fn on_event(&self, app: &App, event: &Event) {
        if event.actor_label.as_deref() == Some("Automation") {
            let runs = scalar(app, "SELECT count(*) FROM automation_run", []);
            self.heard.lock().expect("a lock").push(runs);
        }
    }
}

#[tokio::test]
async fn switched_off_nothing_runs_and_nothing_is_caught_up_later() {
    for how in ["project", "organization", "organization, another module still off", "instance", "archive", "suspension", "deletion"] {
        let app = app_with(vec![Arc::new(Probe::default())]);
        let ada = person(&app, "Ada", true);
        project(&app, &ada, "WEB", false);
        let rule = ada.rule("WEB", created(), "", commented("Welcome")).await;
        let create = || issue(&app, &ada, "WEB", summary("One"));

        // Left undone when the switch came, and done while it was off: never acted on.
        let left = create();
        switch_by(&app, &ada, how, false);
        let meanwhile = create();
        run(&app);
        assert_eq!(runs_of(&app, rule), (0, 0), "{how}");

        switch_by(&app, &ada, how, true);
        run(&app);
        assert_eq!((comments_of(&app, left), comments_of(&app, meanwhile)), (0, 0), "{how}");

        let after = create();
        run(&app);
        assert_eq!((comments_of(&app, after), runs_of(&app, rule)), (1, (1, 0)), "{how}");
    }
}

#[tokio::test]
async fn a_rule_switched_on_or_changed_starts_from_now() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "", commented("Welcome")).await;
    let path = format!("/rules/{rule}");
    ada.patch(&path, json!({ "enabled": false })).await;
    let while_off = issue(&app, &ada, "WEB", summary("While off"));
    ada.patch(&path, json!({ "enabled": true })).await;
    run(&app);
    assert_eq!(comments_of(&app, while_off), 0);

    // A new name changes nothing in what is left to do; a new action is for what comes next.
    let renamed = issue(&app, &ada, "WEB", summary("Before the new name"));
    ada.patch(&path, json!({ "name": "Welcome" })).await;
    run(&app);
    assert_eq!(comments_of(&app, renamed), 1);

    let changed = issue(&app, &ada, "WEB", summary("Before the new action"));
    ada.patch(&path, json!({ "actions": commented("Hello") })).await;
    run(&app);
    assert_eq!(comments_of(&app, changed), 0);
}

/// The ids of the newest events are given out again after an organization is deleted with its events.
#[tokio::test]
async fn a_rule_goes_on_after_the_newest_events_were_deleted() {
    let (app, ada, _) = scene();
    let eve = person_in(&app, OTHER_ORG, "Eve", true);
    project(&app, &eve, "OTH", false);
    for _ in 0..5 {
        issue(&app, &eve, "OTH", summary("Abroad"));
    }
    ada.rule("WEB", created(), "", commented("Welcome")).await;
    execute(&app, "DELETE FROM event WHERE org_id = ?1", [OTHER_ORG]);

    let issue = issue(&app, &ada, "WEB", summary("First"));
    run(&app);
    assert_eq!(comments_of(&app, issue), 1);
}

/// 300 issues changed in one go: each is acted on, in a short transaction of its own, so that
/// anybody else may write in between.
#[tokio::test]
async fn a_bulk_change_is_many_short_transactions() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let app = app_with(vec![Arc::new(Probe { heard: heard.clone() })]);
    let ada = person(&app, "Ada", true);
    project(&app, &ada, "WEB", false);
    let issues: Vec<Id> = (0..300).map(|_| issue(&app, &ada, "WEB", summary("One of many"))).collect();
    let rule = ada.rule("WEB", json!({ "kind": "fieldChanged", "fields": ["priority"] }), "", commented("Raised")).await;

    app.write(ada.user.actor(), |tx| {
        for issue in &issues {
            update_issue(tx, *issue, &priority(1))?;
        }

        Ok(())
    })
    .expect("a bulk change");
    run(&app);

    assert_eq!(runs_of(&app, rule), (300, 0));
    assert_eq!(*heard.lock().expect("a lock"), (1..=300).collect::<Vec<i64>>());
}

#[tokio::test]
async fn an_unconfigured_webhook_fails_once_and_never_exposes_the_issue_body() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "", json!([{"kind":"webhook"}])).await;
    issue(&app, &ada, "WEB", summary("Private title"));
    run(&app);
    run(&app);
    assert_eq!(runs_of(&app, rule), (0, 1));
    let reason = app.read(|db| Ok(db.query_row("SELECT message FROM automation_run WHERE rule_id=?1", [rule], |r| r.get::<_, String>(0))?)).unwrap();
    assert_eq!(reason, "Webhook not configured");
}

#[tokio::test]
async fn a_rule_cannot_skip_the_required_fix_version_or_leave_a_partial_change() {
    let (app, ada, web) = scene();
    let done = status(&app, web, "Done");
    execute(&app, "UPDATE status SET require_version=1 WHERE id=?1", [done]);
    let actions = json!([{"kind":"setStatus","statusId":done},{"kind":"addComment","body":"Closed"}]);
    let rule = ada.rule("WEB", created(), "", actions).await;
    let id = issue(&app, &ada, "WEB", summary("Needs a release"));
    let initial: Id = scalar(&app, "SELECT status_id FROM issue WHERE id=?1", [id]);
    run(&app);
    assert_eq!(runs_of(&app, rule), (0, 1));
    assert_eq!(scalar::<Id>(&app, "SELECT status_id FROM issue WHERE id=?1", [id]), initial);
    assert_eq!(scalar::<Id>(&app, "SELECT count(*) FROM comment WHERE issue_id=?1", [id]), 0);
}

#[tokio::test]
async fn a_pending_delivery_keeps_only_the_snapshot_and_rechecks_the_rule_before_sending() {
    let (app, ada, _) = scene();
    let rule = ada.rule("WEB", created(), "", json!([{"kind":"webhook"}])).await;
    let id = issue(&app, &ada, "WEB", summary("Sensitive title"));
    let pending = || scalar::<bool>(&app, "SELECT EXISTS(SELECT 1 FROM automation_run WHERE rule_id=?1 AND state='pending')", [rule]);
    let snapshot = || scalar::<String>(&app, "SELECT delivery FROM automation_run WHERE rule_id=?1", [rule]);
    hub_mod_automation::engine::run_until(&app, &pending).unwrap();
    let original = snapshot();
    let payload: Value = serde_json::from_str(&original).unwrap();
    assert_eq!(payload.as_object().unwrap().len(), 6);
    assert_eq!(payload["issue"], "WEB-1");
    assert_eq!(payload["ruleId"], rule);
    assert_eq!(payload["deliveryId"].as_str().unwrap().len(), 32);
    assert!(!original.contains("Sensitive title"));
    execute(&app, "UPDATE automation_run SET lease_until=unixepoch()+60 WHERE rule_id=?1", [rule]);
    change(&app, &ada, id, priority(1));
    run(&app);
    assert_eq!(snapshot(), original);
    execute(&app, "UPDATE automation_rule SET enabled=0 WHERE id=?1", [rule]);
    execute(&app, "UPDATE automation_run SET lease_until=0 WHERE rule_id=?1", [rule]);
    run(&app);
    assert_eq!(scalar::<String>(&app, "SELECT message FROM automation_run WHERE rule_id=?1", [rule]), "Webhook cancelled");
    assert_eq!(runs_of(&app, rule), (0, 1));
}
