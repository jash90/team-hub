//! The OpenAI Chat Completions API, which OpenAI and many other providers speak:
//! https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create
//!
//! OpenRouter and Z.AI speak it, and it has all the runs need: function tools, `tool_calls` in the
//! answer, one `tool` message for each call, `finish_reason` and `usage`. OpenAI itself is spoken
//! to through its Responses API ([`super::responses`], TEAM-114): on Chat Completions it refuses
//! function tools for its reasoning models. How it maps:
//!
//! - the run's instructions are the first message, in the dialect's role (`system`, or
//!   `developer` for a provider that wants OpenAI's newer role);
//! - a tool is `{ type: "function", function: { name, description, parameters } }`, with the
//!   same JSON Schema the Anthropic API takes as `input_schema`;
//! - the model's calls come as `message.tool_calls`, their arguments as a JSON string;
//! - each answer to a call is a `tool` message with its `tool_call_id`, right after the model's
//!   message, before anything else; an answer that is an error starts with `Error: `, as the
//!   API has no flag for it; a note from the server after them is a `user` message;
//! - `finish_reason` `stop` ends the turn, `tool_calls` asks for the tools, `length` (and Z.AI's
//!   `model_context_window_exceeded` and `network_error`) means the answer was cut off,
//!   `content_filter` (Z.AI's `sensitive`, or a `message.refusal`) that the model declined;
//! - `usage.prompt_tokens` and `usage.completion_tokens` are what the run is billed for; the
//!   former includes the tokens read from the prompt cache and written to it
//!   (`usage.prompt_tokens_details.cached_tokens`, `….cache_write_tokens`), which have prices of
//!   their own, the latter the tokens the model reasoned with;
//! - OpenRouter also says what the request cost (`usage.cost`), which is what the run is
//!   charged rather than a price list's estimate;
//! - Z.AI's models reason before they answer and return that reasoning as
//!   `message.reasoning_content`, which goes back with the answer, unchanged, where the dialect
//!   says so (https://docs.z.ai/guides/capabilities/thinking-mode, "Preserved thinking"); it is
//!   never shown on the run.

use hub_app::ApiError;
use serde_json::{json, Value};

use super::{ChatDialect, Message, Model, Reply, ReplyPart, Stop, UserPart};

/// A reasoning model spends part of `max_completion_tokens` on reasoning it does not show
/// (https://developers.openai.com/api/docs/guides/reasoning): a model that reasons gets as much
/// again on top of what the answer itself may be, so that a long proposal is not cut off.
pub(super) fn completion_tokens(model: &Model, max_tokens: i64) -> i64 {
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

fn push_messages(dialect: &ChatDialect, out: &mut Vec<Value>, message: &Message) {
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
        Message::Assistant(reply) => {
            let mut echo = reply.echo.clone();

            if !dialect.reasoning_content {
                if let Some(fields) = echo.as_object_mut() {
                    fields.remove("reasoning_content");
                }
            }

            out.push(echo);
        }
    }
}

