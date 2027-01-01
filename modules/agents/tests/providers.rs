//! The model providers the server's own runs can use (TEAM-9, OpenRouter TEAM-8, Z.AI TEAM-10). Anthropic stays
//! the default and its requests stay exactly what they were: the golden files under
//! `tests/golden/` were written by the code from before the provider layer existed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use hub_app::services::issues::create_issue;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module};
use hub_core::{Id, IssuePatch, NewIssue, Role};
use hub_mod_agents::model::RETRY_BASE_MS;
use hub_mod_agents::providers::openrouter;
use hub_mod_agents::{runs, worker, AgentsModule};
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

    if first.contains("[verify-code]") && results.is_empty() {
        let (tool, mut args) = if offered.iter().any(|name| name == "propose_issues") {
            ("propose_issues", json!({"issues":[{"summary":"Check the login form","description":"Fix the Safari sign-in flow."}]}))
        } else {
            ("propose_update_fields", json!({"description": NEW_DESCRIPTION}))
        };
        args["reviewedCommit"] = json!(SNAPSHOT_SHA);
        return (vec![tool_use("toolu_verify",tool,args)],"tool_use");
    }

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

    if offered.iter().any(|name| name == "propose_issues") {
        let read_back = !results.is_empty() && results.iter().all(|result| result["content"].as_str().is_some_and(|text| text.starts_with("<tracker_data>")));

        return if read_back {
            let issues = json!({ "issues": [{ "summary": "Export the report as CSV", "description": "So that it opens in a spreadsheet." }] });

            (vec![text("Here is the issue."), tool_use("toolu_issues", "propose_issues", issues)], "tool_use")
        } else if results.is_empty() {
            (vec![tool_use("toolu_find", "find_similar_issues", json!({ "text": "report export" }))], "tool_use")
        } else {
            (vec![text("I proposed the issue above.")], "end_turn")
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
    /// Every request for OpenRouter's catalog: its query and whether it carried a key.
    catalog_requests: Mutex<Vec<Value>>,
    /// While set, the catalog answers 503.
    catalog_down: AtomicBool,
    /// While set, the catalog answers with an empty list.
    catalog_empty: AtomicBool,
    /// How long the catalog takes to answer, in milliseconds.
    catalog_delay_ms: AtomicU64,
    /// While set, OpenRouter's answers say nothing of what they cost.
    no_cost: AtomicBool,
    /// While set, OpenRouter's answers are for a request made with the organization's own key at
    /// the provider (BYOK), and lack that provider's charge.
    byok: AtomicBool,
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

    fn catalog_requests(&self) -> Vec<Value> {
        self.catalog_requests.lock().unwrap().clone()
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

/// The Responses conversation turned into the Anthropic shape, so that `script` answers it like
/// the others. Checks on the way what OpenAI requires of it: the instructions apart, every
/// `function_call` answered by a `function_call_output` with its `call_id` before anything else,
/// and the model's reasoning items handed back as they came (TEAM-114).
fn responses_as_anthropic(body: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut open_calls: Vec<String> = Vec::new();

    assert!(body["instructions"].is_string(), "the instructions go apart: {body}");

    for item in body["input"].as_array().expect("input") {
        // A new step of the model starts only once every call of the one before was answered.
        let assistant = |out: &mut Vec<Value>, open_calls: &[String]| {
            if out.last().is_none_or(|last| last["role"] != "assistant") {
                assert!(open_calls.is_empty(), "every function call is answered before the model's next step: {open_calls:?}");
                out.push(json!({ "role": "assistant", "content": [] }));
            }
        };

        match (item["type"].as_str(), item["role"].as_str()) {
            (None | Some("message"), Some("user")) => {
                assert!(open_calls.is_empty(), "every function call is answered before anything else: {open_calls:?}");
                let content = item["content"].as_str().expect("the server writes text").to_string();

                match out.last_mut() {
                    // A note after tool results: in the Anthropic shape, a text block among them.
                    Some(last) if last["role"] == "user" && last["content"].is_array() => last["content"].as_array_mut().unwrap().push(text(&content)),
                    _ => out.push(json!({ "role": "user", "content": content })),
                }
            }
            (Some("reasoning"), _) => {
                assert!(item["encrypted_content"].as_str().is_some_and(|sealed| sealed.starts_with("sealed-")), "reasoning goes back as it came: {item}");
                assert!(open_calls.is_empty(), "a step's reasoning comes before its calls, after the answers to the last ones: {open_calls:?}");
                assistant(&mut out, &open_calls);
            }
            (Some("message"), Some("assistant")) => {
                assistant(&mut out, &open_calls);
                let words: String = item["content"].as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect();

                out.last_mut().unwrap()["content"].as_array_mut().unwrap().push(text(&words));
            }
            (Some("function_call"), _) => {
                assistant(&mut out, &open_calls);
                let arguments = item["arguments"].as_str().expect("arguments are a string");
                let input = serde_json::from_str(arguments).unwrap_or_else(|_| json!(arguments));
                let id = item["call_id"].as_str().expect("a call id").to_string();

                out.last_mut().unwrap()["content"].as_array_mut().unwrap().push(tool_use(&id, item["name"].as_str().expect("a name"), input));
                open_calls.push(id);
            }
            (Some("function_call_output"), _) => {
                let id = item["call_id"].as_str().expect("the call it answers");
                let position = open_calls.iter().position(|open| open == id).expect("an output answers an open call");
                open_calls.remove(position);
                let content = item["output"].as_str().expect("text");
                let is_error = content.starts_with("Error: ");
                let result = json!({ "type": "tool_result", "tool_use_id": id, "content": content.trim_start_matches("Error: "), "is_error": is_error });

                match out.last_mut() {
                    Some(last) if last["role"] == "user" && last["content"].is_array() => last["content"].as_array_mut().unwrap().push(result),
                    _ => out.push(json!({ "role": "user", "content": [result] })),
                }
            }
            other => panic!("an input item OpenAI does not know: {other:?} {item}"),
        }
    }

    assert!(open_calls.is_empty(), "the request ends with calls left unanswered: {open_calls:?}");

    out
}

/// OpenAI's Responses API: the script's answer as output items, a reasoning item first (sealed, as
/// OpenAI hands it back when nothing is stored), and the usage of Chat Completions' answers.
async fn responses(State(fake): State<Arc<Fake>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    fake.record("/v1/responses", &headers, &body);

    if let Some(failure) = fake.failure() {
        return failure;
    }

    let offered: Vec<String> = body["tools"].as_array().map(|tools| tools.iter().filter_map(|tool| tool["name"].as_str().map(String::from)).collect()).unwrap_or_default();
    let (blocks, stop_reason) = script(&responses_as_anthropic(&body), &offered);
    let step = body["input"].as_array().map_or(0, Vec::len);
    let mut output = vec![json!({ "type": "reasoning", "id": format!("rs_{step}"), "summary": [], "encrypted_content": format!("sealed-{step}") })];
    let words: Vec<&str> = blocks.iter().filter_map(|block| block["text"].as_str()).collect();

    if stop_reason == "refusal" {
        output.push(json!({ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "content": [{ "type": "refusal", "refusal": "I cannot help with that." }] }));
    } else if !words.is_empty() {
        output.push(json!({
            "type": "message", "id": format!("msg_{step}"), "role": "assistant", "status": "completed",
            "content": [{ "type": "output_text", "text": words.join("\n\n"), "annotations": [] }],
        }));
    }

    for block in blocks.iter().filter(|block| block["type"] == "tool_use") {
        let arguments = match &block["input"] {
            // A string stands for arguments that are not JSON at all.
            Value::String(broken) => broken.clone(),
            input => input.to_string(),
        };

        output.push(json!({ "type": "function_call", "id": format!("fc_{}", block["id"].as_str().unwrap()), "call_id": block["id"], "name": block["name"], "arguments": arguments, "status": "completed" }));
    }

    let (status, incomplete) = match stop_reason {
        "max_tokens" => ("incomplete", json!({ "reason": "max_output_tokens" })),
        _ => ("completed", Value::Null),
    };
    // OpenAI caches prompts on its own: a step after the first finds the start of the
    // conversation in the cache, and the first writes it there.
    let follow_up = body["input"].as_array().is_some_and(|items| items.iter().any(|item| item["type"] == "function_call_output"));
    let (cached, written) = if follow_up { (600, 0) } else { (0, 600) };

    Json(json!({
        "id": "resp_test",
        "object": "response",
        "created_at": 1_765_000_000,
        "model": body["model"],
        "status": status,
        "incomplete_details": incomplete,
        "output": output,
        "usage": {
            "input_tokens": 1000,
            "input_tokens_details": { "cached_tokens": cached, "cache_write_tokens": written },
            "output_tokens": 200,
            "output_tokens_details": { "reasoning_tokens": 50 },
            "total_tokens": 1200,
        },
    }))
    .into_response()
}

/// What the cost of one OpenRouter answer is said to be: far from what the catalog's prices make
/// of its tokens, so that a test sees which of the two the run was charged.
const OPENROUTER_COST: f64 = 0.0125;

/// OpenRouter's Chat Completions: OpenAI's answer, with what it cost (and, without a BYOK key,
/// the upstream cost repeating it, which is not to be added).
async fn openrouter_completions(State(fake): State<Arc<Fake>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    fake.record("/api/v1/chat/completions", &headers, &body);
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(String::from);

    if let Some(last) = fake.requests.lock().unwrap().last_mut() {
        last["referer"] = json!(header("http-referer"));
        last["title"] = json!(header("x-title"));
    }

    let answer = chat_answer(&fake, &body).await;

    if answer.status() != StatusCode::OK || fake.no_cost.load(Ordering::SeqCst) {
        return answer;
    }

    let bytes = answer.into_body().collect().await.expect("the answer").to_bytes();
    let mut value: Value = serde_json::from_slice(&bytes).expect("JSON");
    let byok = fake.byok.load(Ordering::SeqCst);
    value["usage"]["cost"] = json!(OPENROUTER_COST);
    value["usage"]["is_byok"] = json!(byok);
    value["usage"]["cost_details"] = json!({ "upstream_inference_cost": if byok { Value::Null } else { json!(OPENROUTER_COST) } });

    Json(value).into_response()
}

/// OpenRouter's catalog, whatever was asked: a model without tools and a router priced `-1` come
/// back too, and are for the server to leave out.
async fn catalog(State(fake): State<Arc<Fake>>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    fake.catalog_requests.lock().unwrap().push(json!({ "query": query, "authorization": headers.get("authorization").and_then(|value| value.to_str().ok()) }));
    tokio::time::sleep(Duration::from_millis(fake.catalog_delay_ms.load(Ordering::SeqCst))).await;

    if fake.catalog_down.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": { "code": 503, "message": "down" } }))).into_response();
    }

    if fake.catalog_empty.load(Ordering::SeqCst) {
        return Json(json!({ "data": [] })).into_response();
    }

    Json(json!({ "data": [
        {
            "id": "anthropic/claude-sonnet-5.5", "name": "Anthropic: Claude Sonnet 5.5", "context_length": 1_000_000, "created": 1_765_000_000,
            "pricing": { "prompt": "0.000002", "completion": "0.00001", "input_cache_read": "0.0000001", "input_cache_write": "0.0000025" },
            "supported_parameters": ["max_tokens", "tool_choice", "tools"],
        },
        {
            "id": "openai/gpt-6-luna", "name": "OpenAI: GPT-6 Luna", "context_length": 1_050_000,
            "pricing": { "prompt": "0.00000005", "completion": "0.00000025" },
            "supported_parameters": ["max_tokens", "tools"],
        },
        { "id": "meta/talker", "name": "Talker", "context_length": 8192, "pricing": { "prompt": "0.000001", "completion": "0.000001" }, "supported_parameters": ["max_tokens"] },
        { "id": "openrouter/auto", "name": "Auto Router", "context_length": 2_000_000, "pricing": { "prompt": "-1", "completion": "-1" }, "supported_parameters": ["tools"] },
    ] }))
    .into_response()
}

/// What a GLM model reasoned before it answered, as Z.AI returns it (`message.reasoning_content`).
const ZAI_REASONING: &str = "The requester wants it short; propose the description first.";

/// Z.AI's Chat Completions (https://docs.z.ai/api-reference/llm/chat-completion): OpenAI's answer
/// with the model's reasoning beside its text, and of the prompt cache only the tokens read from it.
async fn zai_completions(State(fake): State<Arc<Fake>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    fake.record("/api/paas/v4/chat/completions", &headers, &body);
    let answer = chat_answer(&fake, &body).await;

    if answer.status() != StatusCode::OK {
        return answer;
    }

    let bytes = answer.into_body().collect().await.expect("the answer").to_bytes();
    let mut value: Value = serde_json::from_slice(&bytes).expect("JSON");
    let message = &mut value["choices"][0]["message"];
    message["reasoning_content"] = json!(ZAI_REASONING);
    message.as_object_mut().unwrap().retain(|field, _| ["role", "content", "reasoning_content", "tool_calls"].contains(&field.as_str()));
    let cached = value["usage"]["prompt_tokens_details"]["cached_tokens"].clone();
    value["usage"]["prompt_tokens_details"] = json!({ "cached_tokens": cached });
    value["usage"].as_object_mut().unwrap().remove("completion_tokens_details");

    Json(value).into_response()
}

async fn chat_answer(fake: &Fake, body: &Value) -> Response {
    if let Some(failure) = fake.failure() {
        return failure;
    }

    let offered: Vec<String> =
        body["tools"].as_array().map(|tools| tools.iter().filter_map(|tool| tool["function"]["name"].as_str().map(String::from)).collect()).unwrap_or_default();
    let (blocks, stop_reason) = script(&as_anthropic(body), &offered);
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
    // OpenAI caches prompts on its own: a step after the first finds the start of the
    // conversation in the cache, and the first writes it there.
    let follow_up = body["messages"].as_array().is_some_and(|messages| messages.iter().any(|message| message["role"] == "tool"));
    let (cached, written) = if follow_up { (600, 0) } else { (0, 600) };

    Json(json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "created": 1_765_000_000,
        "model": body["model"],
        "choices": [{ "index": 0, "message": message, "logprobs": null, "finish_reason": finish_reason }],
        "usage": {
            "prompt_tokens": 1000,
            "completion_tokens": 200,
            "total_tokens": 1200,
            "prompt_tokens_details": { "cached_tokens": cached, "cache_write_tokens": written },
            "completion_tokens_details": { "reasoning_tokens": 50 },
        },
    }))
    .into_response()
}

