//! The model providers the server's own runs can use (TEAM-9). Anthropic stays the default and
//! its requests stay exactly what they were: the golden files under `tests/golden/` were written
//! by the code from before the provider layer existed.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use hub_app::services::issues::create_issue;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{App, AuthUser, Config, Module};
use hub_core::{Id, IssuePatch, NewIssue, Role};
use hub_mod_agents::model::RETRY_BASE_MS;
use hub_mod_agents::{worker, AgentsModule};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

const NEW_DESCRIPTION: &str = "## Goal\nSigning in works on Safari.\n\n## Acceptance criteria\n- [ ] Sign in works on Safari 18";

// ---------- what a model says, in the Anthropic Messages shape ----------

fn text(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

/// Whether the server told the model that this is its last step.
fn last_step(messages: &[Value]) -> bool {
    let told = |block: &Value| block["text"].as_str().is_some_and(|text| text.starts_with("This is your last step"));

    messages.last().and_then(|last| last["content"].as_array()).is_some_and(|blocks| blocks.iter().any(told))
}

/// What a model would say to a conversation in the Anthropic shape, decided by markers in the
/// requester's instructions: content blocks and a stop reason.
fn script(messages: &[Value], offered: &[String]) -> (Vec<Value>, &'static str) {
    let first = messages[0]["content"].as_str().unwrap_or("");
    let last = &messages[messages.len() - 1];
    let results: Vec<&Value> =
        last["content"].as_array().map(|blocks| blocks.iter().filter(|block| block["type"] == "tool_result").collect()).unwrap_or_default();
    let reminded = last["content"].as_str().is_some_and(|text| text.starts_with("You have not made a proposal yet"));
    let rewrite = || {
        (
            vec![text("Rewriting the description."), tool_use("toolu_1", "propose_update_fields", json!({ "description": NEW_DESCRIPTION }))],
            "tool_use",
        )
    };

    if first.contains("[search-forever]") {
        return if last_step(messages) {
            (vec![text("I looked long enough.")], "end_turn")
        } else {
            (
                vec![
                    tool_use("toolu_find", "find_similar_issues", json!({ "text": "Login fails on Safari" })),
                    tool_use("toolu_search", "search_issues", json!({ "query": "summary ~ \"safari\"" })),
                ],
                "tool_use",
            )
        };
    }

    if results.iter().any(|result| result["is_error"] == true) {
        return (vec![text("I see, that tool does not exist.")], "end_turn");
    }

    if !results.is_empty() {
        return (vec![text("Done. My proposals are above.")], "end_turn");
    }

    if reminded {
        return rewrite();
    }

    if first.contains("[refuse]") {
        return (Vec::new(), "refusal");
    }

    if first.contains("[cut-off]") {
        return (vec![text("The new description is")], "max_tokens");
    }

    if first.contains("[no-tool]") {
        return (vec![text("The description could be clearer.")], "end_turn");
    }

    if first.contains("[unknown-tool]") {
        return (vec![tool_use("toolu_x", "delete_everything", json!({}))], "tool_use");
    }

    if first.contains("[broken-arguments]") {
        return (vec![tool_use("toolu_broken", "propose_update_fields", json!("{\"description\": \"half"))], "tool_use");
    }

    if offered.iter().any(|name| name == "propose_update_fields") {
        return rewrite();
    }

    (vec![text("The issue asks for a working sign-in on Safari.")], "end_turn")
}

// ---------- a model endpoint on this machine, speaking both protocols ----------

#[derive(Default)]
struct Fake {
    /// Every request: which path, the headers that matter and the body.
    requests: Mutex<Vec<Value>>,
    /// The status (and error body) the next answers have, while any are left.
    failures: Mutex<Vec<(u16, Value)>>,
}

impl Fake {
    fn record(&self, path: &str, headers: &HeaderMap, body: &Value) {
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(String::from);

        self.requests.lock().unwrap().push(json!({
            "path": path,
            "key": header("x-api-key"),
            "authorization": header("authorization"),
            "version": header("anthropic-version"),
            "beta": header("anthropic-beta"),
            "body": body,
        }));
    }

    fn failure(&self) -> Option<Response> {
        let mut failures = self.failures.lock().unwrap();

        (!failures.is_empty()).then(|| {
            let (status, body) = failures.remove(0);

            (StatusCode::from_u16(status).unwrap(), Json(body)).into_response()
        })
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

async fn messages(State(fake): State<Arc<Fake>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    fake.record("/v1/messages", &headers, &body);

    if let Some(failure) = fake.failure() {
        return failure;
    }

    let offered: Vec<String> = body["tools"].as_array().map(|tools| tools.iter().filter_map(|tool| tool["name"].as_str().map(String::from)).collect()).unwrap_or_default();
    let (content, stop_reason) = script(body["messages"].as_array().expect("messages"), &offered);

    Json(json!({
        "id": "msg_test",
        "type": "message",
        "role": "assistant",
        "model": body["model"],
        "content": content,
        "stop_reason": stop_reason,
        "usage": { "input_tokens": 1000, "output_tokens": 200 },
    }))
    .into_response()
}

/// The Chat Completions conversation turned into the Anthropic shape, so that `script` answers
/// both alike. Checks on the way what OpenAI requires of a conversation.
fn as_anthropic(body: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut open_calls: Vec<String> = Vec::new();

    for message in body["messages"].as_array().expect("messages") {
        match message["role"].as_str().expect("a role") {
            "developer" | "system" => assert!(out.is_empty(), "the instructions come first"),
            "user" => {
                assert!(open_calls.is_empty(), "every tool call is answered before anything else: {open_calls:?}");
                let content = message["content"].as_str().expect("the server writes text").to_string();

                match out.last_mut() {
                    // A note after tool results: in the Anthropic shape, a text block among them.
                    Some(last) if last["role"] == "user" && last["content"].is_array() => {
                        last["content"].as_array_mut().unwrap().push(text(&content));
                    }
                    _ => out.push(json!({ "role": "user", "content": content })),
                }
            }
            "assistant" => {
                assert!(open_calls.is_empty());
                let mut blocks = Vec::new();

                if let Some(content) = message["content"].as_str() {
                    blocks.push(text(content));
                }

                for call in message["tool_calls"].as_array().into_iter().flatten() {
                    assert_eq!(call["type"], "function");
                    let arguments = call["function"]["arguments"].as_str().expect("arguments are a string");
                    let input = serde_json::from_str(arguments).unwrap_or_else(|_| json!(arguments));
                    let id = call["id"].as_str().expect("an id").to_string();

                    blocks.push(tool_use(&id, call["function"]["name"].as_str().expect("a name"), input));
                    open_calls.push(id);
                }

                out.push(json!({ "role": "assistant", "content": blocks }));
            }
            "tool" => {
                let id = message["tool_call_id"].as_str().expect("the call it answers");
                let position = open_calls.iter().position(|open| open == id).expect("a tool message answers an open call");
                open_calls.remove(position);
                let content = message["content"].as_str().expect("text");
                let is_error = content.starts_with("Error: ");
                let result = json!({ "type": "tool_result", "tool_use_id": id, "content": content.trim_start_matches("Error: "), "is_error": is_error });

                match out.last_mut() {
                    Some(last) if last["role"] == "user" && last["content"].is_array() => last["content"].as_array_mut().unwrap().push(result),
                    _ => out.push(json!({ "role": "user", "content": [result] })),
                }
            }
            other => panic!("a role OpenAI does not know: {other}"),
        }
    }

    out
}

async fn completions(State(fake): State<Arc<Fake>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    fake.record("/v1/chat/completions", &headers, &body);

    if let Some(failure) = fake.failure() {
        return failure;
    }

    let offered: Vec<String> =
        body["tools"].as_array().map(|tools| tools.iter().filter_map(|tool| tool["function"]["name"].as_str().map(String::from)).collect()).unwrap_or_default();
    let (blocks, stop_reason) = script(&as_anthropic(&body), &offered);
    let words: Vec<&str> = blocks.iter().filter_map(|block| block["text"].as_str()).collect();
    let calls: Vec<Value> = blocks
        .iter()
        .filter(|block| block["type"] == "tool_use")
        .map(|block| {
            let arguments = match &block["input"] {
                // A string stands for arguments that are not JSON at all.
                Value::String(broken) => broken.clone(),
                input => input.to_string(),
            };

            json!({ "id": block["id"], "type": "function", "function": { "name": block["name"], "arguments": arguments } })
        })
        .collect();
    let refused = stop_reason == "refusal";
    let mut message = json!({
        "role": "assistant",
        "content": if words.is_empty() { Value::Null } else { json!(words.join("\n\n")) },
        "refusal": if refused { json!("I cannot help with that.") } else { Value::Null },
        "annotations": [],
    });

    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }

    let finish_reason = match stop_reason {
        "tool_use" => "tool_calls",
        "max_tokens" => "length",
        _ => "stop",
    };

    Json(json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "created": 1_765_000_000,
        "model": body["model"],
        "choices": [{ "index": 0, "message": message, "logprobs": null, "finish_reason": finish_reason }],
        "usage": { "prompt_tokens": 1000, "completion_tokens": 200, "total_tokens": 1200, "completion_tokens_details": { "reasoning_tokens": 50 } },
    }))
    .into_response()
}

