//! The model providers the server's own runs can use, and the one conversation the worker holds
//! with whichever of them an organization chose.
//!
//! A provider is data ([`ProviderInfo`]): its id, its default address, where the organization
//! keeps its key and settings, its models with their prices, and the wire format it speaks
//! ([`Wire`]). The worker speaks provider-neutral [`Message`]s and gets a neutral [`Reply`]
//! back; [`anthropic`] and [`chat`] turn those into the provider's requests and answers. A
//! further provider that speaks Chat Completions (OpenRouter, Z.AI) is one more entry in
//! [`PROVIDERS`] with its own [`ChatDialect`]; a provider with a wire format of its own is one
//! more [`Wire`] and a module next to these two.
//!
//! Answers are asked for whole, without streaming, as the runs have always been: nothing reads
//! an answer before it is complete. Requests block on the network, so everything here runs on
//! the worker's own thread.

pub mod anthropic;
pub mod chat;

use std::sync::atomic::Ordering;
use std::time::Duration;

use hub_app::{ApiError, ApiResult};
use serde_json::Value;

use crate::model::RETRY_BASE_MS;
pub use crate::types::AgentProvider;

const ATTEMPTS: u32 = 4;
const MAX_WAIT: Duration = Duration::from_secs(30);

/// What a model costs, in US dollars per million tokens.
pub struct Prices {
    /// Input tokens neither read from the provider's prompt cache nor written to it.
    pub input: f64,
    pub cached_input: f64,
    pub cache_write: f64,
    pub output: f64,
}

/// A model the server may be told to use, with its prices.
pub struct ModelInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub prices: Prices,
    /// A prompt longer than this many tokens is billed at the second prices.
    pub long_prompt: Option<(i64, Prices)>,
    /// Whether a request the model declines may be retried by the provider on another model (Anthropic).
    pub fallbacks: bool,
    /// How hard the model thinks before it answers; empty where the request names no effort.
    pub effort: &'static str,
}

/// How a provider is spoken to.
pub enum Wire {
    /// The Anthropic Messages API, `POST {address}/v1/messages`.
    Messages,
    /// The OpenAI Chat Completions API, `POST {address}/chat/completions`, where the address
    /// ends with the API's version (`https://api.openai.com/v1`).
    ChatCompletions(ChatDialect),
}

/// Where providers that speak Chat Completions differ from each other.
pub struct ChatDialect {
    /// The role of the instructions: OpenAI's newer models take `developer`, most others `system`.
    pub system_role: &'static str,
    /// The field that caps an answer: OpenAI's `max_completion_tokens`, elsewhere often `max_tokens`.
    pub max_tokens_field: &'static str,
    /// Whether the request may name the model's `reasoning_effort`.
    pub reasoning_effort: bool,
}

/// A provider, and where an organization keeps what it needs for it.
pub struct ProviderInfo {
    pub id: AgentProvider,
    pub name: &'static str,
    pub wire: Wire,
    pub default_api_url: &'static str,
    /// The organization's secret that holds its key.
    pub key_secret: &'static str,
    /// The organization's settings: the address, and the model a run takes unless it names one.
    pub url_setting: &'static str,
    pub model_setting: &'static str,
    pub default_model: &'static str,
    pub models: &'static [ModelInfo],
}

impl ProviderInfo {
    pub fn model(&self, id: &str) -> Option<&'static ModelInfo> {
        self.models.iter().find(|model| model.id == id)
    }

    pub fn fallback_model(&self) -> &'static ModelInfo {
        self.model(self.default_model).unwrap_or(&self.models[0])
    }
}

