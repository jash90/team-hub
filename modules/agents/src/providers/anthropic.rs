//! The Anthropic Messages API: the request for one step of a run, and its answer in the
//! provider-neutral shape. The requests are the ones the server sent before there were other
//! providers, byte for byte (`tests/providers.rs` holds them to the golden files).

use serde_json::{json, Value};

use super::{Message, Model, Reply, ReplyPart, Stop, UserPart};

pub const API_VERSION: &str = "2026-10-21";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

fn message(message: &Message) -> Value {
    match message {
        Message::User(parts) => match parts.as_slice() {
            [UserPart::Text(text)] => json!({ "role": "user", "content": text }),
            parts => {
                let blocks: Vec<Value> = parts
                    .iter()
                    .map(|part| match part {
                        UserPart::Text(text) => json!({ "type": "text", "text": text }),
                        UserPart::ToolResult { id, content, is_error } => {
                            json!({ "type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error })
                        }
                    })
                    .collect();

                json!({ "role": "user", "content": blocks })
            }
        },
        Message::Assistant(reply) => reply.echo.clone(),
    }
}

/// The request for one step of a run. `tools` are `{ name, description, input_schema }`, as
/// this API takes them.
pub fn body(model: &Model, system: &str, tools: &[Value], messages: &[Message], max_tokens: i64) -> Value {
    let messages: Vec<Value> = messages.iter().map(message).collect();
    let mut body = json!({
        "model": model.id,
        "max_tokens": max_tokens,
        "system": system,
        "messages": messages,
        "output_config": { "effort": model.effort },
    });

    if !tools.is_empty() {
        body["tools"] = json!(tools);
        // Forcing a call ("any") is refused by most of the models.
        body["tool_choice"] = json!({ "type": "auto" });
    }

    // A request the model declines is retried by the provider on the model it recommends.
    if model.fallbacks {
        body["fallbacks"] = json!("default");
    }

    body
}

/// The answer, with its content blocks kept whole to be sent back: blocks the worker does not
/// read (thinking) go back too.
pub fn reply(value: &Value) -> Reply {
    let content = value["content"].as_array().cloned().unwrap_or_default();
    let parts = content
        .iter()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => Some(ReplyPart::Text(block["text"].as_str().unwrap_or_default().to_string())),
            Some("tool_use") => Some(ReplyPart::ToolCall {
                id: block["id"].as_str().unwrap_or_default().to_string(),
                name: block["name"].as_str().unwrap_or_default().to_string(),
                input: Some(block["input"].clone()),
            }),
            _ => None,
        })
        .collect();
    let stop = match value["stop_reason"].as_str().unwrap_or("") {
        "end_turn" => Stop::EndTurn,
        "tool_use" => Stop::ToolUse,
        "max_tokens" => Stop::MaxTokens,
        "refusal" => Stop::Refusal,
        _ => Stop::Other,
    };

    Reply {
        parts,
        stop,
        input_tokens: value["usage"]["input_tokens"].as_i64().unwrap_or(0),
        cached_tokens: 0,
        cache_write_tokens: 0,
        output_tokens: value["usage"]["output_tokens"].as_i64().unwrap_or(0),
        reported_cost: None,
        echo: json!({ "role": "assistant", "content": content }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{max_output_tokens, tools};
    use hub_app::services::limits::RunLimits;
    use crate::providers::{provider, AgentProvider};
    use crate::types::AgentRunKind;

    #[test]
    fn a_request_names_no_sampling_parameters_and_asks_for_fallbacks_only_where_the_model_has_them() {
        let anthropic = provider(AgentProvider::Anthropic);
        let sonnet = &Model::from(anthropic.model("claude-sonnet-5-5").expect("a model"));
        let haiku = &Model::from(anthropic.model("claude-haiku-5-5").expect("a model"));
        let body = body(sonnet, "system", &tools(AgentRunKind::Refine), &[], max_output_tokens(AgentRunKind::Refine, &RunLimits::default()));

        assert_eq!((&body["fallbacks"], &body["max_tokens"]), (&json!("default"), &json!(8000)));
        assert_eq!(body["tool_choice"], json!({ "type": "auto" }));
        assert_eq!(body["output_config"], json!({ "effort": "medium" }));
        assert!(body.get("temperature").is_none() && body.get("thinking").is_none());
        assert!(super::body(haiku, "system", &[], &[], 8000).get("fallbacks").is_none());
        assert!(super::body(haiku, "system", &[], &[], 8000).get("tools").is_none());
    }

    #[test]
    fn the_answer_goes_back_whole_and_its_tool_calls_and_stop_are_read() {
        let answer = json!({
            "content": [
                { "type": "thinking", "thinking": "…", "signature": "abc" },
                { "type": "text", "text": "Rewriting." },
                { "type": "tool_use", "id": "toolu_1", "name": "propose_comment", "input": { "body": "Hi" } },
            ],
            "stop_reason": "tool_use",
            "usage": { "input_tokens": 10, "output_tokens": 5 },
        });
        let reply = reply(&answer);

        assert_eq!(
            reply.parts,
            [
                ReplyPart::Text("Rewriting.".to_string()),
                ReplyPart::ToolCall { id: "toolu_1".to_string(), name: "propose_comment".to_string(), input: Some(json!({ "body": "Hi" })) }
            ]
        );
        assert_eq!((reply.stop, reply.input_tokens, reply.output_tokens), (Stop::ToolUse, 10, 5));
        assert_eq!(message(&Message::Assistant(reply)), json!({ "role": "assistant", "content": answer["content"] }), "thinking goes back too");
    }
}
