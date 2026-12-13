//! The OpenAI Responses API, which OpenAI's models need for function tools (TEAM-114):
//! https://developers.openai.com/api/reference/resources/responses/methods/create
//!
//! On Chat Completions OpenAI refuses function tools for its reasoning models ("Function tools
//! with reasoning_effort are not supported for gpt-6.2-sol in /v1/chat/completions. To use
//! function tools, use /v1/responses"), and `reasoning_effort: none`, the way round it, is not
//! taken by Sol and Astra; every run calls tools. OpenRouter and Z.AI stay on [`super::chat`].
//! How it maps:
//!
//! - the run's instructions are `instructions` (a `developer` message, the docs say), sent with
//!   every request, as nothing is kept between them;
//! - nothing is stored at OpenAI (`store: false`): each request carries the whole conversation,
//!   the model's own output items included, as returned, so that its reasoning
//!   (`encrypted_content`) goes on after a tool call ("any reasoning items returned in model
//!   responses with tool calls must also be passed back with tool call outputs",
//!   https://developers.openai.com/api/docs/guides/function-calling);
//! - a tool is `{ type: "function", name, description, parameters, strict: false }`: flat, with the
//!   same JSON Schema the Anthropic API takes as `input_schema`, and not strict, which would need
//!   every property required and no other properties allowed;
//! - the model's calls are `function_call` output items, their arguments a JSON string, each with
//!   a `call_id`; each answer is a `function_call_output` item with that `call_id`, after the
//!   model's items, before anything else; an answer that is an error starts with `Error: `, as the
//!   API has no flag for it; a note from the server after them is a `user` message;
//! - `status` `completed` ends the turn, or asks for the tools when there are calls; `incomplete`
//!   for `max_output_tokens` means the answer was cut off, for `content_filter` (or a `refusal`
//!   content part) that the model declined;
//! - `usage.input_tokens` and `usage.output_tokens` are what the run is billed for; the former
//!   includes the tokens read from the prompt cache and written to it
//!   (`usage.input_tokens_details.cached_tokens`, `….cache_write_tokens`), which have prices of
//!   their own, the latter the tokens the model reasoned with.

use serde_json::{json, Value};

use super::chat::completion_tokens;
use super::{Message, Model, Reply, ReplyPart, Stop, UserPart};

fn tool(spec: &Value) -> Value {
    json!({ "type": "function", "name": spec["name"], "description": spec["description"], "parameters": spec["input_schema"], "strict": false })
}

fn push_items(out: &mut Vec<Value>, message: &Message) {
    match message {
        Message::User(parts) => {
            let mut notes = Vec::new();

            for part in parts {
                match part {
                    UserPart::ToolResult { id, content, is_error } => {
                        let output = if *is_error { format!("Error: {content}") } else { content.clone() };

                        out.push(json!({ "type": "function_call_output", "call_id": id, "output": output }));
                    }
                    UserPart::Text(text) => notes.push(text.as_str()),
                }
            }

            if !notes.is_empty() {
                out.push(json!({ "role": "user", "content": notes.join("\n\n") }));
            }
        }
        // The model's output items, as it returned them, its reasoning among them.
        Message::Assistant(reply) => match &reply.echo {
            Value::Array(items) => out.extend(items.iter().cloned()),
            Value::Null => {}
            other => out.push(other.clone()),
        },
    }
}

/// The request for one step of a run. `tools` are `{ name, description, input_schema }`.
pub fn body(model: &Model, system: &str, tools: &[Value], messages: &[Message], max_tokens: i64) -> Value {
    let mut input = Vec::new();

    for message in messages {
        push_items(&mut input, message);
    }

    let mut body = json!({
        "model": model.id,
        "instructions": system,
        "input": input,
        "max_output_tokens": completion_tokens(model, max_tokens),
        "store": false,
    });

    if !model.effort.is_empty() {
        body["reasoning"] = json!({ "effort": model.effort });
    }

    // A model that reasons hands its reasoning back encrypted, as nothing is stored; the docs call
    // asking for it a legacy flag the API still takes, and it costs nothing where there is none.
    if !model.effort.is_empty() && model.effort != "none" {
        body["include"] = json!(["reasoning.encrypted_content"]);
    }

    if !tools.is_empty() {
        body["tools"] = Value::Array(tools.iter().map(tool).collect());
        body["tool_choice"] = json!("auto");
    }

    body
}