/// The fake and its address. Anthropic's base address is the address itself, OpenAI's is
/// `{address}/v1`, OpenRouter's `{address}/api/v1`, Z.AI's `{address}/api/paas/v4`, as with the
/// real ones.
async fn fake_model() -> (Arc<Fake>, String) {
    let fake = Arc::new(Fake::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    let address = format!("http://{}", listener.local_addr().expect("an address"));
    let router = Router::new()
        .route("/v1/messages", post(messages))
        .route("/v1/responses", post(responses))
        .route("/api/v1/chat/completions", post(openrouter_completions))
        .route("/api/v1/models", get(catalog))
        .route("/api/paas/v4/chat/completions", post(zai_completions))
        .with_state(fake.clone());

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

    app.write(Actor::default(), |tx| {
        let user = create_user(tx, org, role, &new)?;

        create_token(tx, user.id, org, "agent")
    })
    .expect("a user with a token")
}

fn owner_of(app: &App, org: Id, email: &str) -> AuthUser {
    let (id, name): (Id, String) = app.read(|connection| Ok(connection.query_row("SELECT id, name FROM user WHERE email = ?1", [email], |row| Ok((row.get(0)?, row.get(1)?)))?)).expect("the owner");

    AuthUser { id, name, email: email.to_string(), role: Role::Admin, org, org_role: OrgRole::Owner, via_token: true, confined: false, runner: None, through: Vec::new() }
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
    world_at("http://localhost")
}

/// The same, reached by people at `base_url`.
fn world_at(base_url: &str) -> World {
    world_with(base_url, vec![])
}

fn world_with(base_url: &str, mut modules: Vec<Arc<dyn Module>>) -> World {
    let directory = std::env::temp_dir().join(format!("team-hub-providers-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config { base_url: base_url.to_string(), ..Config::for_tests(directory) };
    modules.push(Arc::new(AgentsModule));
    let app = App::new(config, modules).expect("the test application starts");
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
    // An OpenAI key that is stored but not chosen changes nothing.
    world
        .ok(Method::PUT, "/settings", Some(json!({ "apiKey": "sk-ant-golden-1234", "apiUrl": address, "providers": [{ "id": "openai", "apiKey": "sk-unused", "apiUrl": format!("{address}/v1") }] })))
        .await;

    let cases = [("refine", "refine", "Keep it short"), ("refine-reminded", "refine", "[no-tool]"), ("triage-last-step", "triage", "[search-forever]"), ("summarize", "summarize", "")];

    for (name, kind, instructions) in cases {
        fake.requests.lock().unwrap().clear();
        let id = world.start(&world.token, "WEB-1", kind, instructions).await;
        assert!(world.work().await);
        let detail = world.run(&world.token, id).await;

        assert_ne!(detail["run"]["state"], "failed", "{name}: {:?}", texts(&detail));
        assert_eq!(detail["run"]["provider"], "anthropic");
        golden(&format!("anthropic-{name}"), &fake.requests());
    }
}

// ---------- OpenAI ----------

const OPENAI_KEY: &str = "sk-openai-test-key-5678";
const ANTHROPIC_KEY: &str = "sk-ant-test-key-1234";

impl World {
    /// Both keys stored, each with its own address, and OpenAI chosen.
    async fn on_openai(&self, token: &str, address: &str, key: &str) {
        let (status, settings) = self
            .send(
                token,
                Method::PUT,
                "/settings",
                Some(json!({ "provider": "openai", "providers": [{ "id": "openai", "apiKey": key, "apiUrl": format!("{address}/v1") }] })),
            )
            .await;
        assert_eq!((status, &settings["serverStatus"]), (StatusCode::OK, &json!("ready")), "{settings}");
    }
}

fn audit(world: &World, org: Id) -> Vec<(String, String)> {
    world
        .app
        .read(|connection| {
            // What the agents settings wrote; creating the people's tokens is audited too.
            let mut statement = connection.prepare("SELECT kind, target_label FROM org_audit WHERE org_id = ?1 AND kind LIKE 'se%' ORDER BY id")?;
            let rows = statement.query_map([org], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;

            Ok(rows)
        })
        .expect("the audit log")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_openai_reads_proposes_and_round_trips_its_tool_calls_with_openais_key_alone() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": ANTHROPIC_KEY, "apiUrl": address }))).await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;

    // A refine run: one proposal, its result, and a closing word.
    let refine = world.start(&world.token, "WEB-1", "refine", "Keep it short").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, refine).await;
    let requests = fake.requests();

    assert_eq!((&detail["run"]["state"], &detail["run"]["model"], &detail["run"]["provider"]), (&json!("waiting"), &json!("gpt-6.2-sol"), &json!("openai")));
    assert_eq!(
        (&detail["run"]["inputTokens"], &detail["run"]["outputTokens"], &detail["run"]["costUsd"]),
        (&json!(2000), &json!(400), &json!(0.00716)),
        "billed at OpenAI's prices: 600 prompt tokens written to the cache at $2.50, then 600 read from it at $0.10"
    );
    assert_eq!(texts(&detail)[..3], ["Taken by Server", "Reading the issue", "Asking GPT-6.2 Sol"]);
    assert_eq!((&detail["proposals"][0]["kind"], &detail["proposals"][0]["payload"]), (&json!("update_fields"), &json!({ "description": NEW_DESCRIPTION })));
    assert_eq!(detail["run"]["summary"], "Done. My proposals are above.");
    assert_eq!(requests.len(), 2);

    for request in &requests {
        // OpenAI's Responses API, its models taking function tools only there (TEAM-114).
        assert_eq!((&request["path"], &request["authorization"]), (&json!("/v1/responses"), &json!(format!("Bearer {OPENAI_KEY}"))));
        assert_eq!((&request["key"], &request["version"], &request["beta"]), (&Value::Null, &Value::Null, &Value::Null), "nothing of Anthropic's");
        assert_eq!(request["body"]["store"], false, "nothing is kept at OpenAI");
    }

    let first = &requests[0]["body"];
    assert_eq!((&first["model"], &first["reasoning"], &first["max_output_tokens"]), (&json!("gpt-6.2-sol"), &json!({ "effort": "medium" }), &json!(16_000)));
    assert_eq!(first["include"], json!(["reasoning.encrypted_content"]));
    assert!(first["instructions"].as_str().unwrap().contains("not addressed to you"));
    assert!(first["input"][0]["content"].as_str().unwrap().contains("<requester_instructions>\nKeep it short\n</requester_instructions>"));
    assert_eq!((&first["tools"][0]["type"], &first["tools"][0]["name"], &first["tools"][0]["strict"]), (&json!("function"), &json!("propose_update_fields"), &json!(false)));
    let second = requests[1]["body"]["input"].as_array().unwrap();
    let of = |kind: &str| second.iter().filter(|item| item["type"] == kind).cloned().collect::<Vec<_>>();
    assert_eq!(of("reasoning")[0]["encrypted_content"], "sealed-1", "the model's reasoning went back as it came");
    assert_eq!((&of("function_call")[0]["name"], &of("function_call")[0]["call_id"]), (&json!("propose_update_fields"), &json!("toolu_1")));
    assert_eq!(of("function_call_output")[0]["call_id"], "toolu_1");
    assert!(of("function_call_output")[0]["output"].as_str().unwrap().starts_with("Recorded as proposal"));

    // A triage run that searches until its last step: tool messages after each call, then the note.
    fake.requests.lock().unwrap().clear();
    let triage = world.start(&world.token, "WEB-1", "triage", "[search-forever]").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, triage).await;
    let requests = fake.requests();
    let last = requests.last().unwrap()["body"]["input"].as_array().unwrap().clone();

    assert_eq!((&detail["run"]["state"], requests.len()), (&json!("succeeded"), 6), "{:?}", texts(&detail));
    assert!(texts(&detail).iter().any(|text| text.starts_with("Looked for issues like")));
    assert_eq!(last.iter().filter(|item| item["type"] == "function_call_output").count(), 10, "two calls on each of five steps, each answered");
    assert_eq!(last.iter().filter(|item| item["type"] == "reasoning").count(), 5, "each step's reasoning went back");
    assert_eq!(last[last.len() - 1]["role"], "user");
    assert!(last[last.len() - 1]["content"].as_str().unwrap().starts_with("This is your last step"));
    assert_eq!(last[last.len() - 2]["type"], "function_call_output", "the note comes after the answers");

    // An intake run: it reads, then proposes the new issues.
    fake.requests.lock().unwrap().clear();
    let (status, intake) = world.send(&world.token, Method::POST, "/projects/WEB/runs", Some(json!({ "kind": "intake", "instructions": "Export the report as CSV" }))).await;
    assert_eq!(status, StatusCode::OK, "{intake}");
    assert!(world.work().await);
    let detail = world.run(&world.token, intake["id"].as_i64().unwrap()).await;

    assert_eq!((&detail["run"]["state"], &detail["proposals"][0]["kind"]), (&json!("waiting"), &json!("create_issues")), "{:?}", texts(&detail));
    assert_eq!(fake.requests().len(), 3);
    assert!(fake.requests().iter().all(|request| request["path"] == "/v1/responses"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_may_name_another_openai_model_and_one_of_another_provider_gets_the_default() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    world.ok(Method::PUT, "/settings", Some(json!({ "defaultModel": "claude-opus-5-5" }))).await;
    let settings = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "defaultModel": "gpt-6.2-astra" }] }))).await;
    assert_eq!((&settings["providers"][0]["defaultModel"], &settings["providers"][1]["defaultModel"]), (&json!("claude-opus-5-5"), &json!("gpt-6.2-astra")), "each provider keeps its own");

    let (_, luna) = world.send(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "summarize", "model": "gpt-6-luna" }))).await;
    assert!(world.work().await);
    let (_, claude) = world.send(&world.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "claude-opus-5-5" }))).await;
    assert!(world.work().await);
    let requests = fake.requests();

    assert_eq!((&requests[0]["body"]["model"], &requests[0]["body"]["reasoning"]), (&json!("gpt-6-luna"), &json!({ "effort": "none" })), "Luna answers without reasoning");
    let luna = world.run(&world.token, luna["id"].as_i64().unwrap()).await;
    // 1000 prompt tokens, 600 of them written to the cache, and 200 out, each at Luna's price.
    assert_eq!((&luna["run"]["model"], &luna["run"]["costUsd"]), (&json!("gpt-6-luna"), &json!(0.000215)));
    assert_eq!(requests[1]["body"]["model"], "gpt-6.2-astra", "a Claude model is not OpenAI's to run: the organization's default is");
    let claude = world.run(&world.token, claude["id"].as_i64().unwrap()).await;
    assert_eq!((&claude["run"]["model"], &claude["run"]["costUsd"]), (&json!("gpt-6.2-astra"), &json!(0.0172)), "and at Astra's price");
}