/// The fake and its address. Anthropic's base address is the address itself, OpenAI's is
/// `{address}/v1`, as with the real ones.
async fn fake_model() -> (Arc<Fake>, String) {
    let fake = Arc::new(Fake::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    let address = format!("http://{}", listener.local_addr().expect("an address"));
    let router = Router::new().route("/v1/messages", post(messages)).route("/v1/chat/completions", post(completions)).with_state(fake.clone());

    tokio::spawn(async move { axum::serve(listener, router).await.expect("the fake model serves") });

    (fake, address)
}

// ---------- the instance under test ----------

struct World {
    app: App,
    router: Router,
    token: String,
}

fn user(app: &App, org: Id, name: &str, email: &str, role: OrgRole) -> String {
    let new = NewUser { name: name.to_string(), email: email.to_string(), password: None, role: Some(if role == OrgRole::Owner { Role::Admin } else { Role::Member }) };

    app.db
        .write(|tx| {
            let user = create_user(tx, org, role, &new)?;

            create_token(tx, user.id, org, "agent")
        })
        .expect("a user with a token")
}

fn owner_of(app: &App, org: Id, email: &str) -> AuthUser {
    let (id, name): (Id, String) = app.read(|connection| Ok(connection.query_row("SELECT id, name FROM user WHERE email = ?1", [email], |row| Ok((row.get(0)?, row.get(1)?)))?)).expect("the owner");

    AuthUser { id, name, email: email.to_string(), role: Role::Admin, org, org_role: OrgRole::Owner, via_token: true, through: Vec::new() }
}

fn project(app: &App, owner: &AuthUser, key: &str, issues: &[(&str, &str)]) {
    let new = NewProject { key: key.to_string(), name: format!("Project {key}"), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };
    app.write(owner.actor(), |tx| create_project(tx, owner, &new)).expect("a project");

    for (summary, description) in issues {
        let fields = IssuePatch { summary: Some(summary.to_string()), description: Some(description.to_string()), ..Default::default() };
        app.write(owner.actor(), |tx| create_issue(tx, owner.org, &NewIssue { project_key: key.to_string(), fields })).expect("an issue");
    }
}

/// An instance with an owner and a project WEB holding WEB-1 and WEB-2.
fn world() -> World {
    let directory = std::env::temp_dir().join(format!("team-hub-providers-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let app = App::new(Config::for_tests(directory), vec![Arc::new(AgentsModule) as Arc<dyn Module>]).expect("the test application starts");
    let token = user(&app, FIRST_ORG, "Bartek Admin", "admin@example.com", OrgRole::Owner);
    let router = Router::new().nest("/api/m/agents", AgentsModule.routes().unwrap()).with_state(app.clone());
    let admin = owner_of(&app, FIRST_ORG, "admin@example.com");

    RETRY_BASE_MS.store(1, Ordering::Relaxed);
    project(&app, &admin, "WEB", &[("Login fails on Safari", "Tapping Sign in does nothing.\nSeen on iOS 18."), ("Checkout page", "")]);

    World { app, router, token }
}

impl World {
    async fn send(&self, token: &str, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/m/agents{path}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("a valid request");
        let response = self.router.clone().oneshot(request).await.expect("the router answers");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();

        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, value) = self.send(&self.token, method.clone(), path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {value}");

        value
    }

    async fn start(&self, token: &str, key: &str, kind: &str, instructions: &str) -> i64 {
        let (status, run) = self.send(token, Method::POST, &format!("/issues/{key}/runs"), Some(json!({ "kind": kind, "instructions": instructions }))).await;
        assert_eq!((status, &run["state"]), (StatusCode::OK, &json!("queued")), "{run}");

        run["id"].as_i64().expect("a run id")
    }

    /// Lets the server's worker carry out one queued run; false when it took none.
    async fn work(&self) -> bool {
        let app = self.app.clone();

        tokio::task::spawn_blocking(move || worker::run_next(&app).expect("the worker")).await.expect("the worker finishes")
    }

    async fn run(&self, token: &str, id: i64) -> Value {
        let (status, detail) = self.send(token, Method::GET, &format!("/runs/{id}"), None).await;
        assert_eq!(status, StatusCode::OK, "{detail}");

        detail
    }
}

fn texts(detail: &Value) -> Vec<String> {
    detail["events"].as_array().expect("events").iter().filter_map(|event| event["text"].as_str().map(String::from)).collect()
}

// ---------- Anthropic, byte for byte as before ----------

/// A time such as 2026-12-08T10:11:12.345Z, which differs from run to run, as `<time>`.
fn without_times(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let digits = |from: usize, count: usize| bytes.get(from..from + count).is_some_and(|slice| slice.iter().all(u8::is_ascii_digit));

    while index < bytes.len() {
        let date = digits(index, 4) && bytes.get(index + 4) == Some(&b'-') && digits(index + 5, 2) && bytes.get(index + 7) == Some(&b'-') && digits(index + 8, 2);

        if date && bytes.get(index + 10) == Some(&b'T') {
            let mut end = index + 11;

            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b':' || bytes[end] == b'.') {
                end += 1;
            }

            if bytes.get(end) == Some(&b'Z') || bytes.get(end) == Some(&b'+') {
                end += if bytes[end] == b'Z' { 1 } else { 6 };
                out.push_str("<time>");
                index = end;
                continue;
            }
        }

        let character = text[index..].chars().next().expect("a character");
        out.push(character);
        index += character.len_utf8();
    }

    out
}

fn normalized(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(without_times(text)),
        Value::Array(items) => Value::Array(items.iter().map(normalized).collect()),
        Value::Object(fields) => Value::Object(fields.iter().map(|(key, value)| (key.clone(), normalized(value))).collect()),
        other => other.clone(),
    }
}

/// Compares what was sent with the golden file, or writes the file when `GOLDEN_RECORD` is set.
fn golden(name: &str, requests: &[Value]) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.json"));
    let actual = normalized(&json!(requests));

    if std::env::var_os("GOLDEN_RECORD").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).expect("the golden folder");
        std::fs::write(&path, serde_json::to_string_pretty(&actual).unwrap() + "\n").expect("the golden file");
        return;
    }

    let expected: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("the golden file")).expect("golden JSON");

    // serde_json keeps keys sorted here, so equal values are equal bytes on the wire.
    assert_eq!(actual, expected, "the requests of {name} differ from what was sent before the provider layer");
}

#[tokio::test(flavor = "multi_thread")]
async fn anthropic_requests_are_byte_for_byte_what_they_were_for_every_step() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": "sk-ant-golden-1234", "apiUrl": address }))).await;

    let cases = [("refine", "refine", "Keep it short"), ("refine-reminded", "refine", "[no-tool]"), ("triage-last-step", "triage", "[search-forever]"), ("summarize", "summarize", "")];

    for (name, kind, instructions) in cases {
        fake.requests.lock().unwrap().clear();
        let id = world.start(&world.token, "WEB-1", kind, instructions).await;
        assert!(world.work().await);
        let detail = world.run(&world.token, id).await;

        assert_ne!(detail["run"]["state"], "failed", "{name}: {:?}", texts(&detail));
        golden(&format!("anthropic-{name}"), &fake.requests());
    }
}
