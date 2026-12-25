//! Custom fields (TEAM-217): a project's administrator defines them, whoever edits an issue sets
//! them together with the issue, and the query language finds issues by them as `cf.<key>`.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{other_org, test_app, Client};
use hub_app::db::query_all;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const FIELDS: &str = "/api/m/fields/projects/WEB/fields";

struct Hub {
    app: App,
    admin: Client,
}

/// A server with these modules and the issues WEB-1 to WEB-3.
async fn hub(ids: &[&str]) -> Hub {
    let app = test_app(modules().into_iter().filter(|module| ids.contains(&module.meta().id)).collect());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let mut hub = Hub { app, admin };
    hub.project("WEB", false, 3).await;

    hub
}

/// The same with a field of each type: severity (Low, Medium, High), client, cost and launch.
async fn defined() -> Hub {
    let mut hub = hub(&["fields"]).await;
    hub.define("WEB", json!({ "name": "Severity", "type": "select", "options": [{ "name": "Low" }, { "name": "Medium" }, { "name": "High" }] }))
        .await;
    hub.define("WEB", json!({ "name": "Client", "type": "text" })).await;
    hub.define("WEB", json!({ "name": "Cost", "type": "number" })).await;
    hub.define("WEB", json!({ "name": "Launch", "type": "date" })).await;

    hub
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

fn strings(list: &Value, what: &str) -> Vec<String> {
    list.as_array().expect("a list").iter().map(|item| item[what].as_str().unwrap_or("").to_string()).collect()
}

/// The field with this key in an answer of the module.
fn field<'a>(fields: &'a Value, key: &str) -> &'a Value {
    fields.as_array().expect("fields").iter().find(|field| field["key"] == key).unwrap_or_else(|| panic!("no field {key}: {fields}"))
}

fn ext(fields: Value) -> Value {
    json!({ "ext": { "fields": fields } })
}

async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "machine" })).await["token"].as_str().expect("a token").to_string();
    let mut client = Client::new(person.router.clone());
    client.bearer = Some(token);

    client
}

/// What a tool answers, and whether it refused.
async fn tool(machine: &mut Client, name: &str, arguments: Value) -> (bool, String) {
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
    let answer = machine.post("/api/m/agents/mcp", call).await;

    (answer["result"]["isError"] == true, answer["result"]["content"][0]["text"].as_str().unwrap_or("").to_string())
}

impl Hub {
    /// A project with this many issues.
    async fn project(&mut self, key: &str, private: bool, issues: usize) {
        self.admin.post("/api/projects", json!({ "key": key, "name": format!("Project {key}"), "isPrivate": private })).await;

        for number in 1..=issues {
            self.admin.post("/api/issues", json!({ "projectKey": key, "summary": format!("Issue {number}") })).await;
        }
    }

    async fn define(&mut self, project: &str, field: Value) -> Value {
        self.admin.post(&format!("/api/m/fields/projects/{project}/fields"), field).await
    }

    async fn fields(&mut self) -> Value {
        self.admin.get(FIELDS).await
    }

    /// Sends a change of the field with this key, as the administrator.
    async fn change(&mut self, key: &str, patch: Value) -> (StatusCode, Value) {
        let id = field(&self.fields().await, key)["id"].clone();

        self.admin.send(Method::PATCH, &format!("{FIELDS}/{id}"), Some(patch)).await
    }

    async fn set(&mut self, issue: &str, fields: Value) {
        self.admin.patch(&format!("/api/issues/{issue}"), ext(fields)).await;
    }