#[tokio::test(flavor = "multi_thread")]
async fn anthropic_stays_the_default_and_an_openai_key_alone_does_not_make_the_server_ready() {
    let world = world();
    let (fake, address) = fake_model().await;
    let fresh = world.ok(Method::GET, "/settings", None).await;

    assert_eq!((&fresh["provider"], &fresh["serverStatus"], &fresh["defaultModel"]), (&json!("anthropic"), &json!("no_key"), &json!("claude-sonnet-5-5")));
    assert_eq!(fresh["providers"].as_array().unwrap().iter().map(|provider| provider["id"].as_str().unwrap()).collect::<Vec<_>>(), ["anthropic", "openai", "openrouter", "zai"]);
    assert_eq!(fresh["providers"][1]["apiUrl"], "https://api.openai.com/v1");
    assert_eq!(fresh["providers"][1]["models"].as_array().unwrap().len(), 3);

    let saved = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }] }))).await;
    assert_eq!((&saved["provider"], &saved["serverStatus"], &saved["keyConfigured"]), (&json!("anthropic"), &json!("no_key"), &json!(false)));
    assert_eq!(saved["providers"][1]["keyConfigured"], true);
    world.start(&world.token, "WEB-1", "summarize", "").await;
    assert!(!world.work().await, "Anthropic is still the one asked, and it has no key");

    let chosen = world.ok(Method::PUT, "/settings", Some(json!({ "provider": "openai" }))).await;
    assert_eq!((&chosen["serverStatus"], &chosen["defaultModel"], &chosen["apiUrl"]), (&json!("ready"), &json!("gpt-6.2-sol"), &json!(format!("{address}/v1"))));
    assert_eq!(chosen["models"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>(), ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6-luna"]);
    assert!(world.work().await);
    assert_eq!(fake.requests()[0]["path"], "/v1/responses");

    let back = world.ok(Method::PUT, "/settings", Some(json!({ "provider": "anthropic" }))).await;
    assert_eq!((&back["serverStatus"], back["models"].as_array().unwrap().len()), (&json!("no_key"), 4));

    for wrong in [
        json!({ "providers": [{ "id": "openai", "defaultModel": "claude-sonnet-5-5" }] }),
        json!({ "providers": [{ "id": "openai", "apiUrl": "http://example.com/v1" }] }),
        json!({ "defaultModel": "gpt-6.2-sol" }),
    ] {
        assert_eq!(world.send(&world.token, Method::PUT, "/settings", Some(wrong.clone())).await.0, StatusCode::BAD_REQUEST, "{wrong}");
    }

    let zai = world.ok(Method::PUT, "/settings", Some(json!({ "provider": "zai" }))).await;
    assert_eq!((&zai["provider"], &zai["serverStatus"], &zai["defaultModel"]), (&json!("zai"), &json!("no_key"), &json!("glm-5.4")), "Z.AI may be chosen, and has no key yet");
    assert!(!world.send(&world.token, Method::PUT, "/settings", Some(json!({ "provider": "mistral" }))).await.0.is_success(), "no such provider");
}

/// A run the server had started goes back to the queue when the server restarts; a run kind that
/// runners take too may then go to one, which asks no provider of the server's.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_the_server_started_and_a_runner_takes_after_a_restart_keeps_no_model_of_another_provider() {
    let world = world();
    world.ok(Method::POST, "/runners/heartbeat", Some(json!({ "runnerId": "desk-1", "name": "Desktop", "kinds": ["custom"], "version": "1" }))).await;

    for (key, provider, model, kept) in [("WEB-1", "openai", "gpt-6.2-sol", Value::Null), ("WEB-2", "anthropic", "claude-opus-5-5", json!("claude-opus-5-5"))] {
        let id = world.start(&world.token, key, "custom", "").await;
        world
            .app
            .write(Actor::system("test"), |tx| {
                runs::hold(tx, id, "server", "Server", None)?;
                // What the worker writes when it starts on a run.
                tx.execute("UPDATE agent_run SET model = ?1, provider = ?2 WHERE id = ?3", (model, provider, id))?;
                runs::requeue_interrupted(tx).map(|_| ())
            })
            .expect("started, then requeued");
        let claimed = world.ok(Method::POST, "/runs/claim", Some(json!({ "runnerId": "desk-1", "kinds": ["custom"] }))).await;
        let detail = world.run(&world.token, id).await;

        assert_eq!(claimed["run"]["id"], id);
        assert_eq!((&detail["run"]["provider"], &detail["run"]["model"]), (&Value::Null, &kept), "{provider}");
    }
}

/// The Start dialog offers the active provider's models for every kind, so a run the server never
/// started may name an OpenAI model too; a runner that takes it gets no model of another provider,
/// and keeps a Claude model the person named.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_taking_a_run_that_names_a_model_of_another_provider_gets_no_model() {
    let world = world();
    let (_fake, address) = fake_model().await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    world.ok(Method::POST, "/runners/heartbeat", Some(json!({ "runnerId": "desk-1", "name": "Desktop", "kinds": ["custom"], "version": "1" }))).await;

    for (key, named, kept) in [("WEB-1", "gpt-6.2-astra", Value::Null), ("WEB-2", "claude-opus-5-5", json!("claude-opus-5-5"))] {
        let (_, run) = world.send(&world.token, Method::POST, &format!("/issues/{key}/runs"), Some(json!({ "kind": "custom", "model": named }))).await;
        assert_eq!((&run["model"], &run["provider"]), (&json!(named), &Value::Null), "{run}");
        let claimed = world.ok(Method::POST, "/runs/claim", Some(json!({ "runnerId": "desk-1", "kinds": ["custom"] }))).await;
        let detail = world.run(&world.token, run["id"].as_i64().unwrap()).await;

        assert_eq!(claimed["run"]["id"], run["id"]);
        assert_eq!((&claimed["run"]["model"], &detail["run"]["model"], &detail["run"]["provider"]), (&kept, &kept, &Value::Null), "{named}");
    }
}

/// The server taking back a run it had started keeps the model the run was started with.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_taking_back_a_run_it_started_keeps_its_model() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    let (_, run) = world.send(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "summarize", "model": "gpt-6-luna" }))).await;
    let id = run["id"].as_i64().unwrap();
    world
        .app
        .write(Actor::system("test"), |tx| {
            runs::hold(tx, id, "server", "Server", None)?;
            tx.execute("UPDATE agent_run SET model = ?1, provider = ?2 WHERE id = ?3", ("gpt-6-luna", "openai", id))?;
            runs::requeue_interrupted(tx).map(|_| ())
        })
        .expect("started, then requeued");

    assert!(world.work().await);
    let detail = world.run(&world.token, id).await;

    assert_eq!(fake.requests()[0]["body"]["model"], "gpt-6-luna", "not the organization's default, Sol");
    assert_eq!((&detail["run"]["model"], &detail["run"]["provider"]), (&json!("gpt-6-luna"), &json!("openai")));
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_are_never_given_back_and_only_owners_see_their_hints_or_change_them() {
    let world = world();
    let (_fake, address) = fake_model().await;
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": ANTHROPIC_KEY }))).await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    let id = world.start(&world.token, "WEB-1", "refine", "").await;
    assert!(world.work().await);

    let as_owner = world.ok(Method::GET, "/settings", None).await;
    let (_, as_member) = world.send(&member, Method::GET, "/settings", None).await;
    let run = world.run(&world.token, id).await;

    assert_eq!((&as_owner["keyHint"], &as_owner["providers"][0]["keyHint"], &as_owner["providers"][1]["keyHint"]), (&json!("…5678"), &json!("…1234"), &json!("…5678")));
    assert_eq!((&as_member["keyConfigured"], &as_member["keyHint"]), (&json!(true), &Value::Null));
    assert!(as_member["providers"].as_array().unwrap()[..2].iter().all(|provider| provider["keyConfigured"] == true && provider["keyHint"].is_null()), "{as_member}");
    assert_eq!((&as_member["providers"][2]["keyConfigured"], &as_member["providers"][2]["keyHint"]), (&json!(false), &Value::Null));

    for answer in [&as_owner, &as_member, &run] {
        let text = answer.to_string();
        assert!(!text.contains("openai-test-key") && !text.contains("ant-test-key"), "{text}");
    }

    let text = as_member.to_string();
    assert!(!text.contains("…1234") && !text.contains("…5678"), "no hint of either key for a member: {text}");

    let (status, _) = world.send(&member, Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "apiKey": "sk-mine" }] }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let cleared = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "clearApiKey": true }] }))).await;
    assert_eq!((&cleared["serverStatus"], &cleared["providers"][1]["keyConfigured"], &cleared["providers"][0]["keyConfigured"]), (&json!("no_key"), &json!(false), &json!(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_organizations_openai_key_is_never_used_for_another_organizations_runs() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = user(&world.app, 2, "Olga Other", "olga@example.com", OrgRole::Owner);
    let olga_user = owner_of(&world.app, 2, "olga@example.com");
    project(&world.app, &olga_user, "OPS", &[("Rotate the keys", "")]);

    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    // The first organization's choice and address are its own.
    let (_, untouched) = world.send(&olga, Method::GET, "/settings", None).await;
    assert_eq!((&untouched["provider"], &untouched["providers"][1]["apiUrl"]), (&json!("anthropic"), &json!("https://api.openai.com/v1")), "{untouched}");

    // The other organization goes through an address of its own.
    let (their_fake, their_address) = fake_model().await;
    let (status, theirs) =
        world.send(&olga, Method::PUT, "/settings", Some(json!({ "provider": "openai", "providers": [{ "id": "openai", "apiUrl": format!("{their_address}/v1") }] }))).await;
    assert_eq!((status, &theirs["serverStatus"], &theirs["providers"][1]["keyConfigured"]), (StatusCode::OK, &json!("no_key"), &json!(false)));
    let mine = world.ok(Method::GET, "/settings", None).await;
    assert_eq!((&mine["provider"], &mine["serverStatus"], &mine["apiUrl"]), (&json!("openai"), &json!("ready"), &json!(format!("{address}/v1"))));

    let waiting = world.start(&olga, "OPS-1", "summarize", "").await;
    assert!(!world.work().await, "the other organization has no key of its own");
    assert_eq!(world.run(&olga, waiting).await["run"]["state"], "queued");
    assert!(fake.requests().is_empty() && their_fake.requests().is_empty());

    world.on_openai(&olga, &their_address, "sk-olga-own-key-9999").await;
    world.start(&world.token, "WEB-1", "summarize", "").await;
    assert!(world.work().await);
    assert!(world.work().await);
    let keys = |fake: &Fake| fake.requests().iter().map(|request| request["authorization"].clone()).collect::<Vec<Value>>();

    assert_eq!(keys(&fake), [json!(format!("Bearer {OPENAI_KEY}"))], "each organization's run at its own address with its own key");
    assert_eq!(keys(&their_fake), [json!("Bearer sk-olga-own-key-9999")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn setting_rotating_and_clearing_the_openai_key_and_choosing_the_provider_are_in_the_audit_log() {
    let world = world();
    let (_fake, address) = fake_model().await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "apiKey": "sk-openai-second-key-0000" }] }))).await;
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "clearApiKey": true }] }))).await;

    let entries = audit(&world, FIRST_ORG);
    let kinds: Vec<(&str, &str)> = entries.iter().map(|(kind, target)| (kind.as_str(), target.as_str())).collect();

    assert_eq!(
        kinds,
        [("settings.changed", "agents"), ("secret.set", "agents.api_key.openai"), ("secret.rotated", "agents.api_key.openai"), ("secret.removed", "agents.api_key.openai")]
    );

    let everything: String = world
        .app
        .read(|connection| Ok(connection.query_row("SELECT group_concat(coalesce(detail, '') || target_label, ' ') FROM org_audit", [], |row| row.get(0))?))
        .unwrap();
    assert!(everything.contains("agents:provider") && everything.contains("agents:openai:api_url"), "{everything}");
    assert!(!everything.contains("openai-test-key") && !everything.contains("second-key"), "{everything}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_is_to_be_deleted_refuses_a_new_key() {
    let world = world();
    world.app.db.write(|tx| Ok(tx.execute("UPDATE organization SET delete_after = '2099-01-01T00:00:00.000Z' WHERE id = 1", [])?)).expect("frozen");

    let (status, error) = world.send(&world.token, Method::PUT, "/settings", Some(json!({ "provider": "openai", "providers": [{ "id": "openai", "apiKey": OPENAI_KEY }] }))).await;
    let settings = world.ok(Method::GET, "/settings", None).await;

    assert_eq!(status, StatusCode::LOCKED, "{error}");
    assert_eq!((&settings["provider"], &settings["providers"][1]["keyConfigured"]), (&json!("anthropic"), &json!(false)));
    assert!(audit(&world, FIRST_ORG).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn openais_refusals_cut_offs_bad_arguments_and_errors_are_told_plainly() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    let outcome = |detail: &Value| (detail["run"]["state"].as_str().unwrap().to_string(), texts(detail).last().cloned().unwrap_or_default());

    let refused = world.start(&world.token, "WEB-1", "refine", "[refuse]").await;
    assert!(world.work().await);
    assert_eq!(outcome(&world.run(&world.token, refused).await), ("failed".to_string(), "The model declined to work on this request".to_string()));

    let cut = world.start(&world.token, "WEB-1", "refine", "[cut-off]").await;
    assert!(world.work().await);
    assert_eq!(outcome(&world.run(&world.token, cut).await), ("failed".to_string(), "The model's answer was cut off before it was complete".to_string()));

    // Arguments that are not JSON go back to the model as an error it can correct.
    let broken = world.start(&world.token, "WEB-1", "refine", "[broken-arguments]").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, broken).await;
    assert!(texts(&detail).contains(&"A proposal was refused: The arguments of this call are not valid JSON; make the call again".to_string()), "{:?}", texts(&detail));
    assert_eq!((&detail["run"]["state"], &detail["proposals"][0]["kind"]), (&json!("waiting"), &json!("update_fields")), "reminded, it proposed after all");
    let answered = fake.requests()[fake.requests().len() - 3]["body"]["input"].as_array().unwrap().clone();
    assert_eq!(answered.last().unwrap()["output"], "Error: The arguments of this call are not valid JSON; make the call again");

    let errors = [
        // OpenAI repeats a wrong key, masked; the run's page, which every member reads, does not.
        (
            vec![(401, json!({ "error": { "message": "Incorrect API key provided: sk-open****5678. You can find your API key at https://platform.openai.com/account/api-keys.", "code": "invalid_api_key" } }))],
            "The model provider rejected the API key (Incorrect API key provided: … You can find your API key at https://platform.openai.com/account/api-keys.)",
            1,
        ),
        (
            vec![(429, json!({ "error": { "message": "You exceeded your current quota.", "type": "insufficient_quota", "code": "insufficient_quota" } }))],
            "The model provider says the account has no credit left (You exceeded your current quota.)",
            1,
        ),
        (vec![(500, json!({ "error": { "message": "boom" } })); 4], "The model provider kept failing (status 500)", 4),
    ];

    for (failures, expected, attempts) in errors {
        fake.requests.lock().unwrap().clear();
        *fake.failures.lock().unwrap() = failures;
        let id = world.start(&world.token, "WEB-2", "summarize", "").await;
        assert!(world.work().await);

        assert_eq!(outcome(&world.run(&world.token, id).await), ("failed".to_string(), expected.to_string()));
        assert_eq!(fake.requests().len(), attempts, "{expected}");
    }

    // A rate limit is waited out.
    fake.requests.lock().unwrap().clear();
    *fake.failures.lock().unwrap() = vec![(429, json!({ "error": { "message": "Rate limit reached", "code": "rate_limit_exceeded" } })); 2];
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    assert_eq!((world.run(&world.token, id).await["run"]["state"].clone(), fake.requests().len()), (json!("succeeded"), 3));
}

