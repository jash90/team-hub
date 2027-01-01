//! What a module keeps on an issue travels with the issue (`IssuePatch::ext`, TEAM-217): written in
//! the transaction that creates or changes it, one entry in the history for each value and one event
//! for everything, and refused as a whole. Shown with a stub module, `notes`, that keeps one text.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{other_org, test_app, Client};
use hub_app::access::visible_projects;
use hub_app::db::query_all;
use hub_app::{ApiError, ApiResult, App, AuthUser, Module, ModuleChange, ModuleMeta, Tx};
use hub_core::query::QueryFieldInfo;
use hub_core::Id;
use hub_server::build_router;
use rusqlite::{params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Keeps a note on an issue, sent as `{ "note": "text" }`, null to take it off. It counts how often
/// it is asked, and refuses the note "refused" only after writing it.
#[derive(Default)]
struct Notes {
    asked: AtomicUsize,
}

impl Module for Notes {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "notes", name: "Notes", description: "A note on an issue.", version: "0", depends_on: &[], default_enabled: true }
    }

    fn migrations(&self) -> &'static [&'static str] {
        &["CREATE TABLE notes_note (issue_id INTEGER PRIMARY KEY REFERENCES issue (id) ON DELETE CASCADE, note TEXT NOT NULL);"]
    }

    fn write_issue(&self, tx: &Tx, _project_id: Id, issue_id: Id, value: &Value) -> ApiResult<Vec<ModuleChange>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let old: Option<String> =
            tx.query_row("SELECT note FROM notes_note WHERE issue_id = ?1", [issue_id], |row| row.get(0)).optional()?;
        let new = value["note"].as_str().map(str::to_string);

        match &new {
            Some(note) => tx.execute("INSERT OR REPLACE INTO notes_note (issue_id, note) VALUES (?1, ?2)", (issue_id, note))?,
            None => tx.execute("DELETE FROM notes_note WHERE issue_id = ?1", [issue_id])?,
        };

        if new.as_deref() == Some("refused") {
            return Err(ApiError::bad_request("That note is refused"));
        }

        Ok(if old == new { Vec::new() } else { vec![ModuleChange { name: "status".into(), old, new }] })
    }

    fn search_fields(&self) -> &dyn hub_app::module::SearchFields {
        self
    }
}

impl hub_app::module::SearchFields for Notes {
    /// One field for each project the viewer sees.
    fn query_fields_for(&self, connection: &Connection, viewer: &AuthUser) -> ApiResult<Vec<QueryFieldInfo>> {
        let (visible, params) = visible_projects(viewer, "id");

        query_all(connection, &format!("SELECT key FROM project WHERE {visible} ORDER BY key"), params_from_iter(params), |row| {
            Ok(QueryFieldInfo::new(&format!("note{}", row.get::<_, String>(0)?), &[], "text", "note ~ later"))
        })
    }
}

/// A module that keeps nothing on an issue.
struct Plain;

impl Module for Plain {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "plain", name: "Plain", description: "Nothing of its own.", version: "0", depends_on: &[], default_enabled: true }
    }
}

struct Scene {
    app: App,
    notes: Arc<Notes>,
    admin: Client,
}

/// Project WEB with two issues, WEB-1 with a note.
async fn scene() -> Scene {
    let notes = Arc::new(Notes::default());
    let app = test_app(vec![notes.clone() as Arc<dyn Module>, Arc::new(Plain)]);
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "One", "ext": { "notes": { "note": "first" } } })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Two" })).await;

    Scene { app, notes, admin }
}

impl Scene {
    fn rows(&self, sql: &str) -> Vec<Value> {
        self.app
            .read(|connection| query_all(connection, sql, [], |row| row.get::<_, String>(0)))
            .expect("rows")
            .into_iter()
            .map(|text| serde_json::from_str(&text).expect("JSON"))
            .collect()
    }