    /// Expects these values refused with nothing changed, and answers the message.
    async fn not_set(&mut self, fields: Value) -> String {
        let before = self.state();
        let (status, answer) = self.admin.send(Method::PATCH, "/api/issues/WEB-1", Some(ext(fields.clone()))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{fields}: {answer}");
        assert_eq!(self.state(), before, "{fields} left something");

        message(&answer).to_string()
    }

    /// The values the page of an issue shows, by key.
    async fn values(&mut self, issue: &str) -> Value {
        let panel = self.admin.get(&format!("/api/issues/{issue}")).await["panels"]["fields"].clone();

        panel
            .as_array()
            .expect("a panel")
            .iter()
            .map(|field| (field["key"].as_str().unwrap().to_string(), field["value"].clone()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    /// The error of a query that cannot be answered.
    async fn query_error(&mut self, query: &str) -> String {
        error_of(&mut self.admin, query).await
    }

    fn rows(&self, sql: &str) -> Vec<Value> {
        self.app
            .read(|connection| query_all(connection, sql, [], |row| row.get::<_, String>(0)))
            .expect("rows")
            .into_iter()
            .map(|text| serde_json::from_str(&text).expect("JSON"))
            .collect()
    }

    fn history(&self) -> Vec<Value> {
        self.rows("SELECT json_array(i.key, c.field, c.old_value, c.new_value) FROM change c JOIN issue i ON i.id = c.issue_id ORDER BY c.id")
    }

    fn events(&self) -> Vec<Value> {
        self.rows(
            "SELECT json_array(e.kind, i.key, json_extract(e.payload, '$.fields')) FROM event e LEFT JOIN issue i ON i.id = e.issue_id ORDER BY e.id",
        )
    }

    fn audited(&self) -> Vec<Value> {
        self.rows("SELECT json_extract(detail, '$.changes') FROM org_audit WHERE kind = 'settings.changed' ORDER BY id")
    }

    /// Everything a refusal must leave alone.
    fn state(&self) -> Vec<Vec<Value>> {
        vec![
            self.rows("SELECT json_array(key, name, issue_seq) FROM project ORDER BY id"),
            self.rows("SELECT json_array(key, updated_at) FROM issue ORDER BY id"),
            self.rows("SELECT json_array(id, project_id, key, name, type, position, archived) FROM fields_field ORDER BY id"),
            self.rows("SELECT json_array(id, field_id, name, position, archived) FROM fields_option ORDER BY id"),
            self.rows("SELECT json_array(issue_id, field_id, text, folded, number, option_id) FROM fields_value ORDER BY 1"),
            self.history(),
            self.events(),
            self.audited(),
        ]
    }
}

async fn error_of(who: &mut Client, query: &str) -> String {
    let encoded: String = query.bytes().map(|byte| format!("%{byte:02X}")).collect();
    let (_, answer) = who.send(Method::GET, &format!("/api/search?q={encoded}"), None).await;
    let error = if answer["error"]["message"].is_string() { &answer["error"]["message"] } else { &answer["error"] };

    error.as_str().unwrap_or_else(|| panic!("\"{query}\" was answered: {answer}")).to_string()
}

// ---- what a project defines ----

/// A server that had no such module gets it switched on, with nothing to show on the issues it has.
/// Who switches it off afterwards keeps it off when the server starts again.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_from_before_the_module_gets_it_and_a_project_can_keep_it_off() {
    let directory = std::env::temp_dir().join(format!("team-hub-fields-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let start = |modules| build_router(App::new(Config::for_tests(directory.clone()), modules).expect("the application starts"));
    let mut admin = Client::new(start(Vec::new()));
    admin.setup(true).await;
    let before = admin.get("/api/issues/WEB-1").await;

    admin.router = start(modules());
    assert_eq!(admin.get(FIELDS).await, json!([]));
    let mut issue = admin.get("/api/issues/WEB-1").await;
    assert!(issue["panels"].get("fields").is_none() && issue["ext"].get("fields").is_none(), "{issue}");
    // Whatever the other modules add is not of interest here.
    issue["panels"] = before["panels"].clone();
    issue["ext"] = before["ext"].clone();
    assert_eq!(issue, before);

    admin.put("/api/projects/WEB/modules/fields", json!({ "enabled": false })).await;
    admin.post("/api/projects", json!({ "key": "OPS", "name": "Operations" })).await;
    admin.router = start(modules());
    assert_eq!(admin.refused(Method::GET, FIELDS, None).await, StatusCode::NOT_FOUND);
    let (status, answer) = admin.send(Method::PATCH, "/api/issues/WEB-1", Some(ext(json!({ "severity": "High" })))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(admin.get("/api/m/fields/projects/OPS/fields").await, json!([]));

    admin.put("/api/admin/modules/fields", json!({ "enabled": false })).await;
    admin.router = start(modules());
    assert_eq!(admin.refused(Method::GET, "/api/m/fields/projects/OPS/fields", None).await, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_defines_fields_of_four_types() {
    let mut hub = defined().await;
    let fields = hub.fields().await;

    assert_eq!(strings(&fields, "key"), ["severity", "client", "cost", "launch"]);
    assert_eq!(strings(&fields, "type"), ["select", "text", "number", "date"]);
    let severity = field(&fields, "severity");
    assert_eq!(
        (strings(&severity["options"], "name"), &severity["archived"], &severity["issues"]),
        (vec!["Low".into(), "Medium".into(), "High".into()], &json!(false), &json!(0))
    );

    // The key comes from the name, is free in the project, and can be chosen.
    assert_eq!(hub.define("WEB", json!({ "name": "  Koszt   całkowity ", "type": "number" })).await[4]["key"], "koszt-calkowity");
    assert_eq!(hub.define("WEB", json!({ "name": "Cost!", "type": "number" })).await[5]["key"], "cost-2");
    assert_eq!(hub.define("WEB", json!({ "name": "費用", "type": "number" })).await[6]["key"], "field");
    assert_eq!(hub.define("WEB", json!({ "name": "Who pays", "type": "text", "key": "payer" })).await[7]["key"], "payer");
    assert_eq!(hub.fields().await[4]["name"], "Koszt całkowity");

    // Another project has fields of its own.
    hub.project("OPS", false, 0).await;
    assert_eq!(hub.define("OPS", json!({ "name": "Cost", "type": "text" })).await[0]["key"], "cost");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_administrator_of_the_project_defines_its_fields() {
    let mut hub = defined().await;
    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    let (mut viewer, viewer_id) = hub.admin.member("Wera Viewer", "wera@example.com").await;
    let (mut lead, lead_id) = hub.admin.member("Lena Lead", "lena@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    hub.admin.put(&format!("/api/projects/WEB/members/{lead_id}"), json!({ "role": "admin" })).await;
    let app = hub.app.clone();
    let (mut stranger, _) = other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let fields = hub.fields().await;
    let id = &field(&fields, "client")["id"];
    let ids: Vec<&Value> = fields.as_array().unwrap().iter().rev().map(|field| &field["id"]).collect();
    let changes = [
        (Method::POST, FIELDS.to_string(), json!({ "name": "New", "type": "text" })),
        (Method::PATCH, format!("{FIELDS}/{id}"), json!({ "archived": true })),
        (Method::DELETE, format!("{FIELDS}/{id}"), Value::Null),
        (Method::PUT, "/api/m/fields/projects/WEB/order".to_string(), json!(ids)),
    ];
    let before = hub.state();

    for (who, read, changed) in [
        (&mut member, StatusCode::OK, StatusCode::FORBIDDEN),
        (&mut viewer, StatusCode::OK, StatusCode::FORBIDDEN),
        (&mut stranger, StatusCode::NOT_FOUND, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(who.send(Method::GET, FIELDS, None).await.0, read);

        for (method, path, body) in &changes {
            assert_eq!(who.refused(method.clone(), path, Some(body.clone())).await, changed, "{method} {path}");
        }
    }
    assert_eq!(hub.state(), before);

    for (method, path, body) in &changes[..3] {
        let (status, answer) = lead.send(method.clone(), path, Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");
    }

    // A private project, and one that has switched the module off, are not there.
    hub.project("SEC", true, 0).await;
    assert_eq!(member.refused(Method::GET, "/api/m/fields/projects/SEC/fields", None).await, StatusCode::NOT_FOUND);
    hub.admin.put("/api/projects/WEB/modules/fields", json!({ "enabled": false })).await;
    assert_eq!(hub.admin.refused(Method::GET, FIELDS, None).await, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definition_that_makes_no_sense_is_refused() {
    let mut hub = defined().await;
    hub.project("OPS", false, 0).await;
    let foreign = hub.define("OPS", json!({ "name": "Place", "type": "select", "options": [{ "name": "Here" }] })).await[0].clone();
    let long = "x".repeat(61);
    let many: Vec<Value> = (0..101).map(|number| json!({ "name": format!("Option {number}") })).collect();
    let before = hub.state();

    for (new, status, why) in [
        (json!({ "name": " ", "type": "text" }), 400, "A field needs a name of 1 to 60 characters"),
        (json!({ "name": long, "type": "text" }), 400, "A field needs a name of 1 to 60 characters"),
        (json!({ "name": "SEVERITY", "type": "text" }), 409, "There is already a field called \"SEVERITY\""),
        (json!({ "name": "New", "type": "text", "key": "cost" }), 409, "There is already a field with the key \"cost\""),
        (json!({ "name": "New", "type": "text", "key": "New one" }), 400, "A key has lower-case letters and digits"),
        (json!({ "name": "New", "type": "text", "key": "" }), 400, "A key has lower-case letters and digits"),
        (json!({ "name": "New", "type": "text", "key": "x".repeat(41) }), 400, "up to 40 characters"),
        (json!({ "name": "New", "type": "text", "options": [{ "name": "A" }] }), 400, "Only a field of the type select has options"),
        (json!({ "name": "New", "type": "select", "options": [{ "name": "A" }, { "name": " a " }] }), 400, "The option \"a\" is there twice"),
        (
            json!({ "name": "New", "type": "select", "options": [{ "name": "Żółty" }, { "name": "żółty" }] }),
            400,
            "The option \"żółty\" is there twice",
        ),
        (json!({ "name": "New", "type": "select", "options": [{ "name": "" }] }), 400, "An option needs a name of 1 to 60 characters"),
        (json!({ "name": "New", "type": "select", "options": many }), 400, "A field has at most 100 options"),
        (json!({ "name": "New", "type": "money" }), 422, ""),
    ] {
        let (answered, answer) = hub.admin.send(Method::POST, FIELDS, Some(new.clone())).await;
        assert!(answered.as_u16() == status && message(&answer).contains(why), "{new}: {answered} {answer}");
        assert_eq!(hub.state(), before, "{new}");
    }

    let low = field(&hub.fields().await, "severity")["options"][0].clone();
    for (key, patch, status, why) in [
        ("severity", json!({ "name": "client" }), 409, "There is already a field called \"client\""),
        ("client", json!({ "options": [] }), 400, "Only a field of the type select has options"),
        ("severity", json!({ "options": [foreign["options"][0]] }), 400, "That option does not belong to this field"),
        ("severity", json!({ "options": [low, { "id": low["id"], "name": "Again" }] }), 400, "The option \"Again\" is there twice"),
    ] {
        let (answered, answer) = hub.change(key, patch.clone()).await;
        assert!(answered.as_u16() == status && message(&answer).contains(why), "{patch}: {answered} {answer}");
        assert_eq!(hub.state(), before, "{patch}");
    }

    // The field of another project is not one of this one.
    for method in [Method::PATCH, Method::DELETE] {
        let answer = hub.admin.send(method, &format!("{FIELDS}/{}", foreign["id"]), Some(json!({ "archived": true }))).await;
        assert_eq!((answer.0, message(&answer.1)), (StatusCode::NOT_FOUND, "Field not found"));
    }
    assert_eq!(hub.state(), before);

    for number in 4..50 {
        hub.define("WEB", json!({ "name": format!("Field {number}"), "type": "text" })).await;
    }
    let (status, answer) = hub.admin.send(Method::POST, FIELDS, Some(json!({ "name": "One more", "type": "text" }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "A project has at most 50 fields"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_options_of_a_field_are_changed_as_a_whole_list() {
    let mut hub = defined().await;
    hub.set("WEB-1", json!({ "severity": "High" })).await;
    let options = field(&hub.fields().await, "severity")["options"].clone();
    let (low, medium, high) = (&options[0]["id"], &options[1]["id"], &options[2]["id"]);
    assert_eq!(high.is_i64().then(|| options[2]["issues"].clone()), Some(json!(1)));

    // Two swap their names, one goes, one is new, and the order is the list's.
    let list = json!([{ "id": high, "name": "Low" }, { "name": "Urgent" }, { "id": low, "name": "High" }]);
    let (status, fields) = hub.change("severity", json!({ "options": list })).await;
    assert_eq!(status, StatusCode::OK, "{fields}");
    assert_eq!(strings(&field(&fields, "severity")["options"], "name"), ["Low", "Urgent", "High"]);
    assert_eq!(hub.values("WEB-1").await["severity"], "Low", "the issue follows the option, not its name");
    assert!(!fields.to_string().contains(&format!("\"id\":{medium},\"name\":\"Medium\"")));

    // One that an issue has stays, archived or not.
    let (status, answer) = hub.change("severity", json!({ "options": [{ "id": low, "name": "High" }] })).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "Issues have the option \"Low\", so it can only be archived"));
    let list = json!([{ "id": high, "name": "Low", "archived": true }, { "id": low, "name": "High" }]);
    let (_, fields) = hub.change("severity", json!({ "options": list })).await;
    assert_eq!(field(&fields, "severity")["options"][0], json!({ "id": high, "name": "Low", "archived": true, "issues": 1 }));

    // The page of the issue still shows it, and does not offer it.
    let panel = hub.admin.get("/api/issues/WEB-1").await["panels"]["fields"][0].clone();
    assert_eq!(panel, json!({ "key": "severity", "name": "Severity", "type": "select", "value": "Low", "options": ["High"] }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_is_archived_first_and_deleted_after() {
    let mut hub = defined().await;
    hub.set("WEB-1", json!({ "client": "Acme", "cost": 5 })).await;
    let id = field(&hub.fields().await, "client")["id"].clone();

    let (status, answer) = hub.admin.send(Method::DELETE, &format!("{FIELDS}/{id}"), None).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "Only an archived field can be deleted"));

    // Archived: gone from the issue, the searches and the offer, its value kept.
    let (_, fields) = hub.change("client", json!({ "archived": true })).await;
    assert_eq!((&field(&fields, "client")["archived"], &field(&fields, "client")["issues"]), (&json!(true), &json!(1)));
    assert!(hub.values("WEB-1").await.get("client").is_none());
    assert_eq!(hub.not_set(json!({ "client": "Other" })).await, "The field \"Client\" is archived");
    assert_eq!(hub.not_set(json!({ "client": null })).await, "The field \"Client\" is archived");
    assert_eq!(hub.query_error("cf.client = Acme").await, "Unknown field \"cf.client\"");

    hub.change("client", json!({ "archived": false })).await;
    assert_eq!(hub.values("WEB-1").await["client"], "Acme");

    hub.change("client", json!({ "archived": true })).await;
    let fields = hub.admin.delete(&format!("{FIELDS}/{id}")).await;
    assert_eq!(strings(&fields, "key"), ["severity", "cost", "launch"]);
    assert_eq!(hub.rows("SELECT json_array(field_id, number) FROM fields_value").len(), 1, "its values went with it, the others stayed");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fields_are_put_in_another_order() {
    let mut hub = defined().await;
    let ids: Vec<Value> = hub.fields().await.as_array().unwrap().iter().map(|field| field["id"].clone()).collect();
    let order = "/api/m/fields/projects/WEB/order";

    let fields = hub.admin.put(order, json!([ids[3], ids[0], ids[2], ids[1]])).await;
    assert_eq!(strings(&fields, "key"), ["launch", "severity", "cost", "client"]);

    for wrong in [json!([ids[3]]), json!([ids[0], ids[0], ids[1], ids[2]]), json!([ids[0], ids[1], ids[2], ids[3], 999])] {
        assert_eq!(hub.admin.refused(Method::PUT, order, Some(wrong)).await, StatusCode::CONFLICT);
    }
    assert_eq!(strings(&hub.fields().await, "key"), ["launch", "severity", "cost", "client"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definition_goes_to_the_audit_log_and_tells_the_open_pages() {
    let mut hub = hub(&["fields"]).await;
    let events = hub.events().len();
    hub.define("WEB", json!({ "name": "Severity", "type": "select", "options": [{ "name": "Low" }, { "name": "High" }] })).await;
    let audited = hub.audited();
    assert_eq!((audited.len(), &audited[0]["severity.type"]), (1, &json!({ "from": null, "to": "select" })));

    let options = field(&hub.fields().await, "severity")["options"].clone();
    let list = json!([options[0], { "id": options[1]["id"], "name": "High", "archived": true }]);
    hub.change("severity", json!({ "name": "How bad", "options": list })).await;
    assert_eq!(
        hub.audited()[1],
        json!({
            "severity.name": { "from": "Severity", "to": "How bad" },
            "severity.options": { "from": ["Low", "High"], "to": ["Low"] },
            "severity.archivedOptions": { "from": null, "to": ["High"] },
        })
    );
    assert_eq!(hub.events()[events..], vec![json!(["project.updated", null, null]); 2]);

    // The same again changes nothing, and says nothing.
    let before = hub.state();
    let (status, _) = hub.change("severity", json!({ "name": "How bad", "archived": false, "options": list })).await;
    assert_eq!((status, hub.state()), (StatusCode::OK, before));
}

// ---- the values of an issue ----

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_is_given_values_with_its_other_fields() {
    let mut hub = defined().await;
    let events = hub.events().len();

    let values = json!({ "severity": "high", "client": "  Żółta   Łódź ", "cost": 12.5, "launch": "2026-11-30" });
    hub.admin.patch("/api/issues/WEB-1", json!({ "summary": "Uno", "ext": { "fields": values } })).await;
    assert_eq!(hub.values("WEB-1").await, json!({ "severity": "High", "client": "Żółta Łódź", "cost": 12.5, "launch": "2026-11-30" }));

    let mut history = hub.history();
    history.sort_by_key(Value::to_string);
    assert_eq!(
        history,
        [
            json!(["WEB-1", "ext:Client", null, "Żółta Łódź"]),
            json!(["WEB-1", "ext:Cost", null, "12.5"]),
            json!(["WEB-1", "ext:Launch", null, "2026-11-30"]),
            json!(["WEB-1", "ext:Severity", null, "High"]),
            json!(["WEB-1", "summary", "Issue 1", "Uno"]),
        ]
    );
    assert_eq!(hub.events()[events..], [json!(["issue.updated", "WEB-1", ["summary", "fields"]])]);

    // What is not named stays, what is the same is no change, null and a blank text take a value off.
    hub.set("WEB-1", json!({ "cost": 7, "severity": "High", "launch": null, "client": " " })).await;
    assert_eq!(hub.values("WEB-1").await, json!({ "severity": "High", "client": null, "cost": 7.0, "launch": null }));
    let mut changes = hub.history()[5..].to_vec();
    changes.sort_by_key(Value::to_string);
    assert_eq!(
        changes,
        [
            json!(["WEB-1", "ext:Client", "Żółta Łódź", null]),
            json!(["WEB-1", "ext:Cost", "12.5", "7"]),
            json!(["WEB-1", "ext:Launch", "2026-11-30", null])
        ]
    );

    let before = hub.state();
    hub.set("WEB-1", json!({ "cost": 7.0, "severity": "High", "launch": null })).await;
    hub.set("WEB-1", json!({})).await;
    assert_eq!(hub.state(), before);

    // A new issue comes with its values.
    let issue = json!({ "projectKey": "WEB", "summary": "Four", "ext": { "fields": { "severity": "Low" } } });
    assert_eq!(hub.admin.post("/api/issues", issue).await["key"], "WEB-4");
    assert_eq!(hub.values("WEB-4").await["severity"], "Low");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_does_not_fit_is_refused_and_leaves_nothing() {
    let mut hub = defined().await;
    hub.project("OPS", false, 1).await;
    hub.define("OPS", json!({ "name": "Place", "type": "select", "options": [{ "name": "Here" }] })).await;
    hub.set("WEB-1", json!({ "severity": "Low", "cost": 1 })).await;

    for (fields, why) in [
        (json!({ "nothing": "x" }), "The project has no field with the key \"nothing\""),
        (json!({ "place": "Here" }), "The project has no field with the key \"place\""),
        (json!({ "severity": "Here" }), "\"Severity\" has no option \"Here\""),
        (json!({ "severity": 1 }), "\"Severity\" takes the name of an option"),
        (json!({ "client": 5 }), "\"Client\" takes a text"),
        (json!({ "client": ["x"] }), "\"Client\" takes a text"),
        (json!({ "client": "ż".repeat(256) }), "\"Client\" is longer than 255 characters"),
        (json!({ "cost": "12" }), "\"Cost\" takes a number"),
        (json!({ "cost": true }), "\"Cost\" takes a number"),
        (json!({ "launch": 20261130 }), "\"Launch\" takes a date (YYYY-MM-DD)"),
        (json!({ "launch": "2026-02-30" }), "\"Launch\" takes a date (YYYY-MM-DD)"),
        (json!({ "launch": "tomorrow" }), "\"Launch\" takes a date (YYYY-MM-DD)"),
        (json!({ "launch": "+12026-01-01" }), "\"Launch\" takes a date (YYYY-MM-DD)"),
        (json!("x"), "The fields of an issue are sent as an object: a value for each key"),
        // The first of the two is fine, and does not stay.
        (json!({ "cost": 9, "severity": "Worst" }), "\"Severity\" has no option \"Worst\""),
    ] {
        assert_eq!(hub.not_set(fields.clone()).await, why, "{fields}");
    }

    hub.set("WEB-1", json!({ "client": "ż".repeat(255) })).await;
}

/// The form for a new issue and the bulk edit: one value that does not fit refuses everything.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_issue_and_a_bulk_edit_take_all_their_values_or_none() {
    let mut hub = defined().await;
    hub.set("WEB-1", json!({ "severity": "Low", "client": "Acme" })).await;
    hub.set("WEB-2", json!({ "client": "Bolt" })).await;
    let bulk = |fields: Value| json!({ "keys": ["WEB-1", "WEB-2"], "patch": { "priority": 1, "ext": { "fields": fields } } });

    let before = hub.state();
    for (path, body, why) in [
        (
            "/api/issues",
            json!({ "projectKey": "WEB", "summary": "Four", "ext": { "fields": { "severity": "High", "cost": "12a" } } }),
            "\"Cost\" takes a number",
        ),
        ("/api/issues/bulk", bulk(json!({ "severity": "High", "launch": "0000-01-01" })), "WEB-1: \"Launch\" takes a date (YYYY-MM-DD)"),
    ] {
        let (status, answer) = hub.admin.send(Method::POST, path, Some(body)).await;
        assert_eq!((status, message(&answer)), (StatusCode::BAD_REQUEST, why));
        assert_eq!(hub.state(), before, "{path} left something");
    }

    // One set, one emptied, and those not named left as they are on each issue.
    hub.admin.post("/api/issues/bulk", bulk(json!({ "cost": 5, "severity": null }))).await;
    assert_eq!(hub.values("WEB-1").await, json!({ "severity": null, "client": "Acme", "cost": 5.0, "launch": null }));
    assert_eq!(hub.values("WEB-2").await, json!({ "severity": null, "client": "Bolt", "cost": 5.0, "launch": null }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_option_archived_since_it_was_set_stays_and_is_not_set_anew() {
    let mut hub = defined().await;
    hub.set("WEB-1", json!({ "severity": "High" })).await;
    let mut options = field(&hub.fields().await, "severity")["options"].clone();
    options[2]["archived"] = json!(true);
    assert_eq!(hub.change("severity", json!({ "options": options })).await.0, StatusCode::OK);

    let before = hub.state();
    hub.set("WEB-1", json!({ "severity": "High" })).await;
    assert_eq!(hub.state(), before);
    let (status, answer) = hub.admin.send(Method::PATCH, "/api/issues/WEB-2", Some(ext(json!({ "severity": "High" })))).await;
    assert_eq!((status, message(&answer)), (StatusCode::BAD_REQUEST, "The option \"High\" of \"Severity\" is archived"));

    hub.set("WEB-1", json!({ "severity": "Low" })).await;
    assert_eq!(hub.not_set(json!({ "severity": "High" })).await, "The option \"High\" of \"Severity\" is archived");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_who_may_edit_the_issue_sets_its_fields() {
    let mut hub = defined().await;
    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    let (mut viewer, viewer_id) = hub.admin.member("Wera Viewer", "wera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    let app = hub.app.clone();
    let (mut stranger, _) = other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let before = hub.state();
    let patch = ext(json!({ "severity": "High" }));

    assert_eq!(viewer.refused(Method::PATCH, "/api/issues/WEB-1", Some(patch.clone())).await, StatusCode::FORBIDDEN);
    assert_eq!(stranger.refused(Method::PATCH, "/api/issues/WEB-1", Some(patch.clone())).await, StatusCode::NOT_FOUND);
    assert_eq!(hub.state(), before);

    member.patch("/api/issues/WEB-1", patch).await;
    assert_eq!(viewer.get("/api/issues/WEB-1").await["panels"]["fields"][0]["value"], "High", "who sees the issue sees its fields");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_issue_or_project_takes_its_values_along() {
    let mut hub = defined().await;
    hub.set("WEB-1", json!({ "severity": "High", "cost": 1 })).await;
    hub.set("WEB-2", json!({ "severity": "High" })).await;

    hub.admin.delete("/api/issues/WEB-1").await;
    assert_eq!(field(&hub.fields().await, "severity")["issues"], 1);
    hub.admin.delete("/api/projects/WEB?confirm=WEB").await;
    let left = hub.rows("SELECT json_array((SELECT count(*) FROM project), (SELECT count(*) FROM fields_field), (SELECT count(*) FROM fields_option), (SELECT count(*) FROM fields_value))");
    assert_eq!(left, [json!([0, 0, 0, 0])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn values_survive_the_same_jira_export_imported_twice() {
    let mut hub = hub(&["fields", "jira"]).await;
    let mut machine = with_token(&mut hub.admin).await;

    for (summary, cost) in [("Pay by card", 5), ("Pay by phone", 6)] {
        let csv = format!("Summary,Issue key,Project key,Project name,Issue Type,Status\n{summary},SHOP-1,SHOP,Shop,Task,To Do\n");
        let headers = [("content-type", "text/csv".to_string()), ("x-filename", "export.csv".to_string())];
        let (status, upload) = machine.send_raw("/api/m/jira/csv", &headers, csv.into_bytes()).await;
        assert_eq!(status, StatusCode::OK, "{upload}");
        let mut job = hub.admin.post(&format!("/api/m/jira/csv/{}/import", upload["uploadId"]), json!({})).await;

        while matches!(job["state"].as_str(), Some("queued" | "running")) {
            tokio::time::sleep(Duration::from_millis(10)).await;
            job = hub.admin.get(&format!("/api/m/jira/jobs/{}", job["id"])).await;
        }
        assert_eq!(job["state"], "done", "{job}");
        let issue = hub.admin.get("/api/issues/SHOP-1").await;
        assert_eq!(issue["issue"]["summary"].as_str().or(issue["summary"].as_str()), Some(summary), "{issue}");

        if cost == 5 {
            hub.define("SHOP", json!({ "name": "Cost", "type": "number" })).await;
            hub.set("SHOP-1", json!({ "cost": cost })).await;
        }
    }

    assert_eq!(hub.values("SHOP-1").await, json!({ "cost": 5.0 }));
}

// ---- the query language ----

#[tokio::test(flavor = "multi_thread")]
async fn a_query_finds_issues_by_each_type_of_field() {
    let mut hub = defined().await;
    hub.set("WEB-1", json!({ "severity": "High", "client": "Żółta Łódź 7", "cost": -2.5, "launch": "2026-01-10" })).await;
    hub.set("WEB-2", json!({ "severity": "Low", "client": "100% \"Acme\"", "cost": 100, "launch": "2026-03-01" })).await;
    // WEB-3 has nothing set. A project without the fields is never found.
    hub.project("OPS", false, 1).await;

    for (query, found) in [
        ("cf.severity = High", vec![1]),
        ("cf.severity = high", vec![1]),
        ("CF.Severity = High", vec![1]),
        ("cf.severity != High", vec![2, 3]),
        ("cf.severity in (High, Low)", vec![1, 2]),
        ("cf.severity not in (High, Low)", vec![3]),
        ("cf.severity is empty", vec![3]),
        ("cf.severity is not empty", vec![1, 2]),
        ("cf.client = \"żółta łódź 7\"", vec![1]),
        ("cf.client != \"żółta łódź 7\"", vec![2, 3]),
        ("cf.client ~ ŁÓDŹ", vec![1]),
        ("cf.client ~ 7", vec![1]),
        ("cf.client ~ \"0%\"", vec![2]),
        ("cf.client ~ \"_\"", vec![]),
        ("cf.client !~ acme", vec![1, 3]),
        ("cf.client is empty", vec![3]),
        ("cf.cost = 100", vec![2]),
        ("cf.cost = -2.5", vec![1]),
        ("cf.cost != 100", vec![1, 3]),
        ("cf.cost in (100, 7)", vec![2]),
        ("cf.cost not in (100, 7)", vec![1, 3]),
        ("cf.cost > -2.5", vec![2]),
        ("cf.cost >= -2.5", vec![1, 2]),
        ("cf.cost < 20", vec![1]),
        ("cf.cost <= 100", vec![1, 2]),
        ("cf.launch = 2026-01-10", vec![1]),
        ("cf.launch != 2026-01-10", vec![2, 3]),
        ("cf.launch < 2026-03-01", vec![1]),
        ("cf.launch >= 2026-03-01", vec![2]),
        ("cf.launch < now()", vec![1, 2]),
        ("cf.launch is empty", vec![3]),
        ("cf.severity = High OR cf.cost > 50", vec![1, 2]),
        ("NOT cf.severity = High AND project = WEB", vec![2, 3]),
    ] {
        let mut keys = hub.admin.search_keys(query).await;
        keys.sort();
        assert_eq!(keys, found.iter().map(|number| format!("WEB-{number}")).collect::<Vec<_>>(), "{query}");
    }

    for (query, why) in [
        ("cf.severity ~ High", "That operator cannot be used with \"cf.severity\""),
        ("cf.severity > High", "That operator cannot be used with \"cf.severity\""),
        ("cf.severity = Worst", "There is no option called \"Worst\""),
        ("cf.severity = now()", "A function cannot be used with \"cf.severity\""),
        ("cf.client > a", "That operator cannot be used with \"cf.client\""),
        ("cf.cost ~ 1", "That operator cannot be used with \"cf.cost\""),
        ("cf.cost > much", "\"cf.cost\" is compared with a number"),
        ("cf.cost = NaN", "\"cf.cost\" is compared with a number"),
        ("cf.cost < inf", "\"cf.cost\" is compared with a number"),
        ("cf.launch ~ 2026", "That operator cannot be used with \"cf.launch\""),
        ("cf.launch in (2026-01-10)", "That operator cannot be used with \"cf.launch\""),
        ("cf.nothing = 1", "Unknown field \"cf.nothing\""),
        ("cf. = 1", "Unknown field \"cf.\""),
    ] {
        assert_eq!(hub.query_error(query).await, why, "{query}");
    }

    // What somebody writes is a value, never SQL.
    assert_eq!(hub.admin.search_keys("cf.client = \"x') OR 1=1 --\"").await, Vec::<String>::new());

    // The issues that have an archived option are still found by it.
    let mut options = field(&hub.fields().await, "severity")["options"].clone();
    options[2]["archived"] = json!(true);
    hub.change("severity", json!({ "options": options })).await;
    assert_eq!(hub.admin.search_keys("cf.severity = High").await, ["WEB-1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_made_of_digits_is_found_as_it_was_typed() {
    let mut hub = defined().await;
    hub.define("WEB", json!({ "name": "Release", "type": "select", "options": [{ "name": "1.1" }, { "name": "1.10" }] })).await;
    hub.set("WEB-1", json!({ "release": "1.1", "client": "7", "cost": 1.1 })).await;
    hub.set("WEB-2", json!({ "release": "1.10", "client": "007", "cost": 7 })).await;

    for (query, found) in [
        ("cf.release = 1.1", "WEB-1"),
        ("cf.release = 1.10", "WEB-2"),
        ("cf.client = 7", "WEB-1"),
        ("cf.client = 007", "WEB-2"),
        ("cf.client ~ 00", "WEB-2"),
        // A number is compared as one, however it is written.
        ("cf.cost = 1.10", "WEB-1"),
        ("cf.cost = 007", "WEB-2"),
    ] {
        assert_eq!(hub.admin.search_keys(query).await, [found], "{query}");
    }

    assert_eq!(hub.query_error("cf.release = 1.100").await, "There is no option called \"1.100\"");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_key_in_several_projects_is_asked_by_each_project_s_type() {
    let mut hub = defined().await;
    hub.project("OPS", false, 2).await;
    hub.define("OPS", json!({ "name": "Cost", "type": "text" })).await;
    hub.set("WEB-1", json!({ "cost": 7 })).await;
    hub.set("OPS-1", json!({ "cost": "7" })).await;

    let mut found = hub.admin.search_keys("cf.cost = 7").await;
    found.sort();
    assert_eq!(found, ["OPS-1", "WEB-1"]);
    // Only a number is compared, and only a text is searched in.
    assert_eq!(hub.admin.search_keys("cf.cost > 1").await, ["WEB-1"]);
    assert_eq!(hub.admin.search_keys("cf.cost ~ 7").await, ["OPS-1"]);
    let mut found = hub.admin.search_keys("cf.cost is empty").await;
    found.sort();
    assert_eq!(found, ["OPS-2", "WEB-2", "WEB-3"]);
    assert_eq!(hub.query_error("cf.cost = now()").await, "A function cannot be used with \"cf.cost\"");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_says_nothing_of_the_fields_of_projects_the_person_does_not_see() {
    let mut hub = defined().await;
    let (mut member, _) = hub.admin.member("Mia Member", "mia@example.com").await;
    let app = hub.app.clone();
    let (mut stranger, _) = other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    hub.project("SEC", true, 1).await;
    hub.define("SEC", json!({ "name": "Weapon", "type": "select", "options": [{ "name": "Rope" }] })).await;
    hub.define("SEC", json!({ "name": "Severity", "type": "select", "options": [{ "name": "Deadly" }] })).await;
    hub.set("SEC-1", json!({ "weapon": "Rope", "severity": "Deadly" })).await;
    assert_eq!(hub.admin.search_keys("cf.severity = Deadly").await, ["SEC-1"]);

    // As if the field, or the option, were nowhere.
    assert_eq!(error_of(&mut member, "cf.weapon = Rope").await, "Unknown field \"cf.weapon\"");
    assert_eq!(error_of(&mut member, "cf.weapon > 1").await, "Unknown field \"cf.weapon\"");
    assert_eq!(error_of(&mut member, "cf.severity = Deadly").await, "There is no option called \"Deadly\"");
    assert_eq!(member.search_keys("cf.severity is not empty").await, Vec::<String>::new());
    assert_eq!(error_of(&mut stranger, "cf.severity = High").await, "Unknown field \"cf.severity\"");

    let mut all = vec!["cf.client", "cf.cost", "cf.launch", "cf.severity"];
    assert_eq!(offered(&mut member).await, all);
    assert_eq!(offered(&mut stranger).await, Vec::<String>::new());
    all.push("cf.weapon");
    assert_eq!(offered(&mut hub.admin).await, all);

    // Nor of those of a project that has switched the module off.
    hub.admin.put("/api/projects/WEB/modules/fields", json!({ "enabled": false })).await;
    assert_eq!(hub.query_error("cf.cost > 1").await, "Unknown field \"cf.cost\"");
    assert_eq!(offered(&mut hub.admin).await, ["cf.severity", "cf.weapon"]);
}

/// The fields of this module that the query editor offers.
async fn offered(who: &mut Client) -> Vec<String> {
    let fields = who.get("/api/search/fields").await;

    strings(&fields, "name").into_iter().filter(|name| name.starts_with("cf.")).collect()
}

// ---- agents ----

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_reads_and_sets_fields_with_the_rights_of_its_person() {
    let mut hub = hub(&["fields", "agents"]).await;
    hub.define("WEB", json!({ "name": "Severity", "type": "select", "options": [{ "name": "Low" }, { "name": "Old", "archived": true }] })).await;
    hub.define("WEB", json!({ "name": "Cost", "type": "number" })).await;
    hub.define("WEB", json!({ "name": "Gone", "type": "text" })).await;
    hub.change("gone", json!({ "archived": true })).await;
    let (mut viewer, viewer_id) = hub.admin.member("Wera Viewer", "wera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    let app = hub.app.clone();
    let (mut stranger, _) = other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let (mut admin, mut viewer, mut stranger) = (with_token(&mut hub.admin).await, with_token(&mut viewer).await, with_token(&mut stranger).await);

    let brief = json!({ "project": "WEB", "fields": [
        { "key": "severity", "name": "Severity", "type": "select", "options": ["Low"] },
        { "key": "cost", "name": "Cost", "type": "number" },
    ] });
    for who in [&mut admin, &mut viewer] {
        let (refused, answer) = tool(who, "get_fields", json!({ "project": "WEB" })).await;
        assert_eq!((refused, serde_json::from_str::<Value>(&answer).unwrap()), (false, brief.clone()));
    }
    let (refused, answer) = tool(&mut stranger, "get_fields", json!({ "project": "WEB" })).await;
    assert!(refused && answer.contains("Project not found"), "{answer}");

    let events = hub.events().len();
    let (refused, answer) = tool(&mut admin, "set_fields", json!({ "key": "web-1", "fields": { "severity": "Low", "cost": 3 } })).await;
    assert_eq!(
        (refused, serde_json::from_str::<Value>(&answer).unwrap()),
        (false, json!({ "key": "WEB-1", "fields": { "severity": "Low", "cost": 3.0 } })),
        "{answer}"
    );
    assert_eq!(hub.events()[events..], [json!(["issue.updated", "WEB-1", ["fields"]])]);
    assert_eq!(hub.history().len(), 2);
    let (_, issue) = tool(&mut admin, "get_issue", json!({ "key": "WEB-1" })).await;
    let issue: Value = serde_json::from_str(&issue).unwrap();
    assert_eq!(issue["panels"]["fields"][0]["value"], "Low", "where the tool's description says the values are");

    let before = hub.state();
    let set = json!({ "key": "WEB-1", "fields": { "cost": 4 } });
    for (mut who, arguments, why) in [
        (viewer.clone(), set.clone(), "You can only view this project"),
        (stranger.clone(), set.clone(), "Issue not found"),
        (admin.clone(), json!({ "key": "WEB-1", "fields": { "cost": "much" } }), "\"Cost\" takes a number"),
        (admin.clone(), json!({ "key": "WEB-1" }), "The fields of an issue are sent as an object"),
        (admin.clone(), json!({ "fields": {} }), "\"key\" is required"),
    ] {
        let (refused, answer) = tool(&mut who, "set_fields", arguments.clone()).await;
        assert!(refused && answer.contains(why), "{arguments}: {answer}");
    }
    assert_eq!(hub.state(), before);

    // Off in the project: the tools find nothing there.
    hub.admin.put("/api/projects/WEB/modules/fields", json!({ "enabled": false })).await;
    let before = hub.state();
    for (name, arguments) in [("get_fields", json!({ "project": "WEB" })), ("set_fields", set)] {
        let (refused, answer) = tool(&mut admin, name, arguments).await;
        assert!(refused && answer.contains("not found"), "{name}: {answer}");
    }
    assert_eq!(hub.state(), before);
}