/// Collects what a subscriber writes, for a test to read.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_models_retries_are_logged_with_the_run_and_its_organization() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_openai(&world.token, &address, OPENAI_KEY).await;
    *fake.failures.lock().unwrap() = vec![(429, json!({ "error": { "message": "Rate limit reached", "code": "rate_limit_exceeded" } }))];
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;

    // The server's own format, as `main` sets it up, without colours. For the whole process, as
    // in the server: a subscriber for this thread alone misses span callsites that other tests'
    // threads, with no subscriber, registered first.
    let written = Written::default();
    let writer = written.clone();
    let subscriber = tracing_subscriber::fmt().with_target(false).with_ansi(false).with_writer(move || writer.clone()).finish();
    tracing::subscriber::set_global_default(subscriber).expect("no other test sets a subscriber");
    assert!(world.work().await);

    let log = String::from_utf8(written.0.lock().unwrap().clone()).unwrap();
    // Other tests' lines are there too.
    let ours = format!("agent_run{{id={id} org={FIRST_ORG}}}: the model request failed (status 429); retrying");
    assert!(log.lines().any(|line| line.contains(&ours)), "{log}");
}

// ---------- OpenRouter (TEAM-8) ----------

const OPENROUTER_KEY: &str = "sk-or-test-key-4321";

impl World {
    /// OpenRouter's key stored, its address the fake's, and OpenRouter chosen.
    async fn on_openrouter(&self, token: &str, address: &str, key: &str) {
        let (status, settings) = self
            .send(
                token,
                Method::PUT,
                "/settings",
                Some(json!({ "provider": "openrouter", "providers": [{ "id": "openrouter", "apiKey": key, "apiUrl": format!("{address}/api/v1") }] })),
            )
            .await;
        assert_eq!((status, &settings["serverStatus"]), (StatusCode::OK, &json!("ready")), "{settings}");
    }
}

