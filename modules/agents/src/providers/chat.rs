//! The OpenAI Chat Completions API, which OpenAI and many other providers speak:
//! https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create
//!
//! Chat Completions rather than OpenAI's newer Responses API, because the providers still to
//! come (OpenRouter, Z.AI) speak Chat Completions too, and it has all the runs need: function
//! tools, `tool_calls` in the answer, one `tool` message for each call, `finish_reason` and
//! `usage`. How it maps:
//!
//! - the run's instructions are the first message, in the dialect's role (`developer` for OpenAI);
//! - a tool is `{ type: "function", function: { name, description, parameters } }`, with the
//!   same JSON Schema the Anthropic API takes as `input_schema`;
//! - the model's calls come as `message.tool_calls`, their arguments as a JSON string;
//! - each answer to a call is a `tool` message with its `tool_call_id`, right after the model's
//!   message, before anything else; an answer that is an error starts with `Error: `, as the
//!   API has no flag for it; a note from the server after them is a `user` message;
//! - `finish_reason` `stop` ends the turn, `tool_calls` asks for the tools, `length` means the
//!   answer was cut off, `content_filter` (or a `message.refusal`) that the model declined;
//! - `usage.prompt_tokens` and `usage.completion_tokens` are what the run is billed for; the
//!   former includes the tokens read from the prompt cache and written to it
//!   (`usage.prompt_tokens_details.cached_tokens`, `….cache_write_tokens`), which have prices of
//!   their own, the latter the tokens the model reasoned with.

use hub_app::ApiError;
use serde_json::{json, Value};

use super::{ChatDialect, Message, ModelInfo, Reply, ReplyPart, Stop, UserPart};

/// A reasoning model spends part of `max_completion_tokens` on reasoning it does not show
/// (https://developers.openai.com/api/docs/guides/reasoning): a model that reasons gets as much
/// again on top of what the answer itself may be, so that a long proposal is not cut off.
fn completion_tokens(model: &ModelInfo, max_tokens: i64) -> i64 {
    if model.effort.is_empty() || model.effort == "none" {
        max_tokens
    } else {
        max_tokens * 2
    }
}

fn tool(spec: &Value) -> Value {
    json!({
        "type": "function",
        "function": { "name": spec["name"], "description": spec["description"], "parameters": spec["input_schema"] },
    })
}

fn push_messages(out: &mut Vec<Value>, message: &Message) {
    match message {
        Message::User(parts) => {
            let mut notes = Vec::new();

            for part in parts {
                match part {
                    UserPart::ToolResult { id, content, is_error } => {
                        let content = if *is_error { format!("Error: {content}") } else { content.clone() };

                        out.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
                    }
                    UserPart::Text(text) => notes.push(text.as_str()),
                }
            }

            if !notes.is_empty() {
                out.push(json!({ "role": "user", "content": notes.join("\n\n") }));
            }
        }
        Message::Assistant(reply) => out.push(reply.echo.clone()),
    }
}

/// The request for one step of a run. `tools` are `{ name, description, input_schema }`.
pub fn body(dialect: &ChatDialect, model: &ModelInfo, system: &str, tools: &[Value], messages: &[Message], max_tokens: i64) -> Value {
    let mut out = vec![json!({ "role": dialect.system_role, "content": system })];

    for message in messages {
        push_messages(&mut out, message);
    }

    let mut body = json!({ "model": model.id, "messages": out });
    body[dialect.max_tokens_field] = json!(completion_tokens(model, max_tokens));

    if dialect.reasoning_effort && !model.effort.is_empty() {
        body["reasoning_effort"] = json!(model.effort);
    }

    if !tools.is_empty() {
        body["tools"] = Value::Array(tools.iter().map(tool).collect());
        body["tool_choice"] = json!("auto");
    }

    body
}