/// The answer in the provider-neutral shape. Its output items go back as they came
/// ([`push_items`]); the parts are the text of its messages and its function calls.
pub fn reply(value: &Value) -> Reply {
    let output: Vec<Value> = value["output"].as_array().cloned().unwrap_or_default();
    let mut parts = Vec::new();
    let mut refused = false;
    let mut called = false;

    for item in &output {
        match item["type"].as_str().unwrap_or("") {
            "message" => {
                let mut text = String::new();

                for content in item["content"].as_array().into_iter().flatten() {
                    match content["type"].as_str().unwrap_or("") {
                        "output_text" => text.push_str(content["text"].as_str().unwrap_or("")),
                        "refusal" => refused |= content["refusal"].as_str().is_some_and(|refusal| !refusal.is_empty()),
                        _ => {}
                    }
                }

                if !text.is_empty() {
                    parts.push(ReplyPart::Text(text));
                }
            }
            "function_call" => {
                let arguments = item["arguments"].as_str().unwrap_or("");
                // No arguments at all is an empty object; anything else must be JSON.
                let input = if arguments.trim().is_empty() { Some(json!({})) } else { serde_json::from_str(arguments).ok() };

                called = true;
                parts.push(ReplyPart::ToolCall {
                    // The answer to the call names its `call_id`, not the item's own `id`.
                    id: item["call_id"].as_str().unwrap_or_default().to_string(),
                    name: item["name"].as_str().unwrap_or_default().to_string(),
                    input,
                });
            }
            _ => {}
        }
    }

    let stop = match value["status"].as_str().unwrap_or("") {
        _ if refused => Stop::Refusal,
        "completed" if called => Stop::ToolUse,
        "completed" => Stop::EndTurn,
        "incomplete" => match value["incomplete_details"]["reason"].as_str().unwrap_or("") {
            "content_filter" => Stop::Refusal,
            "max_output_tokens" => Stop::MaxTokens,
            _ => Stop::Other,
        },
        _ => Stop::Other,
    };
    let usage = &value["usage"];

    Reply {
        parts,
        stop,
        input_tokens: usage["input_tokens"].as_i64().unwrap_or(0),
        cached_tokens: usage["input_tokens_details"]["cached_tokens"].as_i64().unwrap_or(0),
        cache_write_tokens: usage["input_tokens_details"]["cache_write_tokens"].as_i64().unwrap_or(0),
        output_tokens: usage["output_tokens"].as_i64().unwrap_or(0),
        reported_cost: None,
        echo: Value::Array(output),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{max_output_tokens, tools};
    use hub_app::services::limits::RunLimits;
    use crate::providers::{provider, AgentProvider, Model};
    use crate::types::AgentRunKind;

    fn openai(id: &str) -> Model {
        Model::from(provider(AgentProvider::OpenAi).model(id).expect("an OpenAI model"))
    }

    #[test]
    fn a_request_carries_the_instructions_flat_tools_the_effort_and_stores_nothing() {
        let sol = openai("gpt-6.2-sol");
        let body = body(&sol, "You refine issues.", &tools(AgentRunKind::Refine), &[Message::user("WEB-1")], max_output_tokens(AgentRunKind::Refine, &RunLimits::default()));

        assert_eq!((&body["model"], &body["instructions"], &body["store"]), (&json!("gpt-6.2-sol"), &json!("You refine issues."), &json!(false)));
        assert_eq!(body["input"], json!([{ "role": "user", "content": "WEB-1" }]));
        assert_eq!(body["reasoning"], json!({ "effort": "medium" }));
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["max_output_tokens"], json!(max_output_tokens(AgentRunKind::Refine, &RunLimits::default()) * 2), "room for the reasoning too");
        assert_eq!(body["tool_choice"], "auto");
        let first = &body["tools"][0];
        assert_eq!((&first["type"], &first["strict"]), (&json!("function"), &json!(false)));
        assert!(first["name"].is_string() && first["parameters"].is_object() && first.get("function").is_none(), "{first}");
        assert!(body.get("messages").is_none() && body.get("reasoning_effort").is_none() && body.get("max_completion_tokens").is_none());

        // Luna calls functions without reasoning: no reasoning to hand back, and the whole cap for the answer.
        let luna = body_for("gpt-6-luna");
        assert_eq!((&luna["reasoning"], luna.get("include")), (&json!({ "effort": "none" }), None));
        assert_eq!(luna["max_output_tokens"], json!(max_output_tokens(AgentRunKind::Refine, &RunLimits::default())));
    }

    fn body_for(id: &str) -> Value {
        body(&openai(id), "s", &tools(AgentRunKind::Refine), &[Message::user("WEB-1")], max_output_tokens(AgentRunKind::Refine, &RunLimits::default()))
    }

    #[test]
    fn the_models_output_items_go_back_as_they_came_and_each_call_is_answered_by_its_call_id() {
        let answer = json!({
            "status": "completed",
            "output": [
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAA" },
                { "type": "message", "id": "msg_1", "role": "assistant", "content": [{ "type": "output_text", "text": "Reading it.", "annotations": [] }] },
                { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read_issue", "arguments": "{\"key\":\"WEB-1\"}", "status": "completed" },
                { "type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "search_issues", "arguments": "", "status": "completed" },
            ],
            "usage": { "input_tokens": 1000, "input_tokens_details": { "cached_tokens": 600, "cache_write_tokens": 100 }, "output_tokens": 200 },
        });
        let reply = reply(&answer);

        assert_eq!(reply.stop, Stop::ToolUse);
        assert_eq!(
            reply.parts,
            vec![
                ReplyPart::Text("Reading it.".to_string()),
                ReplyPart::ToolCall { id: "call_1".to_string(), name: "read_issue".to_string(), input: Some(json!({ "key": "WEB-1" })) },
                ReplyPart::ToolCall { id: "call_2".to_string(), name: "search_issues".to_string(), input: Some(json!({})) },
            ]
        );
        assert_eq!((reply.input_tokens, reply.cached_tokens, reply.cache_write_tokens, reply.output_tokens, reply.reported_cost), (1000, 600, 100, 200, None));

        let results = Message::User(vec![
            UserPart::ToolResult { id: "call_1".to_string(), content: "WEB-1: Login".to_string(), is_error: false },
            UserPart::ToolResult { id: "call_2".to_string(), content: "no query".to_string(), is_error: true },
            UserPart::Text("Two steps left.".to_string()),
        ]);
        let next = body(&openai("gpt-6.2-sol"), "s", &[], &[Message::user("WEB-1"), Message::Assistant(reply), results], 100);
        let input = next["input"].as_array().unwrap();

        assert_eq!(input.len(), 1 + 4 + 3);
        assert_eq!(&input[1..5], answer["output"].as_array().unwrap().as_slice(), "the reasoning, the text and the calls, unchanged");
        assert_eq!(input[5], json!({ "type": "function_call_output", "call_id": "call_1", "output": "WEB-1: Login" }));
        assert_eq!(input[6], json!({ "type": "function_call_output", "call_id": "call_2", "output": "Error: no query" }));
        assert_eq!(input[7], json!({ "role": "user", "content": "Two steps left." }));
        assert!(next.get("tools").is_none() && next.get("tool_choice").is_none(), "no tools, none offered");
    }

    #[test]
    fn the_end_of_a_turn_a_cut_off_answer_a_refusal_and_bad_arguments_are_read() {
        let said = |text: &str| json!({ "type": "message", "content": [{ "type": "output_text", "text": text }] });

        let done = reply(&json!({ "status": "completed", "output": [said("Done.")] }));
        assert_eq!((done.stop, done.parts), (Stop::EndTurn, vec![ReplyPart::Text("Done.".to_string())]));

        let cut = reply(&json!({ "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" }, "output": [said("Half")] }));
        assert_eq!(cut.stop, Stop::MaxTokens);

        let filtered = reply(&json!({ "status": "incomplete", "incomplete_details": { "reason": "content_filter" }, "output": [] }));
        assert_eq!(filtered.stop, Stop::Refusal);

        let refusal = reply(&json!({ "status": "completed", "output": [{ "type": "message", "content": [{ "type": "refusal", "refusal": "I can't help with that." }] }] }));
        assert_eq!((refusal.stop, refusal.parts.len()), (Stop::Refusal, 0));

        let bad = reply(&json!({ "status": "completed", "output": [{ "type": "function_call", "call_id": "call_9", "name": "read_issue", "arguments": "{not json" }] }));
        assert_eq!(bad.parts, vec![ReplyPart::ToolCall { id: "call_9".to_string(), name: "read_issue".to_string(), input: None }]);

        assert_eq!(reply(&json!({ "status": "failed", "output": [] })).stop, Stop::Other);
        assert_eq!(reply(&Value::Null).echo, json!([]));
    }
}