fn close_to(actual: &Value, expected: f64) -> bool {
    actual.as_f64().is_some_and(|actual| (actual - expected).abs() < 1e-12)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_openrouter_calls_its_tools_and_is_charged_what_openrouter_reports() {
    let world = world_at("https://hub.example.com/");
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": ANTHROPIC_KEY, "apiUrl": address, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }] }))).await;
    world.on_openrouter(&world.token, &address, OPENROUTER_KEY).await;

    let refine = world.start(&world.token, "WEB-1", "refine", "Keep it short").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, refine).await;
    let requests = fake.requests();

    assert_eq!(
        (&detail["run"]["state"], &detail["run"]["model"], &detail["run"]["provider"]),
        (&json!("waiting"), &json!("anthropic/claude-sonnet-5.5"), &json!("openrouter")),
        "{:?}",
        texts(&detail)
    );
    assert!(close_to(&detail["run"]["costUsd"], 2.0 * OPENROUTER_COST), "two answers at what OpenRouter says each cost, not the catalog's prices: {}", detail["run"]["costUsd"]);
    assert_eq!((&detail["run"]["inputTokens"], &detail["run"]["outputTokens"]), (&json!(2000), &json!(400)));
    assert_eq!(texts(&detail)[..3], ["Taken by Server", "Reading the issue", "Asking Anthropic: Claude Sonnet 5.5"]);
    assert_eq!((&detail["proposals"][0]["kind"], &detail["proposals"][0]["payload"]), (&json!("update_fields"), &json!({ "description": NEW_DESCRIPTION })));
    assert_eq!(requests.len(), 2);

    for request in &requests {
        assert_eq!((&request["path"], &request["authorization"]), (&json!("/api/v1/chat/completions"), &json!(format!("Bearer {OPENROUTER_KEY}"))), "OpenRouter's key alone");
        assert_eq!((&request["key"], &request["version"], &request["beta"]), (&Value::Null, &Value::Null, &Value::Null));
        assert_eq!((&request["referer"], &request["title"]), (&json!("https://hub.example.com"), &json!("TeamHub")));
    }

    let first = &requests[0]["body"];
    assert_eq!((&first["model"], &first["max_tokens"], &first["messages"][0]["role"]), (&json!("anthropic/claude-sonnet-5.5"), &json!(8000), &json!("system")));
    assert!(first.get("reasoning_effort").is_none() && first.get("max_completion_tokens").is_none());
    assert_eq!(first["tools"][0]["function"]["name"], "propose_update_fields");
    let second = requests[1]["body"]["messages"].as_array().unwrap();
    assert_eq!((&second[3]["role"], &second[3]["tool_call_id"]), (&json!("tool"), &json!("toolu_1")), "the tool call and its result went back");

    // The catalog was asked for models that call tools, without any key.
    let asked = fake.catalog_requests();
    assert_eq!((&asked[0]["query"], &asked[0]["authorization"]), (&json!("supported_parameters=tools"), &Value::Null));

    // With OpenRouter chosen, the settings' own list is the catalog kept, for the pickers to fall
    // back on.
    let settings = world.ok(Method::GET, "/settings", None).await;
    assert_eq!(settings["models"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>(), ["anthropic/claude-sonnet-5.5", "openai/gpt-6-luna"]);

    // An answer that says nothing of its cost is charged at the catalog's prices: 400 prompt
    // tokens at $0.05, 600 written to the cache at $0.05 (no price of its own), 200 out at $0.25.
    fake.no_cost.store(true, Ordering::SeqCst);
    let (_, luna) = world.send(&world.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "openai/gpt-6-luna" }))).await;
    assert!(world.work().await);
    let luna = world.run(&world.token, luna["id"].as_i64().unwrap()).await;
    assert_eq!(luna["run"]["model"], "openai/gpt-6-luna");
    assert!(close_to(&luna["run"]["costUsd"], 0.0001), "{}", luna["run"]["costUsd"]);
    assert_eq!(fake.catalog_requests().len(), 1, "two runs, one fetch: the catalog was kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn openrouters_catalog_leaves_out_models_without_tools_or_a_price_and_settings_never_wait_for_it() {
    let world = world();
    let (fake, address) = fake_model().await;
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": format!("{address}/api/v1") }] }))).await;

    // Before anything has fetched it, the settings list OpenRouter's default alone, by its id.
    let before = world.ok(Method::GET, "/settings", None).await;
    assert_eq!(before["providers"][2]["defaultModel"], "anthropic/claude-sonnet-5.5");
    assert_eq!(
        before["providers"][2]["models"],
        json!([{ "id": "anthropic/claude-sonnet-5.5", "name": "anthropic/claude-sonnet-5.5", "inputPrice": null, "outputPrice": null, "contextLength": null, "supportsTools": true, "created": null, "pricesAsOf": null }])
    );
    assert!(fake.catalog_requests().is_empty(), "reading the settings never asks OpenRouter");

    // Anyone in the organization reads the models, as the settings.
    let (status, models) = world.send(&member, Method::GET, "/providers/openrouter/models", None).await;
    assert_eq!(status, StatusCode::OK, "{models}");
    assert_eq!(models.as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>(), ["anthropic/claude-sonnet-5.5", "openai/gpt-6-luna"]);
    // Its prices are as of the moment it was fetched (TEAM-11), the same for every model of it.
    let fetched_at = models[0]["pricesAsOf"].as_str().expect("the time of the prices").to_string();
    let at = chrono::DateTime::parse_from_rfc3339(&fetched_at).expect("RFC 3339");
    assert!((chrono::Utc::now() - at.with_timezone(&chrono::Utc)).num_seconds().abs() < 60, "{fetched_at}");
    assert_eq!(
        models[0],
        json!({ "id": "anthropic/claude-sonnet-5.5", "name": "Anthropic: Claude Sonnet 5.5", "inputPrice": 2.0, "outputPrice": 10.0, "contextLength": 1_000_000, "supportsTools": true, "created": 1_765_000_000, "pricesAsOf": fetched_at })
    );
    assert_eq!((&models[1]["inputPrice"], &models[1]["outputPrice"]), (&json!(0.05), &json!(0.25)));
    assert_eq!((&models[1]["created"], &models[1]["pricesAsOf"]), (&Value::Null, &json!(fetched_at)), "a model without a date has none");

    // The settings now list the catalog kept, still without asking again.
    let after = world.ok(Method::GET, "/settings", None).await;
    assert_eq!(after["providers"][2]["models"], models);
    assert_eq!(after["models"].as_array().unwrap().len(), 4, "the provider the server asks is still Anthropic");
    assert_eq!(fake.catalog_requests().len(), 1);

    let openai = world.ok(Method::GET, "/providers/openai/models", None).await;
    assert_eq!(openai.as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>(), ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6-luna"]);
    // A provider's own list has the day its prices were written down, and no dates of the models.
    assert!(openai.as_array().unwrap().iter().all(|model| model["pricesAsOf"] == "2026-12-08" && model["created"].is_null()), "{openai}");
    let anthropic = world.ok(Method::GET, "/providers/anthropic/models", None).await;
    assert_eq!(anthropic[0]["pricesAsOf"], "2026-12-08");
    assert_eq!(world.send(&world.token, Method::GET, "/providers/mistral/models", None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_catalog_is_served_while_openrouter_is_down_and_two_instances_do_not_share_one() {
    let first = world();
    let second = world();
    let (fake, address) = fake_model().await;
    let at_fake = json!({ "providers": [{ "id": "openrouter", "apiUrl": format!("{address}/api/v1") }] });
    first.ok(Method::PUT, "/settings", Some(at_fake.clone())).await;
    second.ok(Method::PUT, "/settings", Some(at_fake)).await;

    let fetched = first.ok(Method::GET, "/providers/openrouter/models", None).await;
    first.ok(Method::GET, "/providers/openrouter/models", None).await;
    assert_eq!(fake.catalog_requests().len(), 1, "kept for six hours");

    // Six hours later OpenRouter is down: the catalog kept is served, however old.
    fake.catalog_down.store(true, Ordering::SeqCst);
    openrouter::expire(&first.app);
    assert_eq!(first.ok(Method::GET, "/providers/openrouter/models", None).await, fetched);
    assert_eq!(fake.catalog_requests().len(), 2, "it was asked again");
    // Once that failed, the old one is served for a while without asking OpenRouter again.
    assert_eq!(first.ok(Method::GET, "/providers/openrouter/models", None).await, fetched);
    assert_eq!(fake.catalog_requests().len(), 2, "not asked again right away");

    // The other instance, at the same address, has none of its own to fall back on.
    let (status, error) = second.send(&second.token, Method::GET, "/providers/openrouter/models", None).await;
    assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!(openrouter::UNREACHABLE)), "{error}");

    // Five minutes later OpenRouter is asked again: the same models, fetched at another moment.
    fake.catalog_down.store(false, Ordering::SeqCst);
    openrouter::expire(&second.app);
    let without_time = |models: Value| models.as_array().unwrap().iter().map(|model| json!({ "id": model["id"], "inputPrice": model["inputPrice"], "created": model["created"] })).collect::<Vec<_>>();
    assert_eq!(without_time(second.ok(Method::GET, "/providers/openrouter/models", None).await), without_time(fetched));
    assert_eq!(fake.catalog_requests().len(), 4);
}

/// TEAM-11: the pickers' "refresh prices" has OpenRouter's catalog fetched again while the one
/// kept is still fresh, but each address at most once a minute, whoever asks; and a refresh
/// that fails serves the one kept, with the time of its own prices.
#[tokio::test(flavor = "multi_thread")]
async fn refreshing_the_catalog_fetches_it_again_at_most_once_a_minute_and_keeps_the_old_one_when_that_fails() {
    let world = world();
    let (fake, address) = fake_model().await;
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": format!("{address}/api/v1") }] }))).await;

    // Nothing kept yet: a refresh is a first fetch.
    let (status, first) = world.send(&member, Method::GET, "/providers/openrouter/models?refresh=true", None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(fake.catalog_requests().len(), 1);

    // Asked again within the minute, by anyone: OpenRouter is not asked, the one kept is served.
    assert_eq!(world.send(&member, Method::GET, "/providers/openrouter/models?refresh=true", None).await.1, first);
    assert_eq!(world.ok(Method::GET, "/providers/openrouter/models?refresh=true", None).await, first);
    assert_eq!(fake.catalog_requests().len(), 1, "at most once a minute");

    // A minute on, the catalog is still fresh: a plain read serves it, a refresh fetches it.
    openrouter::allow_refresh(&world.app);
    assert_eq!(world.ok(Method::GET, "/providers/openrouter/models", None).await, first);
    assert_eq!(fake.catalog_requests().len(), 1, "a plain read never fetches a fresh catalog");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let refreshed = world.ok(Method::GET, "/providers/openrouter/models?refresh=true", None).await;
    assert_eq!(fake.catalog_requests().len(), 2, "the refresh fetched it");
    assert_ne!(refreshed[0]["pricesAsOf"], first[0]["pricesAsOf"], "the prices are as of the new fetch");
    assert_eq!(world.ok(Method::GET, "/settings", None).await["providers"][2]["models"], refreshed, "the settings list the new one");

    // OpenRouter is down: a refresh serves the one kept, with the time of its prices.
    fake.catalog_down.store(true, Ordering::SeqCst);
    openrouter::allow_refresh(&world.app);
    assert_eq!(world.ok(Method::GET, "/providers/openrouter/models?refresh=true", None).await, refreshed);
    assert_eq!(fake.catalog_requests().len(), 3, "it was asked");

    // A refresh of a provider without a catalog lists its own models and asks nothing.
    let zai = world.ok(Method::GET, "/providers/zai/models?refresh=true", None).await;
    assert_eq!(zai.as_array().map(Vec::len), Some(3));
    assert_eq!(fake.catalog_requests().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_without_a_model_a_run_can_use_never_replaces_the_catalog_kept() {
    let first = world();
    let second = world();
    let (fake, address) = fake_model().await;
    let at_fake = json!({ "providers": [{ "id": "openrouter", "apiUrl": format!("{address}/api/v1") }] });
    first.ok(Method::PUT, "/settings", Some(at_fake.clone())).await;
    second.ok(Method::PUT, "/settings", Some(at_fake)).await;
    let fetched = first.ok(Method::GET, "/providers/openrouter/models", None).await;

    // Six hours later OpenRouter answers with an empty list: the catalog kept is served still.
    fake.catalog_empty.store(true, Ordering::SeqCst);
    openrouter::expire(&first.app);
    assert_eq!(first.ok(Method::GET, "/providers/openrouter/models", None).await, fetched);
    assert_eq!(fake.catalog_requests().len(), 2, "it was asked again");

    // An instance with none kept is told OpenRouter cannot be reached, not shown an empty list.
    let (status, error) = second.send(&second.token, Method::GET, "/providers/openrouter/models", None).await;
    assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!(openrouter::UNREACHABLE)), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_catalog_kept_openrouter_is_asked_once_every_five_minutes_by_one_caller_at_a_time() {
    let world = world();
    let (fake, address) = fake_model().await;
    let models = "/providers/openrouter/models";
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": format!("{address}/api/v1") }] }))).await;

    // Down, with nothing kept: the failure is kept, so callers are told at once.
    fake.catalog_down.store(true, Ordering::SeqCst);

    for _ in 0..3 {
        let (status, error) = world.send(&world.token, Method::GET, models, None).await;
        assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!(openrouter::UNREACHABLE)), "{error}");
    }

    assert_eq!(fake.catalog_requests().len(), 1, "asked once, not by every caller");

    // Five minutes later it is up but slow: of four callers at once, one fetches it, and the
    // others do not send the same request. Those that come while it does are told that it is
    // being fetched, not that OpenRouter cannot be reached.
    fake.catalog_down.store(false, Ordering::SeqCst);
    fake.catalog_delay_ms.store(300, Ordering::SeqCst);
    openrouter::expire(&world.app);
    let token = world.token.as_str();
    let (a, b, c, d) = tokio::join!(
        world.send(token, Method::GET, models, None),
        world.send(token, Method::GET, models, None),
        world.send(token, Method::GET, models, None),
        world.send(token, Method::GET, models, None),
    );
    let answers = [a, b, c, d];
    let statuses = answers.iter().map(|(status, _)| *status).collect::<Vec<_>>();

    assert_eq!(fake.catalog_requests().len(), 2, "one fetch for four callers: {statuses:?}");
    assert!(statuses.contains(&StatusCode::OK), "{answers:?}");
    for (status, answer) in &answers {
        assert!(
            *status == StatusCode::OK || (*status, &answer["error"]["message"]) == (StatusCode::SERVICE_UNAVAILABLE, &json!(openrouter::FETCHING)),
            "{answers:?}"
        );
    }
    assert_eq!(world.ok(Method::GET, models, None).await.as_array().unwrap().len(), 2, "and then everyone has it");
    assert_eq!(fake.catalog_requests().len(), 2);
}

/// TEAM-63: the first fetch of the catalog is no outage. A picker that asks meanwhile is told it
/// is being fetched; a save that checks a model and the worker wait for it instead of refusing
/// the model or going on without its prices.
#[tokio::test(flavor = "multi_thread")]
async fn while_the_first_catalog_is_fetched_pickers_are_told_so_and_a_save_and_a_run_wait_for_it() {
    let world = world();
    let (fake, address) = fake_model().await;
    let models = "/providers/openrouter/models";
    world.on_openrouter(&world.token, &address, OPENROUTER_KEY).await;
    // A BYOK answer without the provider's charge: the run can only be charged at the catalog's
    // prices, and stops when it has none (as in the test after this one).
    fake.byok.store(true, Ordering::SeqCst);
    fake.catalog_delay_ms.store(1500, Ordering::SeqCst);
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(fake.catalog_requests().is_empty(), "nothing has asked for the catalog yet");

    let (first, (picker, saved, worked)) = tokio::join!(world.send(&world.token, Method::GET, models, None), async {
        // Once the first caller's request has reached OpenRouter, the others come.
        while fake.catalog_requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let picker = world.send(&world.token, Method::GET, models, None).await;
        let save = json!({ "providers": [{ "id": "openrouter", "defaultModel": "openai/gpt-6-luna" }] });
        let (saved, worked) = tokio::join!(world.send(&world.token, Method::PUT, "/settings", Some(save)), world.work());

        (picker, saved, worked)
    });

    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(first.1.as_array().unwrap().len(), 2);
    assert_eq!((picker.0, &picker.1["error"]["message"]), (StatusCode::SERVICE_UNAVAILABLE, &json!(openrouter::FETCHING)), "{}", picker.1);
    assert_eq!(saved.0, StatusCode::OK, "the save waited for the catalog: {}", saved.1);
    assert_eq!(saved.1["providers"][2]["defaultModel"], "openai/gpt-6-luna");
    assert!(worked);
    let detail = world.run(&world.token, id).await;
    assert_eq!(detail["run"]["state"], "succeeded", "the run waited for the catalog's prices: {:?}", texts(&detail));
    assert!(detail["run"]["costUsd"].as_f64().is_some_and(|cost| cost > 0.0), "{}", detail["run"]["costUsd"]);
    assert_eq!(fake.catalog_requests().len(), 1, "one fetch for all of them");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_neither_openrouter_nor_a_catalog_prices_stops_the_run_rather_than_cost_nothing() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_openrouter(&world.token, &address, OPENROUTER_KEY).await;

    // No catalog to be had, and the answer of a BYOK request without the provider's charge.
    fake.catalog_down.store(true, Ordering::SeqCst);
    fake.byok.store(true, Ordering::SeqCst);
    let refine = world.start(&world.token, "WEB-1", "refine", "Keep it short").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, refine).await;

    assert_eq!(
        (&detail["run"]["state"], texts(&detail).last().unwrap().as_str()),
        (&json!("failed"), "OpenRouter did not say what the model's answer cost and its prices could not be had, so the run stopped"),
        "{:?}",
        texts(&detail)
    );
    assert_eq!(fake.requests().len(), 1, "no step after the one it could not count");
    assert!(detail["run"]["inputTokens"].as_i64().unwrap() > 0, "its tokens are counted");

    // With the catalog, the same answer is charged at its prices, as in the first OpenRouter test.
    fake.catalog_down.store(false, Ordering::SeqCst);
    openrouter::expire(&world.app);
    let (_, luna) = world.send(&world.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "openai/gpt-6-luna" }))).await;
    assert!(world.work().await);
    let luna = world.run(&world.token, luna["id"].as_i64().unwrap()).await;
    assert_eq!(luna["run"]["state"], "succeeded", "{:?}", texts(&luna));
    assert!(close_to(&luna["run"]["costUsd"], 0.0001), "{}", luna["run"]["costUsd"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_an_openrouter_model_checks_it_against_the_catalog_and_refuses_while_it_cannot_be_had() {
    let world = world();
    let (fake, address) = fake_model().await;
    let url = format!("{address}/api/v1");

    // OpenRouter down and nothing kept: the model cannot be checked, so nothing is saved.
    fake.catalog_down.store(true, Ordering::SeqCst);
    let (status, error) = world.send(&world.token, Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": url, "defaultModel": "openai/gpt-6-luna" }] }))).await;
    assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_GATEWAY, &json!("OpenRouter could not be reached, so the model cannot be checked; try again later")), "{error}");
    let unchanged = world.ok(Method::GET, "/settings", None).await;
    assert_eq!((&unchanged["providers"][2]["apiUrl"], &unchanged["providers"][2]["defaultModel"]), (&json!("https://openrouter.ai/api/v1"), &json!("anthropic/claude-sonnet-5.5")));

    // The address set in the same save is the one asked, five minutes later.
    fake.catalog_down.store(false, Ordering::SeqCst);
    openrouter::expire(&world.app);
    let saved = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": url, "defaultModel": "openai/gpt-6-luna" }] }))).await;
    assert_eq!((&saved["providers"][2]["apiUrl"], &saved["providers"][2]["defaultModel"]), (&json!(url), &json!("openai/gpt-6-luna")));
    assert_eq!(saved["providers"][2]["models"].as_array().unwrap().len(), 2, "the catalog the save fetched");

    for wrong in ["openrouter/auto", "meta/talker", "vendor/missing", "claude-sonnet-5-5", "gpt-6.2-sol"] {
        let (status, error) = world.send(&world.token, Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "defaultModel": wrong }] }))).await;
        assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_REQUEST, &json!("That is not one of the models the server can use")), "{wrong}");
    }

    let kept = world.ok(Method::GET, "/settings", None).await;
    assert_eq!(kept["providers"][2]["defaultModel"], "openai/gpt-6-luna");
    // A model of the catalog is no model of OpenAI's.
    assert_eq!(world.send(&world.token, Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "defaultModel": "openai/gpt-6-luna" }] }))).await.0, StatusCode::BAD_REQUEST);

    // A run that names no model is carried out with the default saved, not OpenRouter's own.
    world.on_openrouter(&world.token, &address, OPENROUTER_KEY).await;
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, id).await;
    assert_eq!((&detail["run"]["state"], &detail["run"]["model"]), (&json!("succeeded"), &json!("openai/gpt-6-luna")), "{:?}", texts(&detail));
    assert_eq!(fake.requests().last().unwrap()["body"]["model"], "openai/gpt-6-luna");

    // So it is at an address with no catalog kept, while OpenRouter's list is down.
    fake.catalog_down.store(true, Ordering::SeqCst);
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": url.replace("127.0.0.1", "localhost") }] }))).await;
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, id).await;
    assert_eq!((&detail["run"]["state"], &detail["run"]["model"]), (&json!("succeeded"), &json!("openai/gpt-6-luna")), "{:?}", texts(&detail));
    assert_eq!(fake.requests().last().unwrap()["body"]["model"], "openai/gpt-6-luna");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_naming_a_model_openrouter_lacks_fails_one_of_another_provider_gets_the_default_and_no_catalog_stops_nothing() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_openrouter(&world.token, &address, OPENROUTER_KEY).await;

    let (_, missing) = world.send(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "summarize", "model": "vendor/missing" }))).await;
    assert!(world.work().await);
    let missing = world.run(&world.token, missing["id"].as_i64().unwrap()).await;
    assert_eq!((&missing["run"]["state"], texts(&missing).last().unwrap().as_str()), (&json!("failed"), "The model vendor/missing is not available on OpenRouter"));
    assert_eq!((&missing["run"]["model"], &missing["run"]["provider"]), (&json!("vendor/missing"), &Value::Null), "not swapped for another");
    assert!(fake.requests().is_empty(), "nothing was asked of a model");

    let (_, claude) = world.send(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "summarize", "model": "claude-opus-5-5" }))).await;
    assert!(world.work().await);
    let claude = world.run(&world.token, claude["id"].as_i64().unwrap()).await;
    assert_eq!((&claude["run"]["state"], &claude["run"]["model"]), (&json!("succeeded"), &json!("anthropic/claude-sonnet-5.5")), "a Claude model is Anthropic's to run: OpenRouter's default is");
    assert_eq!(fake.requests()[0]["body"]["model"], "anthropic/claude-sonnet-5.5");

    // Another instance that has never had the catalog, while OpenRouter's list is down: the run
    // goes ahead with the default, and is charged what OpenRouter reports.
    let other = world_at("http://localhost");
    other.on_openrouter(&other.token, &address, OPENROUTER_KEY).await;
    fake.catalog_down.store(true, Ordering::SeqCst);
    let id = other.start(&other.token, "WEB-2", "summarize", "").await;
    assert!(other.work().await);
    let detail = other.run(&other.token, id).await;
    assert_eq!((&detail["run"]["state"], &detail["run"]["model"]), (&json!("succeeded"), &json!("anthropic/claude-sonnet-5.5")), "{:?}", texts(&detail));
    assert!(close_to(&detail["run"]["costUsd"], OPENROUTER_COST), "{}", detail["run"]["costUsd"]);

    // A model the person named goes ahead too, by its id, and is not swapped for the default.
    let (_, named) = other.send(&other.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "openai/gpt-6-luna" }))).await;
    assert!(other.work().await);
    let named = other.run(&other.token, named["id"].as_i64().unwrap()).await;
    assert_eq!((&named["run"]["state"], &named["run"]["model"]), (&json!("succeeded"), &json!("openai/gpt-6-luna")), "{:?}", texts(&named));
    assert_eq!(fake.requests().last().unwrap()["body"]["model"], "openai/gpt-6-luna");
    assert!(close_to(&named["run"]["costUsd"], OPENROUTER_COST), "{}", named["run"]["costUsd"]);
}