    /// Every note, by issue.
    fn notes(&self) -> Vec<Value> {
        self.rows("SELECT json_array(i.key, n.note) FROM notes_note n JOIN issue i ON i.id = n.issue_id ORDER BY i.id")
    }

    /// The history of every issue: which, what, from, to.
    fn history(&self) -> Vec<Value> {
        self.rows("SELECT json_array(i.key, c.field, c.old_value, c.new_value) FROM change c JOIN issue i ON i.id = c.issue_id ORDER BY c.id")
    }

    /// Every event about an issue: which, what, the fields it names.
    fn events(&self) -> Vec<Value> {
        self.rows(
            "SELECT json_array(i.key, e.kind, json_extract(e.payload, '$.fields')) FROM event e JOIN issue i ON i.id = e.issue_id
             WHERE e.kind LIKE 'issue.%' ORDER BY e.id",
        )
    }

    /// All a refused change must leave alone: the issues with their time of change and the project's
    /// last number, the notes, the history and the events.
    fn state(&self) -> Vec<Vec<Value>> {
        vec![
            self.rows("SELECT json_array(key, summary, updated_at) FROM issue ORDER BY id"),
            self.rows("SELECT json_array(key, issue_seq) FROM project ORDER BY id"),
            self.notes(),
            self.history(),
            self.rows("SELECT json_array(id, kind) FROM event ORDER BY id"),
        ]
    }

    fn asked(&self) -> usize {
        self.notes.asked.load(Ordering::SeqCst)
    }