/// Anthropic's cache reads cost a tenth of the input price and its writes a quarter more; the
/// server marks nothing for the cache, so its requests report neither.
pub static ANTHROPIC_MODELS: [ModelInfo; 4] = [
    ModelInfo {
        id: "claude-sonnet-5-5",
        name: "Claude Sonnet 5.5",
        prices: Prices { input: 2.0, cached_input: 0.2, cache_write: 2.5, output: 10.0 },
        long_prompt: None,
        fallbacks: true,
        effort: "medium",
    },
    ModelInfo {
        id: "claude-opus-5-5",
        name: "Claude Opus 5.5",
        prices: Prices { input: 4.0, cached_input: 0.4, cache_write: 5.0, output: 20.0 },
        long_prompt: None,
        fallbacks: true,
        effort: "medium",
    },
    ModelInfo {
        id: "claude-haiku-5-5",
        name: "Claude Haiku 5.5",
        prices: Prices { input: 0.1, cached_input: 0.01, cache_write: 0.125, output: 0.5 },
        long_prompt: Some((100_000, Prices { input: 0.5, cached_input: 0.05, cache_write: 0.625, output: 2.5 })),
        fallbacks: false,
        effort: "medium",
    },
    ModelInfo {
        id: "claude-fable-5-2",
        name: "Claude Fable 5.2",
        prices: Prices { input: 8.0, cached_input: 0.8, cache_write: 10.0, output: 40.0 },
        long_prompt: None,
        fallbacks: true,
        effort: "medium",
    },
];

/// OpenAI's models for this work, as of December 2026. Prices, with cached input and the
/// 30-minute cache write, and the long-prompt rule (more than 272K input tokens) from
/// https://developers.openai.com/api/docs/pricing. OpenAI caches prompts on its own
/// (https://developers.openai.com/api/docs/guides/prompt-caching), so from a run's second step
/// on most of the conversation is read from the cache. Each model takes function calling on Chat
/// Completions (https://developers.openai.com/api/docs/models/gpt-6.2-sol, …/gpt-6.2-astra,
/// …/gpt-6-luna). Sol and Astra reject the effort `none`; Luna, on Chat Completions, "supports
/// function calling only with `reasoning_effort` set to `none`".
pub static OPENAI_MODELS: [ModelInfo; 3] = [
    ModelInfo {
        id: "gpt-6.2-sol",
        name: "GPT-6.2 Sol",
        prices: Prices { input: 2.0, cached_input: 0.1, cache_write: 2.5, output: 10.0 },
        long_prompt: Some((272_000, Prices { input: 4.0, cached_input: 0.2, cache_write: 5.0, output: 15.0 })),
        fallbacks: false,
        effort: "medium",
    },
    ModelInfo {
        id: "gpt-6.2-astra",
        name: "GPT-6.2 Astra",
        prices: Prices { input: 8.0, cached_input: 0.4, cache_write: 10.0, output: 40.0 },
        long_prompt: Some((272_000, Prices { input: 16.0, cached_input: 0.8, cache_write: 20.0, output: 60.0 })),
        fallbacks: false,
        effort: "medium",
    },
    ModelInfo {
        id: "gpt-6-luna",
        name: "GPT-6 Luna",
        prices: Prices { input: 0.1, cached_input: 0.01, cache_write: 0.125, output: 0.5 },
        long_prompt: Some((272_000, Prices { input: 0.2, cached_input: 0.02, cache_write: 0.25, output: 0.75 })),
        fallbacks: false,
        effort: "none",
    },
];

/// Every provider, Anthropic first: it is the one an organization uses until an owner chooses
/// another. Anthropic keeps the secret and settings it had before there were providers.
pub static PROVIDERS: [ProviderInfo; 2] = [
    ProviderInfo {
        id: AgentProvider::Anthropic,
        name: "Anthropic",
        wire: Wire::Messages,
        default_api_url: "https://api.anthropic.com",
        key_secret: "agents.api_key",
        url_setting: "agents:api_url",
        model_setting: "agents:default_model",
        default_model: "claude-sonnet-5-5",
        models: &ANTHROPIC_MODELS,
    },
    ProviderInfo {
        id: AgentProvider::OpenAi,
        name: "OpenAI",
        // https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create
        wire: Wire::ChatCompletions(ChatDialect { system_role: "developer", max_tokens_field: "max_completion_tokens", reasoning_effort: true }),
        default_api_url: "https://api.openai.com/v1",
        key_secret: "agents.api_key.openai",
        url_setting: "agents:openai:api_url",
        model_setting: "agents:openai:default_model",
        default_model: "gpt-6.2-sol",
        models: &OPENAI_MODELS,
    },
];