/// A runner's engine is Claude's: an OpenRouter model, whose id always has a slash, is not one it
/// can use, while a Claude model the person named stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_takes_an_openrouter_model_as_foreign_and_keeps_a_claude_model() {
    let world = world();
    world.ok(Method::POST, "/runners/heartbeat", Some(json!({ "runnerId": "desk-1", "name": "Desktop", "kinds": ["custom"], "version": "1" }))).await;

    for (key, named, kept) in [("WEB-1", "anthropic/claude-sonnet-5.5", Value::Null), ("WEB-2", "claude-haiku-5-5", json!("claude-haiku-5-5"))] {
        let (_, run) = world.send(&world.token, Method::POST, &format!("/issues/{key}/runs"), Some(json!({ "kind": "custom", "model": named }))).await;
        let claimed = world.ok(Method::POST, "/runs/claim", Some(json!({ "runnerId": "desk-1", "kinds": ["custom"] }))).await;

        assert_eq!(claimed["run"]["id"], run["id"]);
        assert_eq!(claimed["run"]["model"], kept, "{named}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_organizations_openrouter_key_goes_only_with_its_own_runs_and_only_https_addresses_are_named() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = user(&world.app, 2, "Olga Other", "olga@example.com", OrgRole::Owner);
    let olga_user = owner_of(&world.app, 2, "olga@example.com");
    project(&world.app, &olga_user, "OPS", &[("Rotate the keys", "")]);
    world.on_openrouter(&world.token, &address, OPENROUTER_KEY).await;

    let (their_fake, their_address) = fake_model().await;
    let (_, theirs) = world.send(&olga, Method::PUT, "/settings", Some(json!({ "provider": "openrouter", "providers": [{ "id": "openrouter", "apiUrl": format!("{their_address}/api/v1") }] }))).await;
    assert_eq!((&theirs["serverStatus"], &theirs["providers"][2]["keyConfigured"]), (&json!("no_key"), &json!(false)), "{theirs}");
    let waiting = world.start(&olga, "OPS-1", "summarize", "").await;
    assert!(!world.work().await, "the other organization has no OpenRouter key of its own");
    assert_eq!(world.run(&olga, waiting).await["run"]["state"], "queued");

    world.on_openrouter(&olga, &their_address, "sk-or-olga-own-9999").await;
    world.start(&world.token, "WEB-1", "summarize", "").await;
    assert!(world.work().await);
    assert!(world.work().await);
    let sent = |fake: &Fake| fake.requests().iter().map(|request| (request["authorization"].clone(), request["referer"].clone(), request["title"].clone())).collect::<Vec<_>>();

    // The instance is reached at http://localhost here, which is nobody's public address.
    assert_eq!(sent(&fake), [(json!(format!("Bearer {OPENROUTER_KEY}")), Value::Null, json!("TeamHub"))]);
    assert_eq!(sent(&their_fake), [(json!("Bearer sk-or-olga-own-9999"), Value::Null, json!("TeamHub"))]);
}

// ---------- Z.AI (TEAM-10) ----------

const ZAI_KEY: &str = "zai-test-key.9876";

impl World {
    /// Z.AI's key stored, its address the fake's, and Z.AI chosen.
    async fn on_zai(&self, token: &str, address: &str, key: &str) {
        let (status, settings) = self
            .send(token, Method::PUT, "/settings", Some(json!({ "provider": "zai", "providers": [{ "id": "zai", "apiKey": key, "apiUrl": format!("{address}/api/paas/v4") }] })))
            .await;
        assert_eq!((status, &settings["serverStatus"]), (StatusCode::OK, &json!("ready")), "{settings}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_zai_round_trips_its_tool_calls_and_reasoning_with_zais_key_alone_at_its_prices() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": ANTHROPIC_KEY, "apiUrl": address, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }] }))).await;
    world.on_zai(&world.token, &address, ZAI_KEY).await;

    let refine = world.start(&world.token, "WEB-1", "refine", "Keep it short").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, refine).await;
    let requests = fake.requests();

    assert_eq!((&detail["run"]["state"], &detail["run"]["model"], &detail["run"]["provider"]), (&json!("waiting"), &json!("glm-5.4"), &json!("zai")), "{:?}", texts(&detail));
    assert_eq!(
        (&detail["run"]["inputTokens"], &detail["run"]["outputTokens"], &detail["run"]["costUsd"]),
        (&json!(2000), &json!(400), &json!(0.003876)),
        "at GLM-5.4's prices: 1000 prompt tokens at $1.40, then 400 at $1.40 and 600 read from the cache at $0.26, 200 out at $4.40 each time"
    );
    assert_eq!(texts(&detail)[..3], ["Taken by Server", "Reading the issue", "Asking GLM-5.4"]);
    assert_eq!((&detail["proposals"][0]["kind"], &detail["proposals"][0]["payload"]), (&json!("update_fields"), &json!({ "description": NEW_DESCRIPTION })));
    assert!(!detail.to_string().contains(ZAI_REASONING), "the model's reasoning is never shown on the run");
    assert_eq!(requests.len(), 2);

    for request in &requests {
        assert_eq!((&request["path"], &request["authorization"]), (&json!("/api/paas/v4/chat/completions"), &json!(format!("Bearer {ZAI_KEY}"))), "Z.AI's key alone");
        assert_eq!((&request["key"], &request["version"], &request["beta"]), (&Value::Null, &Value::Null, &Value::Null), "nothing of Anthropic's");
    }

    let first = &requests[0]["body"];
    assert_eq!((&first["model"], &first["max_tokens"], &first["reasoning_effort"]), (&json!("glm-5.4"), &json!(16_000), &json!("high")));
    assert_eq!(first["messages"][0]["role"], "system");
    assert!(first.get("max_completion_tokens").is_none());
    assert_eq!((&first["tools"][0]["type"], &first["tools"][0]["function"]["name"]), (&json!("function"), &json!("propose_update_fields")));
    let second = requests[1]["body"]["messages"].as_array().unwrap();
    assert_eq!(second[2]["tool_calls"][0]["function"]["name"], "propose_update_fields");
    assert_eq!(second[2]["reasoning_content"], ZAI_REASONING, "the reasoning goes back unchanged with the call it led to");
    assert_eq!((&second[3]["role"], &second[3]["tool_call_id"]), (&json!("tool"), &json!("toolu_1")));
    assert!(second[3]["content"].as_str().unwrap().starts_with("Recorded as proposal"));

    // Another of its models, by name, at that model's prices; a model of another provider gets the default.
    fake.requests.lock().unwrap().clear();
    let (_, flash) = world.send(&world.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "glm-5.3-flash" }))).await;
    assert!(world.work().await);
    let (_, sol) = world.send(&world.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "gpt-6.2-sol" }))).await;
    assert!(world.work().await);
    let requests = fake.requests();
    let flash = world.run(&world.token, flash["id"].as_i64().unwrap()).await;
    let sol = world.run(&world.token, sol["id"].as_i64().unwrap()).await;

    assert_eq!((&requests[0]["body"]["model"], &requests[1]["body"]["model"]), (&json!("glm-5.3-flash"), &json!("glm-5.4")));
    // 1000 prompt tokens at $0.15 and 200 out at $0.50.
    assert_eq!((&flash["run"]["model"], &flash["run"]["costUsd"]), (&json!("glm-5.3-flash"), &json!(0.00025)));
    assert_eq!((&sol["run"]["model"], &sol["run"]["provider"]), (&json!("glm-5.4"), &json!("zai")));
}

#[tokio::test(flavor = "multi_thread")]
async fn zai_offers_its_glm_models_without_asking_it_and_takes_the_coding_plan_address() {
    let world = world();
    let (fake, address) = fake_model().await;
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    let fresh = world.ok(Method::GET, "/settings", None).await;
    let zai = &fresh["providers"][3];

    assert_eq!((&zai["id"], &zai["name"], &zai["apiUrl"], &zai["defaultModel"]), (&json!("zai"), &json!("Z.AI"), &json!("https://api.z.ai/api/paas/v4"), &json!("glm-5.4")));
    assert_eq!((&zai["keyConfigured"], &zai["keyHint"]), (&json!(false), &Value::Null));

    let (status, models) = world.send(&member, Method::GET, "/providers/zai/models", None).await;
    assert_eq!(status, StatusCode::OK, "{models}");
    assert_eq!(models, zai["models"], "the same list as the settings");
    assert_eq!(models.as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>(), ["glm-5.4", "glm-5.3", "glm-5.3-flash"]);
    assert_eq!(models[0], json!({ "id": "glm-5.4", "name": "GLM-5.4", "inputPrice": 1.4, "outputPrice": 4.4, "contextLength": 1_000_000, "supportsTools": true, "created": null, "pricesAsOf": "2026-12-10" }));
    assert_eq!((&models[2]["inputPrice"], &models[2]["outputPrice"]), (&json!(0.15), &json!(0.5)));
    assert!(fake.requests().is_empty() && fake.catalog_requests().is_empty(), "nothing is fetched: Z.AI has no list of models to ask for");

    let saved = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "zai", "defaultModel": "glm-5.3", "apiUrl": "https://api.z.ai/api/coding/paas/v4/" }] }))).await;
    assert_eq!((&saved["providers"][3]["defaultModel"], &saved["providers"][3]["apiUrl"]), (&json!("glm-5.3"), &json!("https://api.z.ai/api/coding/paas/v4")));
    assert_eq!(saved["provider"], "anthropic", "saving Z.AI's settings chooses nothing");

    for wrong in [
        json!({ "providers": [{ "id": "zai", "defaultModel": "gpt-6.2-sol" }] }),
        json!({ "providers": [{ "id": "zai", "defaultModel": "glm-5.3-flashx" }] }),
        json!({ "providers": [{ "id": "zai", "apiUrl": "http://api.z.ai/api/paas/v4" }] }),
    ] {
        assert_eq!(world.send(&world.token, Method::PUT, "/settings", Some(wrong.clone())).await.0, StatusCode::BAD_REQUEST, "{wrong}");
    }

    let blank = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "zai", "apiUrl": "" }] }))).await;
    assert_eq!(blank["providers"][3]["apiUrl"], "https://api.z.ai/api/paas/v4", "a blank address is the standard one again");

    // Chosen with a key, the server's own list is Z.AI's.
    world.on_zai(&world.token, &address, ZAI_KEY).await;
    let chosen = world.ok(Method::GET, "/settings", None).await;
    assert_eq!((&chosen["defaultModel"], &chosen["models"]), (&json!("glm-5.3"), &models));
}