/// The answer in the provider-neutral shape. It goes back as an assistant message with its text
/// and its calls, and nothing else of what the API returns about it.
pub fn reply(value: &Value) -> Reply {
    let choice = &value["choices"][0];
    let message = &choice["message"];
    let text = message["content"].as_str().filter(|text| !text.is_empty());
    let calls: Vec<Value> = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|call| call["type"].as_str().unwrap_or("function") == "function")
        .map(|call| json!({ "id": call["id"], "type": "function", "function": { "name": call["function"]["name"], "arguments": call["function"]["arguments"] } }))
        .collect();
    let mut parts: Vec<ReplyPart> = text.map(|text| ReplyPart::Text(text.to_string())).into_iter().collect();

    parts.extend(calls.iter().map(|call| {
        let arguments = call["function"]["arguments"].as_str().unwrap_or("");
        // No arguments at all is an empty object; anything else must be JSON.
        let input = if arguments.trim().is_empty() { Some(json!({})) } else { serde_json::from_str(arguments).ok() };

        ReplyPart::ToolCall { id: call["id"].as_str().unwrap_or_default().to_string(), name: call["function"]["name"].as_str().unwrap_or_default().to_string(), input }
    }));

    let refused = message["refusal"].as_str().is_some_and(|refusal| !refusal.is_empty());
    let stop = match choice["finish_reason"].as_str().unwrap_or("") {
        _ if refused => Stop::Refusal,
        "stop" => Stop::EndTurn,
        "tool_calls" => Stop::ToolUse,
        "length" => Stop::MaxTokens,
        "content_filter" => Stop::Refusal,
        _ => Stop::Other,
    };
    // An assistant message needs its text or its calls; one with neither goes back empty.
    let mut echo = json!({ "role": "assistant", "content": text.or(calls.is_empty().then_some("")) });

    if !calls.is_empty() {
        echo["tool_calls"] = Value::Array(calls);
    }

    Reply {
        parts,
        stop,
        input_tokens: value["usage"]["prompt_tokens"].as_i64().unwrap_or(0),
        cached_tokens: value["usage"]["prompt_tokens_details"]["cached_tokens"].as_i64().unwrap_or(0),
        cache_write_tokens: value["usage"]["prompt_tokens_details"]["cache_write_tokens"].as_i64().unwrap_or(0),
        output_tokens: value["usage"]["completion_tokens"].as_i64().unwrap_or(0),
        echo,
    }
}