pub fn provider(id: AgentProvider) -> &'static ProviderInfo {
    PROVIDERS.iter().find(|provider| provider.id == id).expect("every provider is listed")
}

/// What one request cost, from the tokens the provider says it used. Whether the prompt is a long
/// one goes by all its tokens, cached or not.
pub fn cost(model: &ModelInfo, reply: &Reply) -> f64 {
    let prices = match &model.long_prompt {
        Some((limit, prices)) if reply.input_tokens > *limit => prices,
        _ => &model.prices,
    };
    let uncached = (reply.input_tokens - reply.cached_tokens - reply.cache_write_tokens).max(0);

    (uncached as f64 * prices.input
        + reply.cached_tokens as f64 * prices.cached_input
        + reply.cache_write_tokens as f64 * prices.cache_write
        + reply.output_tokens as f64 * prices.output)
        / 1_000_000.0
}

// ---------- the conversation, the same for every provider ----------

/// What the server says in one turn: one text, or the answers to the model's tool calls,
/// perhaps followed by a note.
#[derive(Debug, Clone, PartialEq)]
pub enum UserPart {
    Text(String),
    ToolResult { id: String, content: String, is_error: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    User(Vec<UserPart>),
    /// The model's answer, sent back as the provider gave it when the conversation goes on.
    Assistant(Reply),
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Message::User(vec![UserPart::Text(text.into())])
    }
}