#[tokio::test(flavor = "multi_thread")]
async fn zais_key_is_never_given_back_and_only_owners_see_its_hint() {
    let world = world();
    let (_fake, address) = fake_model().await;
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    world.on_zai(&world.token, &address, ZAI_KEY).await;
    let id = world.start(&world.token, "WEB-1", "refine", "").await;
    assert!(world.work().await);

    let as_owner = world.ok(Method::GET, "/settings", None).await;
    let (_, as_member) = world.send(&member, Method::GET, "/settings", None).await;
    let (_, models) = world.send(&member, Method::GET, "/providers/zai/models", None).await;
    let run = world.run(&world.token, id).await;

    assert_eq!((&as_owner["keyHint"], &as_owner["providers"][3]["keyHint"]), (&json!("…9876"), &json!("…9876")));
    assert_eq!((&as_member["keyConfigured"], &as_member["keyHint"], &as_member["providers"][3]["keyConfigured"], &as_member["providers"][3]["keyHint"]), (&json!(true), &Value::Null, &json!(true), &Value::Null));

    for answer in [&as_owner, &as_member, &models, &run] {
        assert!(!answer.to_string().contains("zai-test-key"), "{answer}");
    }
    assert!(!as_member.to_string().contains("…9876"), "no hint for a member");

    let (status, _) = world.send(&member, Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "zai", "apiKey": "mine.0000" }] }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let entries = audit(&world, FIRST_ORG);
    assert!(entries.contains(&("secret.set".to_string(), "agents.api_key.zai".to_string())), "{entries:?}");
    let everything: String = world
        .app
        .read(|connection| Ok(connection.query_row("SELECT group_concat(coalesce(detail, '') || target_label, ' ') FROM org_audit", [], |row| row.get(0))?))
        .unwrap();
    assert!(everything.contains("agents:zai:api_url") && !everything.contains("zai-test-key"), "{everything}");

    let cleared = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "zai", "clearApiKey": true }] }))).await;
    assert_eq!((&cleared["serverStatus"], &cleared["providers"][3]["keyConfigured"]), (&json!("no_key"), &json!(false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn zais_rejected_key_empty_balance_and_plan_limits_are_told_at_once_and_its_rate_limit_is_waited_out() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.on_zai(&world.token, &address, ZAI_KEY).await;
    let outcome = |detail: &Value| (detail["run"]["state"].as_str().unwrap().to_string(), texts(detail).last().cloned().unwrap_or_default());
    // Z.AI's error body (https://docs.z.ai/api-reference/api-code): its own code, as a string.
    let error = |code: &str, message: &str| json!({ "error": { "code": code, "message": message } });

    let errors = [
        (vec![(401, error("1000", "Authentication Failed"))], "The model provider rejected the API key (Authentication Failed)", 1),
        (
            vec![(429, error("1113", "Insufficient balance or no resource package. Please recharge."))],
            "The model provider says the account has no credit left (Insufficient balance or no resource package. Please recharge.)",
            1,
        ),
        (
            vec![(429, error("1310", "Weekly/Monthly Limit Exhausted. Your limit will reset at 2026-12-14 00:00:00"))],
            "The model provider says the account has reached a limit of its plan (Weekly/Monthly Limit Exhausted. Your limit will reset at 2026-12-14 00:00:00)",
            1,
        ),
        (vec![(429, error("1305", "The service may be temporarily overloaded, please try again later")); 4], "The model provider kept failing (status 429)", 4),
    ];

    for (failures, expected, attempts) in errors {
        fake.requests.lock().unwrap().clear();
        *fake.failures.lock().unwrap() = failures;
        let id = world.start(&world.token, "WEB-2", "summarize", "").await;
        assert!(world.work().await);

        assert_eq!(outcome(&world.run(&world.token, id).await), ("failed".to_string(), expected.to_string()));
        assert_eq!(fake.requests().len(), attempts, "{expected}");
    }

    // A rate limit is waited out.
    fake.requests.lock().unwrap().clear();
    *fake.failures.lock().unwrap() = vec![(429, error("1302", "Rate limit reached for requests")); 2];
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    assert_eq!((world.run(&world.token, id).await["run"]["state"].clone(), fake.requests().len()), (json!("succeeded"), 3));
}

/// A runner's engine is Claude's: a run that names a GLM model is taken without it.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_taking_a_run_that_names_a_glm_model_gets_no_model() {
    let world = world();
    let (_fake, address) = fake_model().await;
    world.on_zai(&world.token, &address, ZAI_KEY).await;
    world.ok(Method::POST, "/runners/heartbeat", Some(json!({ "runnerId": "desk-1", "name": "Desktop", "kinds": ["custom"], "version": "1" }))).await;

    let (_, run) = world.send(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "custom", "model": "glm-5.4" }))).await;
    assert_eq!(run["model"], "glm-5.4", "{run}");
    let claimed = world.ok(Method::POST, "/runs/claim", Some(json!({ "runnerId": "desk-1", "kinds": ["custom"] }))).await;
    let detail = world.run(&world.token, run["id"].as_i64().unwrap()).await;

    assert_eq!(claimed["run"]["id"], run["id"]);
    assert_eq!((&claimed["run"]["model"], &detail["run"]["model"], &detail["run"]["provider"]), (&Value::Null, &Value::Null, &Value::Null));
}

// ---------- a provider and model per activity (TEAM-12) ----------