    /// Sends a request as the administrator, expects it refused with nothing changed, and answers
    /// the status and the message.
    async fn refused(&mut self, method: Method, path: &str, body: Value) -> (StatusCode, String) {
        let before = self.state();
        let (status, answer) = self.admin.send(method, path, Some(body)).await;

        assert!(status.is_client_error(), "{status}: {answer}");
        assert_eq!(self.state(), before, "nothing is left of a refused change");

        (status, answer.to_string())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_issue_comes_with_what_a_module_keeps_on_it() {
    let hub = scene().await;

    assert_eq!(hub.notes(), [json!(["WEB-1", "first"])]);
    assert_eq!(hub.events(), [json!(["WEB-1", "issue.created", null]), json!(["WEB-2", "issue.created", null])]);
    assert_eq!(hub.history(), Vec::<Value>::new(), "as with the other fields, a new issue has no history");
    assert_eq!(hub.asked(), 1, "an issue without values asks nobody");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_with_a_module_s_value_is_one_event_and_an_entry_in_the_history_for_each() {
    let mut hub = scene().await;
    let events = hub.events().len();

    hub.admin.patch("/api/issues/WEB-1", json!({ "summary": "Uno", "ext": { "notes": { "note": "second" } } })).await;
    assert_eq!(hub.notes(), [json!(["WEB-1", "second"])]);
    assert_eq!(hub.history(), [json!(["WEB-1", "summary", "One", "Uno"]), json!(["WEB-1", "ext:status", "first", "second"])]);
    assert_eq!(hub.events()[events..], [json!(["WEB-1", "issue.updated", ["summary", "notes"]])]);

    // The value alone is a change of the issue too.
    hub.admin.patch("/api/issues/WEB-1", json!({ "ext": { "notes": { "note": null } } })).await;
    assert_eq!(hub.notes(), Vec::<Value>::new());
    assert_eq!(hub.history()[2..], [json!(["WEB-1", "ext:status", "second", null])]);
    assert_eq!(hub.events()[events + 1..], [json!(["WEB-1", "issue.updated", ["notes"]])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_status_and_a_module_s_value_are_announced_as_a_change_of_each() {
    let mut hub = scene().await;
    let events = hub.events().len();
    let project = hub.admin.get("/api/projects/WEB").await;
    let done = project["statuses"].as_array().unwrap().iter().find(|status| status["category"] == "done").unwrap()["id"].clone();

    hub.admin.patch("/api/issues/WEB-1", json!({ "statusId": done, "ext": { "notes": { "note": "second" } } })).await;

    let kinds: Vec<Value> = hub.events()[events..].iter().map(|event| event[1].clone()).collect();
    assert_eq!(kinds.iter().filter(|kind| *kind == "issue.updated").count(), 1, "{kinds:?}");
    assert_eq!(kinds.iter().filter(|kind| *kind == "issue.transitioned").count(), 1, "{kinds:?}");
    assert!(hub.events()[events..].contains(&json!(["WEB-1", "issue.updated", ["notes"]])));
    let fields: Vec<Value> = hub.history().iter().map(|entry| entry[1].clone()).collect();
    assert_eq!(fields.iter().filter(|field| *field == "status").count(), 1, "a value called \"status\" is not the issue's status: {fields:?}");
    assert!(fields.contains(&json!("ext:status")));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_module_s_value_or_with_the_one_there_is_nothing_happens() {
    let mut hub = scene().await;
    let before = hub.state();

    hub.admin.patch("/api/issues/WEB-1", json!({ "ext": { "notes": { "note": "first" } } })).await;
    assert_eq!((hub.state(), hub.asked()), (before.clone(), 2), "the same value again is no change");

    for patch in [json!({}), json!({ "ext": null }), json!({ "ext": {} })] {
        hub.admin.patch("/api/issues/WEB-1", patch.clone()).await;
        assert_eq!((hub.state(), hub.asked()), (before.clone(), 2), "{patch}");
    }

    // A change of other fields leaves the value and does not ask for it.
    hub.admin.patch("/api/issues/WEB-1", json!({ "summary": "Uno" })).await;
    assert_eq!((hub.notes(), hub.asked()), (vec![json!(["WEB-1", "first"])], 2));
    assert_eq!(hub.history(), [json!(["WEB-1", "summary", "One", "Uno"])]);
    assert_eq!(hub.events().last(), Some(&json!(["WEB-1", "issue.updated", ["summary"]])));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_the_module_refuses_takes_the_whole_change_back() {
    let mut hub = scene().await;
    let ext = json!({ "notes": { "note": "refused" } });

    let (status, answer) = hub.refused(Method::POST, "/api/issues", json!({ "projectKey": "WEB", "summary": "Three", "ext": ext })).await;
    assert!(status == StatusCode::BAD_REQUEST && answer.contains("That note is refused"), "{status}: {answer}");

    let (status, answer) = hub.refused(Method::PATCH, "/api/issues/WEB-1", json!({ "summary": "Uno", "ext": ext })).await;
    assert!(status == StatusCode::BAD_REQUEST && answer.contains("That note is refused"), "{status}: {answer}");

    let bulk = json!({ "keys": ["WEB-1", "WEB-2"], "patch": { "summary": "Same", "ext": ext } });
    let (status, answer) = hub.refused(Method::POST, "/api/issues/bulk", bulk).await;
    assert!(status == StatusCode::BAD_REQUEST && answer.contains("WEB-1: That note is refused"), "{status}: {answer}");

    // The number of the issue that was refused is not lost.
    assert_eq!(hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Three" })).await["key"], "WEB-3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bulk_edit_sets_a_module_s_value_on_every_issue() {
    let mut hub = scene().await;
    let events = hub.events().len();

    let answer = hub.admin.post("/api/issues/bulk", json!({ "keys": ["WEB-1", "WEB-2"], "patch": { "ext": { "notes": { "note": "same" } } } })).await;
    assert_eq!(answer["updated"], 2);
    assert_eq!(hub.notes(), [json!(["WEB-1", "same"]), json!(["WEB-2", "same"])]);
    assert_eq!(hub.history(), [json!(["WEB-1", "ext:status", "first", "same"]), json!(["WEB-2", "ext:status", null, "same"])]);
    assert_eq!(hub.events()[events..], [json!(["WEB-1", "issue.updated", ["notes"]]), json!(["WEB-2", "issue.updated", ["notes"]])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn values_for_a_module_that_cannot_keep_them_are_refused() {
    let mut hub = scene().await;
    let change = |module: &str| json!({ "summary": "Uno", "ext": { module: { "note": "second" } } });

    let (status, answer) = hub.refused(Method::PATCH, "/api/issues/WEB-1", change("nothing")).await;
    assert!(status == StatusCode::BAD_REQUEST && answer.contains(r#"There is no module \"nothing\""#), "{status}: {answer}");
    let (status, answer) = hub.refused(Method::PATCH, "/api/issues/WEB-1", change("plain")).await;
    assert!(status == StatusCode::BAD_REQUEST && answer.contains(r#"The \"plain\" module has nothing to set on an issue"#), "{status}: {answer}");

    // Off in the project, for the organization and on the whole server.
    let asked = hub.asked();
    let switches = ["/api/projects/WEB/modules/notes", "/api/admin/orgs/1/modules/notes", "/api/admin/modules/notes"];

    for switch in switches {
        hub.admin.put(switch, json!({ "enabled": false })).await;

        for (method, path, body) in [
            (Method::PATCH, "/api/issues/WEB-1", change("notes")),
            (Method::POST, "/api/issues", json!({ "projectKey": "WEB", "summary": "Three", "ext": { "notes": { "note": "x" } } })),
            (Method::POST, "/api/issues/bulk", json!({ "keys": ["WEB-2"], "patch": change("notes") })),
        ] {
            let (status, answer) = hub.refused(method, path, body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{switch} {path}: {answer}");
            assert!(answer.contains(r#"The \"notes\" module is switched off in this project"#), "{switch} {path}: {answer}");
        }

        hub.admin.put(switch, json!({ "enabled": true })).await;
    }

    assert_eq!(hub.asked(), asked, "a module that is off is not asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_who_may_edit_the_issue_sets_a_module_s_value() {
    let mut hub = scene().await;
    let (mut viewer, viewer_id) = hub.admin.member("Wera Viewer", "wera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    let app = hub.app.clone();
    let (mut stranger, _) = other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let before = hub.state();
    let ext = json!({ "notes": { "note": "mine" } });

    for (who, status) in [(&mut viewer, StatusCode::FORBIDDEN), (&mut stranger, StatusCode::NOT_FOUND)] {
        for (method, path, body) in [
            (Method::PATCH, "/api/issues/WEB-1", json!({ "ext": ext })),
            (Method::POST, "/api/issues", json!({ "projectKey": "WEB", "summary": "Three", "ext": ext })),
            (Method::POST, "/api/issues/bulk", json!({ "keys": ["WEB-1"], "patch": { "ext": ext } })),
        ] {
            assert_eq!(who.refused(method, path, Some(body)).await, status, "{path}");
        }
    }

    assert_eq!((hub.state(), hub.asked()), (before, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_editor_is_offered_the_fields_of_the_projects_the_person_sees() {
    let mut hub = scene().await;
    let (mut member, _) = hub.admin.member("Ola Member", "ola@example.com").await;
    let app = hub.app.clone();
    let (mut stranger, _) = other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    hub.admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;

    assert_eq!(notes_of(&mut hub.admin).await, ["noteSEC", "noteWEB"]);
    assert_eq!(notes_of(&mut member).await, ["noteWEB"]);
    assert_eq!(notes_of(&mut stranger).await, Vec::<String>::new());

    hub.admin.put("/api/projects/WEB/modules/notes", json!({ "enabled": false })).await;
    assert_eq!(notes_of(&mut hub.admin).await, ["noteSEC"], "a project without the module offers none of its fields");
}

/// The names of the fields the module adds, as the query editor of `who` lists them.
async fn notes_of(who: &mut Client) -> Vec<String> {
    let fields = who.get("/api/search/fields").await;
    let names: Vec<String> = fields.as_array().expect("fields").iter().map(|field| field["name"].as_str().unwrap_or("").to_string()).collect();
    assert!(names.contains(&"assignee".to_string()), "the core's fields are there for everybody");

    names.into_iter().filter(|name| name.starts_with("note")).collect()
}