/// Adds a word from the server to the message the model is about to answer: to its text when it
/// is a single text, after the tool results otherwise.
pub fn note(messages: &mut [Message], text: &str) {
    if let Some(Message::User(parts)) = messages.last_mut() {
        match parts.as_mut_slice() {
            [UserPart::Text(only)] => only.push_str(&format!("\n\n{text}")),
            _ => parts.push(UserPart::Text(text.to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReplyPart {
    Text(String),
    /// `input` is None when the provider sent arguments that are not JSON.
    ToolCall { id: String, name: String, input: Option<Value> },
}

/// Why the model stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    EndTurn,
    ToolUse,
    /// The answer hit its cap and may be cut off in the middle.
    MaxTokens,
    Refusal,
    Other,
}

/// One answer of the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub parts: Vec<ReplyPart>,
    pub stop: Stop,
    /// Every token of the prompt, those below included.
    pub input_tokens: i64,
    /// Of the prompt, the tokens read from the provider's prompt cache and those written to it.
    pub cached_tokens: i64,
    pub cache_write_tokens: i64,
    pub output_tokens: i64,
    /// The answer as a message of the provider's own format, to be sent back as it is.
    pub echo: Value,
}

// ---------- the request ----------

/// Talks to one provider with one organization's key.
pub struct ModelClient {
    agent: ureq::Agent,
    url: String,
    key: String,
    timeout: Duration,
    wire: &'static Wire,
}

fn retryable(status: u16) -> bool {
    status == 429 || status == 529 || status >= 500
}

/// An answer that did not come in time is not asked for again: the model may well have
/// written it, and is paid for it, and the next attempt would take as long.
fn too_slow(timeout: Duration) -> ApiError {
    ApiError::upstream(format!("The model did not answer within {} seconds", timeout.as_secs()))
}

impl ModelClient {
    pub fn new(provider: &'static ProviderInfo, api_url: &str, key: &str, timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).build();
        let base = api_url.trim_end_matches('/');
        let url = match provider.wire {
            Wire::Messages => format!("{base}/v1/messages"),
            Wire::ChatCompletions(_) => format!("{base}/chat/completions"),
        };

        Self { agent: ureq::Agent::new_with_config(config), url, key: key.to_string(), timeout, wire: &provider.wire }
    }

    /// Asks the model for the next answer of the conversation.
    pub fn send(&self, model: &ModelInfo, system: &str, tools: &[Value], messages: &[Message], max_tokens: i64) -> ApiResult<Reply> {
        match self.wire {
            Wire::Messages => {
                let body = anthropic::body(model, system, tools, messages, max_tokens);
                let mut headers = vec![
                    ("x-api-key", self.key.clone()),
                    ("anthropic-version", anthropic::API_VERSION.to_string()),
                    ("content-type", "application/json".to_string()),
                ];

                if model.fallbacks {
                    headers.push(("anthropic-beta", anthropic::FALLBACK_BETA.to_string()));
                }

                Ok(anthropic::reply(&self.post(&headers, &body, |_, _| None)?))
            }
            Wire::ChatCompletions(dialect) => {
                let body = chat::body(dialect, model, system, tools, messages, max_tokens);
                let headers = [("authorization", format!("Bearer {}", self.key)), ("content-type", "application/json".to_string())];

                Ok(chat::reply(&self.post(&headers, &body, chat::final_error)?))
            }
        }
    }

    /// Sends one request. Overload, rate limits and server errors are retried with growing
    /// pauses (or the pause the provider asks for), unless `final_error` says such an answer
    /// will not change; anything else is the caller's to report.
    fn post(&self, headers: &[(&str, String)], body: &Value, final_error: impl Fn(u16, &Value) -> Option<ApiError>) -> ApiResult<Value> {
        let base = Duration::from_millis(RETRY_BASE_MS.load(Ordering::Relaxed));
        let mut failure = String::new();

        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tracing::warn!("the model request failed ({failure}); retrying");
            }

            let mut request = self.agent.post(&self.url);

            for (name, value) in headers {
                request = request.header(*name, value);
            }

            let mut response = match request.send_json(body) {
                Ok(response) => response,
                Err(ureq::Error::Timeout(_)) => return Err(too_slow(self.timeout)),
                Err(error) => {
                    failure = format!("unreachable: {error}");
                    std::thread::sleep(base * 2u32.pow(attempt));
                    continue;
                }
            };
            let status = response.status().as_u16();
            let wait = response.headers().get("retry-after").and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<f64>().ok());
            let text = match response.body_mut().read_to_string() {
                Ok(text) => text,
                Err(ureq::Error::Timeout(_)) => return Err(too_slow(self.timeout)),
                Err(error) if retryable(status) || (200..300).contains(&status) => {
                    failure = format!("the answer broke off: {error}");
                    std::thread::sleep(base * 2u32.pow(attempt));
                    continue;
                }
                Err(_) => String::new(),
            };
            let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);

            if let Some(error) = final_error(status, &value) {
                return Err(error);
            }

            if retryable(status) {
                failure = format!("status {status}");
                std::thread::sleep(wait.map(Duration::from_secs_f64).unwrap_or(base * 2u32.pow(attempt)).min(MAX_WAIT));
                continue;
            }

            if !(200..300).contains(&status) {
                let message = value["error"]["message"].as_str().unwrap_or("no details");

                return Err(ApiError::upstream(match status {
                    401 | 403 => format!("The model provider rejected the API key ({message})"),
                    _ => format!("The model provider answered {status}: {message}"),
                }));
            }

            return Ok(value);
        }

        Err(ApiError::upstream(format!("The model provider kept failing ({failure})")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn used(input_tokens: i64, cached_tokens: i64, cache_write_tokens: i64, output_tokens: i64) -> Reply {
        Reply { parts: Vec::new(), stop: Stop::EndTurn, input_tokens, cached_tokens, cache_write_tokens, output_tokens, echo: Value::Null }
    }

    #[test]
    fn cost_follows_the_price_list_and_a_long_prompt_costs_more_where_the_provider_says_so() {
        let anthropic = provider(AgentProvider::Anthropic);
        let openai = provider(AgentProvider::OpenAi);
        let sonnet = anthropic.model("claude-sonnet-5-5").expect("the default model");
        let haiku = anthropic.model("claude-haiku-5-5").expect("the small model");
        let sol = openai.model("gpt-6.2-sol").expect("OpenAI's default model");

        assert_eq!(cost(sonnet, &used(1_000_000, 0, 0, 100_000)), 3.0);
        assert_eq!(cost(haiku, &used(100_000, 0, 0, 10_000)), 0.015);
        assert_eq!(cost(haiku, &used(200_000, 0, 0, 10_000)), 0.125);
        assert_eq!(cost(sol, &used(1_000_000, 0, 0, 100_000)), 5.5, "past 272K input tokens: twice the input price, 1.5 times the output price");
        assert_eq!(cost(sol, &used(100_000, 0, 0, 100_000)), 1.2);
        assert_eq!(cost(sol, &used(272_000, 0, 0, 0)), 0.544, "272K tokens are not yet a long prompt");
        assert_eq!(cost(sol, &used(272_001, 0, 0, 0)), 1.088004);
        assert!(anthropic.model("gpt-4").is_none() && anthropic.model("gpt-6.2-sol").is_none());
        assert!(openai.model("claude-sonnet-5-5").is_none(), "each provider has its own models");
        assert_eq!((anthropic.fallback_model().id, openai.fallback_model().id), ("claude-sonnet-5-5", "gpt-6.2-sol"));
    }

    #[test]
    fn tokens_read_from_the_prompt_cache_cost_less_and_tokens_written_to_it_more() {
        let openai = provider(AgentProvider::OpenAi);
        let sol = openai.model("gpt-6.2-sol").expect("OpenAI's default model");
        let astra = openai.model("gpt-6.2-astra").expect("a model");

        // 100K prompt tokens: 80K read from the cache at $0.10, 10K written at $2.50, 10K at $2.
        assert_eq!(cost(sol, &used(100_000, 80_000, 10_000, 0)), 0.053);
        assert_eq!(cost(astra, &used(100_000, 80_000, 0, 0)), 0.192);
        // Past 272K by all the prompt's tokens, cached ones too, at the long prices: $0.20 cached.
        assert_eq!(cost(sol, &used(300_000, 250_000, 0, 0)), 0.25);
    }

    #[test]
    fn each_provider_keeps_its_key_and_settings_apart_and_anthropic_keeps_the_old_names() {
        let anthropic = provider(AgentProvider::Anthropic);
        let openai = provider(AgentProvider::OpenAi);

        assert_eq!((anthropic.key_secret, anthropic.url_setting, anthropic.model_setting), ("agents.api_key", "agents:api_url", "agents:default_model"));
        assert_ne!(openai.key_secret, anthropic.key_secret);
        assert_ne!(openai.url_setting, anthropic.url_setting);
        assert_ne!(openai.model_setting, anthropic.model_setting);
        // The audit log's snapshot of the area `agents` sees them: `agents.` secrets, `agents:` settings.
        assert!(openai.key_secret.starts_with("agents.") && openai.url_setting.starts_with("agents:") && openai.model_setting.starts_with("agents:"));
        assert_eq!(PROVIDERS[0].id, AgentProvider::Anthropic, "the default comes first");
    }

    #[test]
    fn a_note_joins_a_lone_text_and_follows_tool_results() {
        let mut messages = vec![Message::user("Run kind: refine")];
        note(&mut messages, "Last step.");
        assert_eq!(messages[0], Message::user("Run kind: refine\n\nLast step."));

        let result = UserPart::ToolResult { id: "toolu_1".to_string(), content: "ok".to_string(), is_error: false };
        let mut messages = vec![Message::User(vec![result.clone()])];
        note(&mut messages, "Last step.");
        assert_eq!(messages[0], Message::User(vec![result, UserPart::Text("Last step.".to_string())]));
    }

    #[test]
    fn an_answer_that_does_not_come_in_time_is_not_asked_for_again() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("an address"));
        let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = accepted.clone();

        // Takes every request and never answers it.
        std::thread::spawn(move || {
            let mut open = Vec::new();

            for stream in listener.incoming().flatten() {
                counted.fetch_add(1, Ordering::SeqCst);
                open.push(stream);
            }
        });

        for provider in &PROVIDERS {
            let before = accepted.load(Ordering::SeqCst);
            let client = ModelClient::new(provider, &address, "sk-test", Duration::from_secs(1));
            let error = client.send(provider.fallback_model(), "system", &[], &[Message::user("hello")], 100).err().expect("no answer");

            assert_eq!(error.message, "The model did not answer within 1 seconds");
            assert_eq!(accepted.load(Ordering::SeqCst), before + 1, "{}", provider.name);
        }
    }
}