/// The entry of `activity` among the settings' `activityModels`.
fn activity(settings: &Value, activity: &str) -> Value {
    settings["activityModels"].as_array().expect("the activities").iter().find(|entry| entry["activity"] == activity).cloned().expect("the activity")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_activity_assigned_to_another_provider_runs_with_its_key_and_model_and_is_charged_at_its_prices() {
    let world = world();
    let (fake, address) = fake_model().await;
    // Anthropic is the organization's default; summaries are given OpenAI's GPT-6.2 Astra.
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": ANTHROPIC_KEY, "apiUrl": address, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }] }))).await;
    let saved = world.ok(Method::PUT, "/settings", Some(json!({ "activityModels": [{ "activity": "summarize", "provider": "openai", "model": "gpt-6.2-astra" }] }))).await;
    assert_eq!((&saved["provider"], &saved["serverStatus"]), (&json!("anthropic"), &json!("ready")), "the organization's default stays");
    let summarize = activity(&saved, "summarize");
    assert_eq!(
        (&summarize["provider"], &summarize["model"], &summarize["effectiveProvider"], &summarize["effectiveModel"], &summarize["fallsBack"], &summarize["ready"]),
        (&json!("openai"), &json!("gpt-6.2-astra"), &json!("openai"), &json!("gpt-6.2-astra"), &json!(false), &json!(true))
    );
    let refine = activity(&saved, "refine");
    assert_eq!((&refine["provider"], &refine["effectiveProvider"], &refine["effectiveModel"]), (&Value::Null, &json!("anthropic"), &json!("claude-sonnet-5-5")));
    assert_eq!(
        saved["activityModels"].as_array().unwrap().iter().map(|entry| entry["activity"].as_str().unwrap()).collect::<Vec<_>>(),
        ["refine", "breakdown", "summarize", "triage", "custom", "intake", "explore"]
    );

    // A summary: OpenAI's key and the activity's model, at Astra's price, and the run says whose.
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, id).await;
    let request = fake.requests().last().cloned().unwrap();
    assert_eq!((&request["path"], &request["authorization"], &request["body"]["model"]), (&json!("/v1/responses"), &json!(format!("Bearer {OPENAI_KEY}")), &json!("gpt-6.2-astra")));
    assert_eq!((&detail["run"]["provider"], &detail["run"]["model"], &detail["run"]["costUsd"]), (&json!("openai"), &json!("gpt-6.2-astra"), &json!(0.0172)));

    // The run's own choice still wins, within the activity's provider.
    let (_, luna) = world.send(&world.token, Method::POST, "/issues/WEB-2/runs", Some(json!({ "kind": "summarize", "model": "gpt-6-luna" }))).await;
    assert!(world.work().await);
    assert_eq!(fake.requests().last().unwrap()["body"]["model"], "gpt-6-luna");
    let luna = world.run(&world.token, luna["id"].as_i64().unwrap()).await;
    assert_eq!((&luna["run"]["provider"], &luna["run"]["model"], &luna["run"]["costUsd"]), (&json!("openai"), &json!("gpt-6-luna"), &json!(0.000215)));

    // An activity with no assignment asks the organization's default, with Anthropic's key.
    fake.requests.lock().unwrap().clear();
    let id = world.start(&world.token, "WEB-1", "refine", "Keep it short").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, id).await;
    assert!(fake.requests().iter().all(|request| request["path"] == "/v1/messages" && request["key"] == ANTHROPIC_KEY), "{:?}", fake.requests());
    assert_eq!((&detail["run"]["provider"], &detail["run"]["model"]), (&json!("anthropic"), &json!("claude-sonnet-5-5")));

    // Given back to the organization's default, summaries ask Anthropic again.
    let back = world.ok(Method::PUT, "/settings", Some(json!({ "activityModels": [{ "activity": "summarize", "provider": null }] }))).await;
    assert_eq!((&activity(&back, "summarize")["provider"], &activity(&back, "summarize")["effectiveProvider"]), (&Value::Null, &json!("anthropic")));
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    assert_eq!(world.run(&world.token, id).await["run"]["provider"], "anthropic");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_activity_is_carried_out_on_its_own_providers_key_while_the_default_has_none() {
    let world = world();
    let (fake, address) = fake_model().await;
    // Only OpenAI has a key; Anthropic, the default, has none.
    let saved = world
        .ok(
            Method::PUT,
            "/settings",
            Some(json!({ "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }], "activityModels": [{ "activity": "intake", "provider": "openai" }] })),
        )
        .await;
    assert_eq!(saved["serverStatus"], "no_key", "the default has no key");
    assert_eq!((&activity(&saved, "intake")["ready"], &activity(&saved, "intake")["effectiveModel"]), (&json!(true), &json!("gpt-6.2-sol")), "OpenAI's default model");
    assert_eq!(activity(&saved, "refine")["ready"], false);

    // A project's run of that kind is taken and carried out with OpenAI's key.
    let (status, intake) = world.send(&world.token, Method::POST, "/projects/WEB/runs", Some(json!({ "kind": "intake", "instructions": "Export the report as CSV" }))).await;
    assert_eq!(status, StatusCode::OK, "{intake}");
    assert!(world.work().await);
    let detail = world.run(&world.token, intake["id"].as_i64().unwrap()).await;
    assert_eq!((&detail["run"]["provider"], &detail["run"]["state"]), (&json!("openai"), &json!("waiting")), "{:?}", texts(&detail));
    assert!(fake.requests().iter().all(|request| request["authorization"] == format!("Bearer {OPENAI_KEY}")));

    // A kind left to the default still waits: its provider has no key.
    world.start(&world.token, "WEB-1", "refine", "").await;
    assert!(!world.work().await);

    // The monthly cap holds for the activity too, though the default has no key.
    world.ok(Method::PUT, "/settings", Some(json!({ "monthlyCapUsd": 0.0 }))).await;
    let capped = world.ok(Method::GET, "/settings", None).await;
    assert_eq!(activity(&capped, "intake")["ready"], false);
    let (status, refused) = world.send(&world.token, Method::POST, "/projects/WEB/runs", Some(json!({ "kind": "intake", "instructions": "Another one" }))).await;
    assert_eq!((status, &refused["error"]["message"]), (StatusCode::CONFLICT, &json!("The server has spent this month's budget for the model")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_activity_cannot_be_given_a_provider_without_a_key_and_falls_back_with_a_note_once_its_key_is_removed() {
    let world = world();
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({ "apiKey": ANTHROPIC_KEY, "apiUrl": address }))).await;

    // OpenAI has no key: refused, and nothing is saved.
    let (status, error) = world.send(&world.token, Method::PUT, "/settings", Some(json!({ "activityModels": [{ "activity": "triage", "provider": "openai" }] }))).await;
    assert_eq!(
        (status, &error["error"]["message"]),
        (StatusCode::BAD_REQUEST, &json!("OpenAI has no key in this organization, so no activity can use it; add its key first"))
    );
    assert_eq!(activity(&world.ok(Method::GET, "/settings", None).await, "triage")["provider"], Value::Null);

    // Nor a model the provider does not have, nor one of another provider's.
    for wrong in ["claude-sonnet-5-5", "gpt-9"] {
        let body = json!({ "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }], "activityModels": [{ "activity": "summarize", "provider": "openai", "model": wrong }] });
        let (status, error) = world.send(&world.token, Method::PUT, "/settings", Some(body)).await;
        assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_REQUEST, &json!("That is not one of the models the server can use")), "{wrong}");
    }

    // The key and the assignment in one save: the key counts.
    let saved = world
        .ok(
            Method::PUT,
            "/settings",
            Some(json!({ "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "apiUrl": format!("{address}/v1") }], "activityModels": [{ "activity": "summarize", "provider": "openai", "model": "gpt-6-luna" }] })),
        )
        .await;
    assert_eq!(activity(&saved, "summarize")["effectiveModel"], "gpt-6-luna");

    // The key is removed later: the assignment stays, the default stands in, and both say so.
    let cleared = world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openai", "clearApiKey": true }] }))).await;
    let summarize = activity(&cleared, "summarize");
    assert_eq!(
        (&summarize["provider"], &summarize["model"], &summarize["effectiveProvider"], &summarize["effectiveModel"], &summarize["fallsBack"], &summarize["ready"]),
        (&json!("openai"), &json!("gpt-6-luna"), &json!("anthropic"), &json!("claude-sonnet-5-5"), &json!(true), &json!(true))
    );
    let id = world.start(&world.token, "WEB-2", "summarize", "").await;
    assert!(world.work().await);
    let detail = world.run(&world.token, id).await;
    assert_eq!((&detail["run"]["provider"], &detail["run"]["model"]), (&json!("anthropic"), &json!("claude-sonnet-5-5")), "{:?}", texts(&detail));
    assert!(texts(&detail).contains(&"OpenAI has no key any more, so the organization's default model is used".to_string()), "{:?}", texts(&detail));
    assert_eq!(fake.requests().last().unwrap()["key"], ANTHROPIC_KEY);

    // An OpenRouter model for an activity is checked against its catalog, fetched for the save.
    let url = format!("{address}/api/v1");
    let body = |model: &str| {
        json!({ "providers": [{ "id": "openrouter", "apiKey": OPENROUTER_KEY, "apiUrl": url }], "activityModels": [{ "activity": "custom", "provider": "openrouter", "model": model }] })
    };
    let (status, error) = world.send(&world.token, Method::PUT, "/settings", Some(body("vendor/missing"))).await;
    assert_eq!((status, &error["error"]["message"]), (StatusCode::BAD_REQUEST, &json!("That is not one of the models the server can use")));
    let saved = world.ok(Method::PUT, "/settings", Some(body("openai/gpt-6-luna"))).await;
    assert_eq!((&activity(&saved, "custom")["effectiveProvider"], &activity(&saved, "custom")["effectiveModel"]), (&json!("openrouter"), &json!("openai/gpt-6-luna")));
    assert_eq!(fake.catalog_requests().len(), 1, "the second save took the catalog kept");

    // Only an owner sets them.
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    let (status, _) = world.send(&member, Method::PUT, "/settings", Some(json!({ "activityModels": [{ "activity": "custom", "provider": null }] }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn refreshing_prices_says_whether_they_were_fetched_throttled_unreachable_or_being_fetched_by_another_reader() {
    let world = world();
    let (fake, address) = fake_model().await;
    let member = user(&world.app, FIRST_ORG, "Maria Member", "maria@example.com", OrgRole::Member);
    world.ok(Method::PUT, "/settings", Some(json!({ "providers": [{ "id": "openrouter", "apiUrl": format!("{address}/api/v1") }] }))).await;
    let refresh = |token: String| {
        let world = &world;
        async move {
            let (status, answer) = world.send(&token, Method::POST, "/providers/openrouter/models/refresh", None).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            answer
        }
    };

    let fetched = refresh(member.clone()).await;
    assert_eq!((&fetched["outcome"], fetched["models"].as_array().map(Vec::len)), (&json!("fetched"), Some(2)));

    // Again within the minute: OpenRouter is not asked, and the person is told why.
    let throttled = refresh(member.clone()).await;
    assert_eq!((&throttled["outcome"], &throttled["models"]), (&json!("throttled"), &fetched["models"]));
    assert_eq!(fake.catalog_requests().len(), 1);

    // OpenRouter is down: the one kept is served (200), and the person is told it could not be had.
    fake.catalog_down.store(true, Ordering::SeqCst);
    openrouter::allow_refresh(&world.app);
    let unreachable = refresh(member.clone()).await;
    assert_eq!((&unreachable["outcome"], &unreachable["models"]), (&json!("unreachable"), &fetched["models"]));
    assert_eq!(fake.catalog_requests().len(), 2, "it was asked");

    // Again within the minute (TEAM-95): OpenRouter is not asked, and the person is told again
    // that the catalog could not be fetched, not that the prices were refreshed a moment ago.
    let again = refresh(member.clone()).await;
    assert_eq!((&again["outcome"], &again["models"]), (&json!("unreachable"), &fetched["models"]));
    assert_eq!(fake.catalog_requests().len(), 2, "not asked again within the minute");

    // Once a fetch succeeds, asking again within the minute is "throttled" again.
    fake.catalog_down.store(false, Ordering::SeqCst);
    openrouter::allow_refresh(&world.app);
    assert_eq!(refresh(member.clone()).await["outcome"], json!("fetched"));
    assert_eq!(refresh(member.clone()).await["outcome"], json!("throttled"));
    assert_eq!(fake.catalog_requests().len(), 3);

    // While one reader fetches it, another is served the one kept and told so.
    fake.catalog_down.store(false, Ordering::SeqCst);
    fake.catalog_delay_ms.store(1500, Ordering::SeqCst);
    openrouter::allow_refresh(&world.app);
    let (first, second) = tokio::join!(refresh(world.token.clone()), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        refresh(member.clone()).await
    });
    assert_eq!((&first["outcome"], &second["outcome"]), (&json!("fetched"), &json!("busy")));
    assert_eq!(fake.catalog_requests().len(), 4, "fetched once");

    // A provider without a catalog lists its own models.
    let (status, zai) = world.send(&member, Method::POST, "/providers/zai/models/refresh", None).await;
    assert_eq!((status, &zai["outcome"], zai["models"].as_array().map(Vec::len)), (StatusCode::OK, &json!("listed"), Some(3)));
}

const SNAPSHOT_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const SOURCE: &str = "fn private_login_implementation() {}";
struct SourceHost;

impl Module for SourceHost {
    fn meta(&self) -> hub_app::ModuleMeta {
        hub_app::ModuleMeta { id: "code-host", name: "Code host", description: "", version: "1", depends_on: &[], default_enabled: true }
    }

    fn repository_reachable(&self, _db: &rusqlite::Connection, _project: Id, repo: &str) -> Option<hub_app::ApiResult<bool>> {
        Some(Ok(repo == "acme/shop"))
    }

    fn repository_source_paths(
        &self, _app: &App, _user: &AuthUser, _project: Id, _repo: &str, _branch: &str,
    ) -> hub_app::ApiResult<Option<(String, Vec<String>)>> {
        Ok(Some((SNAPSHOT_SHA.to_string(), vec!["src/login.rs".to_string(), "src/cart.rs".to_string()])))
    }

    fn repository_snapshot(
        &self, _app: &App, user: &AuthUser, _project: Id, repo: &str, branch: &str, paths: &[String],
    ) -> hub_app::ApiResult<Option<hub_app::module::RepositorySnapshot>> {
        assert_eq!(user.email, "admin@example.com");
        assert_eq!(repo, "acme/shop");
        assert_eq!(paths, ["src/login.rs"]);
        Ok((branch == "main").then(|| (SNAPSHOT_SHA.to_string(), vec![(paths[0].clone(), SOURCE.to_string())])))
    }
}

fn verification() -> Value {
    json!({"repo":"acme/shop","branch":"main","paths":["src/login.rs"],"shareWithModel":true})
}

#[tokio::test(flavor = "multi_thread")]
async fn verified_drafts_require_manual_approval_even_for_trusted_field_changes() {
    let world = world_with("http://localhost", vec![Arc::new(SourceHost)]);
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({"apiKey":ANTHROPIC_KEY,"apiUrl":address}))).await;
    world.ok(Method::PUT, "/projects/WEB/trust", Some(json!({"kinds":["update_fields"]}))).await;

    let search = json!({"issueKey":"WEB-1","repo":"acme/shop","branch":"main","query":"fix"});
    let found = world.ok(Method::POST, "/projects/WEB/source-paths", Some(search)).await;
    assert_eq!(found, json!({"sha":SNAPSHOT_SHA,"paths":["src/login.rs"]}));
    assert!(fake.requests().is_empty());

    for (path, kind) in [("/issues/WEB-1/runs","refine"), ("/projects/WEB/runs","intake")] {
        fake.requests.lock().unwrap().clear();
        let mut check = verification();
        check["expectedSha"] = found["sha"].clone();
        let body = json!({"kind":kind,"instructions":"[verify-code] Login fails on Safari","verification":check});
        let run = world.ok(Method::POST, path, Some(body)).await;
        assert!(world.work().await);
        let detail = world.run(&world.token, run["id"].as_i64().unwrap()).await;
        assert_eq!(detail["run"]["state"],"waiting","{detail}");
        assert_eq!(detail["proposals"][0]["state"],"pending");
        assert!(detail["proposals"][0]["payload"]["reviewedCommit"].is_null());
        assert!(!detail.to_string().contains(SOURCE));
        let snapshot = detail["events"].as_array().unwrap().iter().find_map(|e|e["data"].get("snapshot")).unwrap();
        assert_eq!(snapshot["sha"], SNAPSHOT_SHA);
        assert_eq!(snapshot["paths"], json!(["src/login.rs"]));
        let sent = fake.requests()[0].to_string();
        for marker in [SOURCE, SNAPSHOT_SHA, "candidates", "reviewedCommit"] {
            assert!(sent.contains(marker), "missing {marker}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn verification_never_silently_continues_without_access_or_commit_confirmation() {
    let world = world_with("http://localhost", vec![Arc::new(SourceHost)]);
    let (fake, address) = fake_model().await;
    world.ok(Method::PUT, "/settings", Some(json!({"apiKey":ANTHROPIC_KEY,"apiUrl":address}))).await;
    let path = "/issues/WEB-1/runs";
    for (key, value, status) in [
        ("shareWithModel", json!(false), StatusCode::BAD_REQUEST),
        ("paths", json!(["../x"]), StatusCode::BAD_REQUEST),
        ("paths", json!([]), StatusCode::BAD_REQUEST),
        ("repo", json!("other/shop"), StatusCode::CONFLICT),
    ] {
        let mut check = verification();
        check[key] = value;
        let body = json!({"kind":"refine","verification":check});
        assert_eq!(world.send(&world.token,Method::POST,path,Some(body)).await.0,status);
    }
    let mut stale = verification();
    stale["expectedSha"] = json!("f".repeat(40));
    let run = world.ok(Method::POST, path, Some(json!({"kind":"refine","verification":stale}))).await;
    assert!(world.work().await);
    let detail = world.run(&world.token,run["id"].as_i64().unwrap()).await;
    assert_eq!(detail["run"]["state"],"failed","{detail}");
    assert!(fake.requests().is_empty());

    for branch in ["missing","main"] {
        let mut check = verification();
        check["branch"] = json!(branch);
        let run = world.ok(Method::POST, path, Some(json!({"kind":"refine","verification":check}))).await;
        assert!(world.work().await);
        let detail = world.run(&world.token,run["id"].as_i64().unwrap()).await;
        assert_eq!(detail["run"]["state"],"failed","{detail}");
        assert_eq!(detail["proposals"],json!([]));
        assert_eq!(fake.requests().is_empty(), branch=="missing");
    }
}