/// The provider's words without anything that looks like a key: OpenAI's answer to a wrong key
/// repeats it, masked (`sk-proj-****abcd`), and the run's events are read by everyone who sees the run.
fn without_keys(message: &str) -> String {
    message
        .split(' ')
        .map(|word| if word.contains("sk-") || word.contains("**") { "…" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The answers that are final at once: a rejected key (told without the key), and a 429 that
/// says the account has no credit left, which will not go away by asking again.
pub fn final_error(status: u16, value: &Value) -> Option<ApiError> {
    let error = &value["error"];
    let message = without_keys(error["message"].as_str().unwrap_or("no details"));
    let out_of_credit = [&error["code"], &error["type"]].iter().any(|field| field.as_str() == Some("insufficient_quota"));

    match status {
        401 | 403 => Some(ApiError::upstream(format!("The model provider rejected the API key ({message})"))),
        429 if out_of_credit => Some(ApiError::upstream(format!("The model provider says the account has no credit left ({message})"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{max_output_tokens, tools};
    use crate::providers::{provider, AgentProvider, Wire};
    use crate::types::AgentRunKind;

    fn openai() -> (&'static ChatDialect, &'static ModelInfo, &'static ModelInfo) {
        let openai = provider(AgentProvider::OpenAi);
        let Wire::ChatCompletions(dialect) = &openai.wire else { panic!("OpenAI speaks Chat Completions") };

        (dialect, openai.model("gpt-6.2-sol").expect("a model"), openai.model("gpt-6-luna").expect("a model"))
    }

    #[test]
    fn a_request_carries_the_tools_as_functions_and_the_effort_the_model_takes() {
        let (dialect, sol, luna) = openai();
        let body = body(dialect, sol, "Be careful.", &tools(AgentRunKind::Triage), &[Message::user("Run kind: triage")], max_output_tokens(AgentRunKind::Triage));

        assert_eq!(body["messages"], json!([{ "role": "developer", "content": "Be careful." }, { "role": "user", "content": "Run kind: triage" }]));
        assert_eq!((&body["model"], &body["max_completion_tokens"], &body["reasoning_effort"]), (&json!("gpt-6.2-sol"), &json!(16_000), &json!("medium")));
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "find_similar_issues");
        assert_eq!(body["tools"][0]["function"]["parameters"]["required"], json!(["text"]));
        assert!(body.get("max_tokens").is_none() && body.get("temperature").is_none() && body.get("system").is_none());

        let small = super::body(dialect, luna, "Be careful.", &[], &[Message::user("Hi")], 8000);
        assert_eq!((&small["reasoning_effort"], &small["max_completion_tokens"]), (&json!("none"), &json!(8000)), "Luna calls functions only without reasoning");
        assert!(small.get("tools").is_none() && small.get("tool_choice").is_none());
    }

    #[test]
    fn tool_calls_their_results_and_a_note_after_them_become_the_messages_openai_wants() {
        let (dialect, sol, _) = openai();
        let answer = json!({
            "choices": [{
                "message": {
                    "role": "assistant", "content": null, "refusal": null, "annotations": [],
                    "tool_calls": [
                        { "id": "call_1", "type": "function", "function": { "name": "search_issues", "arguments": "{\"query\":\"safari\"}" } },
                        { "id": "call_2", "type": "function", "function": { "name": "propose_comment", "arguments": "{\"body\": \"half" } },
                        { "id": "call_3", "type": "function", "function": { "name": "list_statuses", "arguments": "" } },
                    ],
                },
                "finish_reason": "tool_calls",
            }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 30, "prompt_tokens_details": { "cached_tokens": 64, "cache_write_tokens": 16 } },
        });
        let reply = reply(&answer);

        assert_eq!(
            reply.parts,
            [
                ReplyPart::ToolCall { id: "call_1".to_string(), name: "search_issues".to_string(), input: Some(json!({ "query": "safari" })) },
                ReplyPart::ToolCall { id: "call_2".to_string(), name: "propose_comment".to_string(), input: None },
                ReplyPart::ToolCall { id: "call_3".to_string(), name: "list_statuses".to_string(), input: Some(json!({})) },
            ]
        );
        assert_eq!((reply.stop, reply.input_tokens, reply.output_tokens), (Stop::ToolUse, 120, 30));
        assert_eq!((reply.cached_tokens, reply.cache_write_tokens), (64, 16), "part of the prompt tokens, priced apart");

        let results = Message::User(vec![
            UserPart::ToolResult { id: "call_1".to_string(), content: "<tracker_data>{}</tracker_data>".to_string(), is_error: false },
            UserPart::ToolResult { id: "call_2".to_string(), content: "Not JSON".to_string(), is_error: true },
            UserPart::ToolResult { id: "call_3".to_string(), content: "[]".to_string(), is_error: false },
            UserPart::Text("This is your last step.".to_string()),
        ]);
        let body = body(dialect, sol, "S", &[], &[Message::user("Go"), Message::Assistant(reply), results], 100);

        assert_eq!(
            body["messages"].as_array().unwrap()[2..],
            [
                json!({ "role": "assistant", "content": null, "tool_calls": answer["choices"][0]["message"]["tool_calls"] }),
                json!({ "role": "tool", "tool_call_id": "call_1", "content": "<tracker_data>{}</tracker_data>" }),
                json!({ "role": "tool", "tool_call_id": "call_2", "content": "Error: Not JSON" }),
                json!({ "role": "tool", "tool_call_id": "call_3", "content": "[]" }),
                json!({ "role": "user", "content": "This is your last step." }),
            ]
        );
    }

    #[test]
    fn finish_reasons_refusals_and_a_spent_account_are_read() {
        let stop_of = |finish: &str, refusal: Value| reply(&json!({ "choices": [{ "message": { "content": "x", "refusal": refusal }, "finish_reason": finish }] })).stop;

        assert_eq!(stop_of("stop", Value::Null), Stop::EndTurn);
        assert_eq!(stop_of("length", Value::Null), Stop::MaxTokens);
        assert_eq!(stop_of("content_filter", Value::Null), Stop::Refusal);
        assert_eq!(stop_of("stop", json!("I can't help with that.")), Stop::Refusal);
        assert_eq!(stop_of("function_call", Value::Null), Stop::Other);

        let spent = json!({ "error": { "message": "You exceeded your current quota.", "type": "insufficient_quota", "code": "insufficient_quota" } });
        assert_eq!(
            final_error(429, &spent).map(|error| error.message).as_deref(),
            Some("The model provider says the account has no credit left (You exceeded your current quota.)")
        );
        assert!(final_error(429, &json!({ "error": { "message": "Slow down", "code": "rate_limit_exceeded" } })).is_none(), "a rate limit is waited out");
        assert!(final_error(500, &spent).is_none());

        let wrong = json!({ "error": { "message": "Incorrect API key provided: sk-proj-****abcd. You can find your API key at https://platform.openai.com/account/api-keys.", "code": "invalid_api_key" } });
        assert_eq!(
            final_error(401, &wrong).map(|error| error.message).as_deref(),
            Some("The model provider rejected the API key (Incorrect API key provided: … You can find your API key at https://platform.openai.com/account/api-keys.)")
        );

        // A key masked without its prefix, and one given whole, are left out too.
        for key in ["key-****wxyz.", "sk-abc123def456."] {
            let wrong = json!({ "error": { "message": format!("Incorrect API key provided: {key} Try again.") } });
            assert_eq!(final_error(401, &wrong).map(|error| error.message).as_deref(), Some("The model provider rejected the API key (Incorrect API key provided: … Try again.)"), "{key}");
        }
    }
}