/// The request for one step of a run. `tools` are `{ name, description, input_schema }`.
pub fn body(dialect: &ChatDialect, model: &Model, system: &str, tools: &[Value], messages: &[Message], max_tokens: i64) -> Value {
    let mut out = vec![json!({ "role": dialect.system_role, "content": system })];

    for message in messages {
        push_messages(dialect, &mut out, message);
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

/// What OpenRouter says a request cost, in US dollars (its credits are dollars), always sent on a
/// whole answer (https://openrouter.ai/docs/api_reference/overview, "Usage Object Fields"; the
/// `usage: { include: true }` flag is deprecated and has no effect). With the organization's own
/// key at the upstream provider (BYOK, `is_byok`), `cost` is only OpenRouter's fee and the
/// provider's own charge is `cost_details.upstream_inference_cost`, so the two are added up, and
/// without that estimate the cost is unknown, so the catalog's prices are used instead, and
/// without a catalog the run stops
/// (https://openrouter.ai/docs/cookbook/evaluate-and-optimize/replay-production-prompts);
/// without BYOK that field repeats what `cost` already holds
/// (https://openrouter.ai/docs/guides/features/broadcast/otel-collector,
/// https://openrouter.ai/docs/cookbook/administration/usage-accounting). Anything that is not a
/// finite amount of at least zero is no answer.
fn reported_cost(usage: &Value) -> Option<f64> {
    let amount = |value: &Value| value.as_f64().filter(|amount| amount.is_finite() && *amount >= 0.0);
    let cost = amount(&usage["cost"])?;

    if usage["is_byok"].as_bool() == Some(true) {
        return Some(cost + amount(&usage["cost_details"]["upstream_inference_cost"])?);
    }

    Some(cost)
}

/// The answer in the provider-neutral shape. It goes back as an assistant message with its text,
/// its calls and its reasoning (which [`body`] leaves out for a dialect that takes none back), and
/// nothing else of what the API returns about it.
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
        // Z.AI also stops when the context window is full, and when its own connection breaks off
        // the answer: either way what came is not all of it.
        "length" | "model_context_window_exceeded" | "network_error" => Stop::MaxTokens,
        "content_filter" | "sensitive" => Stop::Refusal,
        _ => Stop::Other,
    };
    // An assistant message needs its text or its calls; one with neither goes back empty.
    let mut echo = json!({ "role": "assistant", "content": text.or(calls.is_empty().then_some("")) });

    if !calls.is_empty() {
        echo["tool_calls"] = Value::Array(calls);
    }

    if let Some(reasoning) = message["reasoning_content"].as_str().filter(|reasoning| !reasoning.is_empty()) {
        echo["reasoning_content"] = json!(reasoning);
    }

    Reply {
        parts,
        stop,
        input_tokens: value["usage"]["prompt_tokens"].as_i64().unwrap_or(0),
        cached_tokens: value["usage"]["prompt_tokens_details"]["cached_tokens"].as_i64().unwrap_or(0),
        cache_write_tokens: value["usage"]["prompt_tokens_details"]["cache_write_tokens"].as_i64().unwrap_or(0),
        output_tokens: value["usage"]["completion_tokens"].as_i64().unwrap_or(0),
        reported_cost: reported_cost(&value["usage"]),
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

/// Z.AI's own codes of a 429 that asking again within a run will not change
/// (https://docs.z.ai/api-reference/api-code): 1113, no balance left; and the limits of its plans,
/// which reset hours or days later, an expired plan, a model the plan lacks, or a key for another
/// kind of plan (1308–1321). Its rate limit (1302) and overload (1305) are waited out. The code
/// comes as a string or a number; no other provider sends these.
const ZAI_NO_CREDIT: i64 = 1113;
const ZAI_PLAN_LIMITS: std::ops::RangeInclusive<i64> = 1308..=1321;

fn zai_code(error: &Value) -> Option<i64> {
    match &error["code"] {
        Value::String(code) => code.parse().ok(),
        code => code.as_i64(),
    }
}

/// The answers that are final at once: a rejected key (told without the key), and a 429 that
/// says the account has no credit left, or (Z.AI) that it has reached a limit of its plan, which
/// will not go away by asking again.
pub fn final_error(status: u16, value: &Value) -> Option<ApiError> {
    let error = &value["error"];
    let message = without_keys(error["message"].as_str().unwrap_or("no details"));
    let code = zai_code(error);
    let out_of_credit = [&error["code"], &error["type"]].iter().any(|field| field.as_str() == Some("insufficient_quota")) || code == Some(ZAI_NO_CREDIT);
    let plan_limit = code.is_some_and(|code| ZAI_PLAN_LIMITS.contains(&code));

    match status {
        401 | 403 => Some(ApiError::upstream(format!("The model provider rejected the API key ({message})"))),
        429 if out_of_credit => Some(ApiError::upstream(format!("The model provider says the account has no credit left ({message})"))),
        429 if plan_limit => Some(ApiError::upstream(format!("The model provider says the account has reached a limit of its plan ({message})"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{max_output_tokens, tools};
    use hub_app::services::limits::RunLimits;
    use crate::providers::{provider, AgentProvider};
    use crate::types::AgentRunKind;

    /// A dialect with OpenAI's newer role, cap field and effort, as a provider of Chat Completions
    /// may take them; OpenAI itself is spoken to through its Responses API (TEAM-114).
    pub(super) static DEVELOPER: ChatDialect =
        ChatDialect { system_role: "developer", max_tokens_field: "max_completion_tokens", reasoning_effort: true, attribution: false, reasoning_content: false };

    fn openai() -> (&'static ChatDialect, Model, Model) {
        let openai = provider(AgentProvider::OpenAi);

        (&DEVELOPER, Model::from(openai.model("gpt-6.2-sol").expect("a model")), Model::from(openai.model("gpt-6-luna").expect("a model")))
    }

    #[test]
    fn a_request_carries_the_tools_as_functions_and_the_effort_the_model_takes() {
        let (dialect, sol, luna) = openai();
        let body = body(dialect, &sol, "Be careful.", &tools(AgentRunKind::Triage), &[Message::user("Run kind: triage")], max_output_tokens(AgentRunKind::Triage, &RunLimits::default()));

        assert_eq!(body["messages"], json!([{ "role": "developer", "content": "Be careful." }, { "role": "user", "content": "Run kind: triage" }]));
        assert_eq!((&body["model"], &body["max_completion_tokens"], &body["reasoning_effort"]), (&json!("gpt-6.2-sol"), &json!(16_000), &json!("medium")));
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "find_similar_issues");
        assert_eq!(body["tools"][0]["function"]["parameters"]["required"], json!(["text"]));
        assert!(body.get("max_tokens").is_none() && body.get("temperature").is_none() && body.get("system").is_none());

        let small = super::body(dialect, &luna, "Be careful.", &[], &[Message::user("Hi")], 8000);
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
        assert_eq!(reply.reported_cost, None, "OpenAI says nothing of the cost");

        let results = Message::User(vec![
            UserPart::ToolResult { id: "call_1".to_string(), content: "<tracker_data>{}</tracker_data>".to_string(), is_error: false },
            UserPart::ToolResult { id: "call_2".to_string(), content: "Not JSON".to_string(), is_error: true },
            UserPart::ToolResult { id: "call_3".to_string(), content: "[]".to_string(), is_error: false },
            UserPart::Text("This is your last step.".to_string()),
        ]);
        let body = body(dialect, &sol, "S", &[], &[Message::user("Go"), Message::Assistant(reply), results], 100);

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

#[cfg(test)]
mod openrouter_tests {
    use super::*;
    use crate::providers::{provider, AgentProvider, Wire};

    fn cost_of(usage: Value) -> Option<f64> {
        reply(&json!({ "choices": [{ "message": { "content": "x" }, "finish_reason": "stop" }], "usage": usage })).reported_cost
    }

    #[test]
    fn openrouters_own_cost_is_read_and_with_a_byok_key_the_upstream_charge_is_added() {
        // The answer OpenRouter documents: without BYOK, the upstream cost repeats `cost`.
        let plain = json!({ "prompt_tokens": 8, "completion_tokens": 10, "cost": 0.00012, "is_byok": false, "cost_details": { "upstream_inference_cost": 0.00012 } });
        assert_eq!(cost_of(plain), Some(0.00012), "not counted twice");
        // With BYOK, `cost` is OpenRouter's fee and the provider charges the rest.
        let byok = json!({ "cost": 0.00001, "is_byok": true, "cost_details": { "upstream_inference_cost": 0.0002 } });
        assert_eq!(cost_of(byok), Some(0.00021));
        assert_eq!(cost_of(json!({ "cost": 0.00001, "is_byok": true, "cost_details": { "upstream_inference_cost": 0 } })), Some(0.00001));
        // Without the provider's charge, OpenRouter's fee alone is not the cost: it is unknown.
        for unknown in [json!(null), json!("0.0002"), json!(-1)] {
            assert_eq!(cost_of(json!({ "cost": 0.00001, "is_byok": true, "cost_details": { "upstream_inference_cost": unknown } })), None, "{unknown}");
        }
        assert_eq!(cost_of(json!({ "cost": 0.00001, "is_byok": true })), None);
        assert_eq!(cost_of(json!({ "cost": 0.5 })), Some(0.5));

        for nothing in [json!({}), json!({ "cost": -1 }), json!({ "cost": "0.1" }), json!({ "cost": null })] {
            assert_eq!(cost_of(nothing.clone()), None, "{nothing}");
        }
    }

    #[test]
    fn an_openrouter_request_has_the_instructions_as_system_and_caps_the_answer_with_max_tokens() {
        let openrouter = provider(AgentProvider::OpenRouter);
        let Wire::ChatCompletions(dialect) = &openrouter.wire else { panic!("OpenRouter speaks Chat Completions") };
        let model = Model::unpriced("anthropic/claude-sonnet-5.5");
        let body = body(dialect, &model, "Be careful.", &[], &[Message::user("Hi")], 8000);

        assert_eq!(body["messages"][0], json!({ "role": "system", "content": "Be careful." }));
        assert_eq!((&body["model"], &body["max_tokens"]), (&json!("anthropic/claude-sonnet-5.5"), &json!(8000)));
        assert!(body.get("max_completion_tokens").is_none() && body.get("reasoning_effort").is_none());
    }
}

#[cfg(test)]
mod zai_tests {
    use super::*;
    use crate::providers::{provider, AgentProvider, Wire};

    fn dialect(id: AgentProvider) -> &'static ChatDialect {
        let Wire::ChatCompletions(dialect) = &provider(id).wire else { panic!("speaks Chat Completions") };

        dialect
    }

    fn glm() -> Model {
        Model::from(provider(AgentProvider::Zai).model("glm-5.4").expect("Z.AI's default model"))
    }

    #[test]
    fn a_zai_request_has_system_instructions_max_tokens_and_an_effort_glm_takes() {
        let body = body(dialect(AgentProvider::Zai), &glm(), "Be careful.", &[], &[Message::user("Hi")], 8000);

        assert_eq!(body["messages"][0], json!({ "role": "system", "content": "Be careful." }));
        assert_eq!((&body["model"], &body["reasoning_effort"]), (&json!("glm-5.4"), &json!("high")));
        assert_eq!(body["max_tokens"], 16_000, "GLM always reasons, and its reasoning counts against the cap");
        assert!(body.get("max_completion_tokens").is_none() && body.get("thinking").is_none());
    }

    #[test]
    fn zais_reasoning_goes_back_unchanged_with_its_tool_calls_and_never_to_another_provider() {
        let answer = json!({
            "choices": [{
                "message": {
                    "role": "assistant", "content": "", "reasoning_content": "The user wants Safari fixed; search first.",
                    "tool_calls": [{ "id": "call_9", "type": "function", "function": { "name": "search_issues", "arguments": "{\"query\":\"safari\"}" } }],
                },
                "finish_reason": "tool_calls",
            }],
            "usage": { "prompt_tokens": 1200, "completion_tokens": 300, "prompt_tokens_details": { "cached_tokens": 800 } },
        });
        let reply = reply(&answer);

        assert_eq!(reply.parts, [ReplyPart::ToolCall { id: "call_9".to_string(), name: "search_issues".to_string(), input: Some(json!({ "query": "safari" })) }], "the reasoning is no part of the run");
        assert_eq!((reply.input_tokens, reply.cached_tokens, reply.cache_write_tokens, reply.output_tokens), (1200, 800, 0, 300));
        assert_eq!(reply.reported_cost, None);

        let conversation = [Message::user("Go"), Message::Assistant(reply)];
        let zai = body(dialect(AgentProvider::Zai), &glm(), "S", &[], &conversation, 100);
        assert_eq!(
            zai["messages"][2],
            json!({ "role": "assistant", "content": null, "reasoning_content": "The user wants Safari fixed; search first.", "tool_calls": answer["choices"][0]["message"]["tool_calls"] })
        );

        let openai = body(&super::tests::DEVELOPER, &glm(), "S", &[], &conversation, 100);
        assert!(openai["messages"][2].get("reasoning_content").is_none(), "{}", openai["messages"][2]);
        let openrouter = body(dialect(AgentProvider::OpenRouter), &glm(), "S", &[], &conversation, 100);
        assert!(openrouter["messages"][2].get("reasoning_content").is_none());
    }

    #[test]
    fn zais_codes_for_no_balance_and_plan_limits_are_final_and_its_rate_limit_is_not() {
        let said = |status: u16, code: Value| final_error(status, &json!({ "error": { "code": code, "message": "Z.AI says so" } })).map(|error| error.message);

        for code in [json!("1113"), json!(1113)] {
            assert_eq!(said(429, code).as_deref(), Some("The model provider says the account has no credit left (Z.AI says so)"));
        }
        for code in [json!("1308"), json!("1310"), json!(1316), json!("1321")] {
            assert_eq!(said(429, code.clone()).as_deref(), Some("The model provider says the account has reached a limit of its plan (Z.AI says so)"), "{code}");
        }
        for code in [json!("1302"), json!("1305"), json!(429), json!("1322"), json!("rate_limit_exceeded")] {
            assert_eq!(said(429, code.clone()), None, "{code} is waited out");
        }
        assert_eq!(said(401, json!("1000")).as_deref(), Some("The model provider rejected the API key (Z.AI says so)"));
        assert_eq!(said(500, json!("1113")), None, "only a 429 says so");

        let stop = reply(&json!({ "choices": [{ "message": { "content": "" }, "finish_reason": "sensitive" }] })).stop;
        assert_eq!(stop, Stop::Refusal, "Z.AI's word for content it would not write");

        // A full context window or a broken connection cuts the answer off; neither ends the turn.
        for reason in ["model_context_window_exceeded", "network_error"] {
            let stop = reply(&json!({ "choices": [{ "message": { "content": "Half an answ" }, "finish_reason": reason }] })).stop;
            assert_eq!(stop, Stop::MaxTokens, "{reason}");
        }
    }
}
