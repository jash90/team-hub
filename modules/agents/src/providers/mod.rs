//! The model providers the server's own runs can use, and the one conversation the worker holds
//! with whichever of them an organization chose.
//!
//! A provider is data ([`ProviderInfo`]): its id, its default address, where the organization
//! keeps its key and settings, its models with their prices, and the wire format it speaks
//! ([`Wire`]). The worker speaks provider-neutral [`Message`]s and gets a neutral [`Reply`]
//! back; [`anthropic`], [`responses`] and [`chat`] turn those into the provider's requests and
//! answers. OpenAI speaks its Responses API (TEAM-114: on Chat Completions it refuses function
//! tools for its reasoning models); OpenRouter and Z.AI speak Chat Completions, each with its own
//! [`ChatDialect`]; a further such provider is one more entry in [`PROVIDERS`], and a provider with
//! a wire format of its own is one more [`Wire`] and a module next to these.
//!
//! OpenRouter lists no models here: it offers hundreds, and which ones changes from week to week,
//! so [`openrouter`] fetches its catalog and the run is carried out with a [`Model`] from it.
//!
//! Answers are asked for whole, without streaming, as the runs have always been: nothing reads
//! an answer before it is complete. Requests block on the network, so everything here runs on
//! the worker's own thread.

pub mod anthropic;
pub mod chat;
pub mod openrouter;
pub mod responses;

use std::sync::atomic::Ordering;
use std::time::Duration;

use hub_app::outbound::{self, Outbound};
use hub_app::{ApiError, ApiResult};
use serde_json::Value;

use crate::model::RETRY_BASE_MS;
pub use crate::types::AgentProvider;

const ATTEMPTS: u32 = 4;
const MAX_WAIT: Duration = Duration::from_secs(30);

/// What a model costs, in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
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
    /// The most tokens the model reads at once, as the provider documents it; None where it does
    /// not. Shown in the model picker (TEAM-11), never used to cut a conversation.
    pub context_length: Option<i64>,
}

/// The model a run is carried out with: one of a provider's own list ([`ModelInfo`]), or one of
/// a catalog fetched from the provider (OpenRouter's).
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// None for a model known by its id alone ([`Model::unpriced`]): only the provider can say
    /// what a request to it cost.
    pub prices: Option<Prices>,
    pub long_prompt: Option<(i64, Prices)>,
    pub fallbacks: bool,
    pub effort: &'static str,
    /// The most tokens the model reads at once, where the provider says: its catalog
    /// (OpenRouter's) or its documentation ([`ModelInfo::context_length`]).
    pub context_length: Option<i64>,
    /// Whether the model can call tools, which every run does: a catalog keeps only such models.
    pub tools: bool,
    /// When the provider added the model, in Unix seconds, where it says (OpenRouter's catalog):
    /// for the pickers' "newest" order.
    pub created: Option<i64>,
}

impl From<&'static ModelInfo> for Model {
    fn from(info: &'static ModelInfo) -> Self {
        Self {
            id: info.id.to_string(),
            name: info.name.to_string(),
            prices: Some(info.prices),
            long_prompt: info.long_prompt,
            fallbacks: info.fallbacks,
            effort: info.effort,
            context_length: info.context_length,
            tools: true,
            created: None,
        }
    }
}

impl Model {
    /// A model known by its id alone: OpenRouter's, while its catalog cannot be had. Its prices
    /// are unknown, so what a request to it costs is what the provider reports
    /// ([`Reply::reported_cost`]), and nothing else.
    pub fn unpriced(id: &str) -> Self {
        Self { id: id.to_string(), name: id.to_string(), prices: None, long_prompt: None, fallbacks: false, effort: "", context_length: None, tools: true, created: None }
    }
}

/// How a provider is spoken to.
pub enum Wire {
    /// The Anthropic Messages API, `POST {address}/v1/messages`.
    Messages,
    /// The OpenAI Chat Completions API, `POST {address}/chat/completions`, where the address
    /// ends with the API's version (`https://openrouter.ai/api/v1`).
    ChatCompletions(ChatDialect),
    /// The OpenAI Responses API, `POST {address}/responses`, where the address ends with the
    /// API's version (`https://api.openai.com/v1`).
    Responses,
}

/// Where providers that speak Chat Completions differ from each other.
pub struct ChatDialect {
    /// The role of the instructions: OpenAI's newer models take `developer`, most others `system`.
    pub system_role: &'static str,
    /// The field that caps an answer: OpenAI's `max_completion_tokens`, elsewhere often `max_tokens`.
    pub max_tokens_field: &'static str,
    /// Whether the request may name the model's `reasoning_effort`.
    pub reasoning_effort: bool,
    /// Whether requests say which application sends them (OpenRouter's `HTTP-Referer` and `X-Title`).
    pub attribution: bool,
    /// Whether the model's reasoning (`message.reasoning_content`) goes back with its answer when
    /// the conversation goes on, unchanged: Z.AI's models keep their earlier reasoning in mind
    /// only then ("Preserved Thinking").
    pub reasoning_content: bool,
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
    /// The models listed here; empty for a provider whose models come from its catalog.
    pub models: &'static [ModelInfo],
    /// Whether the models are fetched from the provider ([`openrouter`]) rather than listed here.
    pub catalog: bool,
    /// The day the prices of the models listed here were last written down (ISO 8601), which
    /// the pickers show as the date of the prices; empty for a provider with a catalog, whose
    /// prices are as of the moment it was fetched.
    pub prices_as_of: &'static str,
}

impl ProviderInfo {
    pub fn model(&self, id: &str) -> Option<&'static ModelInfo> {
        self.models.iter().find(|model| model.id == id)
    }

    /// The provider's own default; for a provider with a catalog, by its id alone.
    pub fn fallback_model(&self) -> Model {
        match self.model(self.default_model).or(self.models.first()) {
            Some(info) => Model::from(info),
            None => Model::unpriced(self.default_model),
        }
    }
}

/// Anthropic's cache reads cost a tenth of the input price and its writes a quarter more; the
/// server marks nothing for the cache, so its requests report neither. Each of these models reads
/// 1M tokens at once (https://platform.claude.com/docs/en/build-with-claude/context-windows).
pub static ANTHROPIC_MODELS: [ModelInfo; 4] = [
    ModelInfo {
        id: "claude-sonnet-5-5",
        name: "Claude Sonnet 5.5",
        prices: Prices { input: 2.0, cached_input: 0.2, cache_write: 2.5, output: 10.0 },
        long_prompt: None,
        fallbacks: true,
        effort: "medium",
        context_length: Some(1_000_000),
    },
    ModelInfo {
        id: "claude-opus-5-5",
        name: "Claude Opus 5.5",
        prices: Prices { input: 4.0, cached_input: 0.4, cache_write: 5.0, output: 20.0 },
        long_prompt: None,
        fallbacks: true,
        effort: "medium",
        context_length: Some(1_000_000),
    },
    ModelInfo {
        id: "claude-haiku-5-5",
        name: "Claude Haiku 5.5",
        prices: Prices { input: 0.1, cached_input: 0.01, cache_write: 0.125, output: 0.5 },
        long_prompt: Some((100_000, Prices { input: 0.5, cached_input: 0.05, cache_write: 0.625, output: 2.5 })),
        fallbacks: false,
        effort: "medium",
        context_length: Some(1_000_000),
    },
    ModelInfo {
        id: "claude-fable-5-2",
        name: "Claude Fable 5.2",
        prices: Prices { input: 8.0, cached_input: 0.8, cache_write: 10.0, output: 40.0 },
        long_prompt: None,
        fallbacks: true,
        effort: "medium",
        context_length: Some(1_000_000),
    },
];

/// OpenAI's models for this work, as of December 2026. Prices, with cached input and the
/// 30-minute cache write, and the long-prompt rule (more than 272K input tokens) from
/// https://developers.openai.com/api/docs/pricing. OpenAI caches prompts on its own
/// (https://developers.openai.com/api/docs/guides/prompt-caching), so from a run's second step
/// on most of the conversation is read from the cache. Each model takes function calling on the
/// Responses API, and since December 2026 only there: Chat Completions answers "Function tools
/// with reasoning_effort are not supported" for all three, whatever the effort (TEAM-114, checked
/// against the API on 2026-12-11). All three read 1,050,000 tokens at once
/// (https://developers.openai.com/api/docs/models/gpt-6.2-sol, …/gpt-6.2-astra, …/gpt-6-luna).
/// Sol and Astra reject the effort `none` and take `low` to `xhigh`; Luna calls functions with
/// `none` too, and is kept at it, as the cheap model that answers without reasoning.
pub static OPENAI_MODELS: [ModelInfo; 3] = [
    ModelInfo {
        id: "gpt-6.2-sol",
        name: "GPT-6.2 Sol",
        prices: Prices { input: 2.0, cached_input: 0.1, cache_write: 2.5, output: 10.0 },
        long_prompt: Some((272_000, Prices { input: 4.0, cached_input: 0.2, cache_write: 5.0, output: 15.0 })),
        fallbacks: false,
        effort: "medium",
        context_length: Some(1_050_000),
    },
    ModelInfo {
        id: "gpt-6.2-astra",
        name: "GPT-6.2 Astra",
        prices: Prices { input: 8.0, cached_input: 0.4, cache_write: 10.0, output: 40.0 },
        long_prompt: Some((272_000, Prices { input: 16.0, cached_input: 0.8, cache_write: 20.0, output: 60.0 })),
        fallbacks: false,
        effort: "medium",
        context_length: Some(1_050_000),
    },
    ModelInfo {
        id: "gpt-6-luna",
        name: "GPT-6 Luna",
        prices: Prices { input: 0.1, cached_input: 0.01, cache_write: 0.125, output: 0.5 },
        long_prompt: Some((272_000, Prices { input: 0.2, cached_input: 0.02, cache_write: 0.25, output: 0.75 })),
        fallbacks: false,
        effort: "none",
        context_length: Some(1_050_000),
    },
];

/// Z.AI's GLM models for this work, as of December 2026: the three its GLM Coding Plan may call too
/// (https://docs.z.ai/devpack/faq), each with function calling and a 1M-token context
/// (https://docs.z.ai/guides/llm/glm-5.4, …/llm/glm-5.3, …/vlm/glm-5.3-flash) and at most 128K
/// tokens out (https://docs.z.ai/guides/overview/concept-param). Prices, input, cached input
/// and output, from https://docs.z.ai/guides/overview/pricing; Z.AI caches prompts on its own and
/// reports only the tokens read from the cache (`usage.prompt_tokens_details.cached_tokens`), its
/// "cached input storage" is free for now, so a write to the cache is priced as input. These
/// models always reason; `reasoning_effort` takes only `low`, `high` or `max` (the default) on
/// them (https://docs.z.ai/guides/capabilities/thinking): `high`, the middle one, as the other
/// providers' models take their middle effort.
pub static ZAI_MODELS: [ModelInfo; 3] = [
    ModelInfo {
        id: "glm-5.4",
        name: "GLM-5.4",
        prices: Prices { input: 1.4, cached_input: 0.26, cache_write: 1.4, output: 4.4 },
        long_prompt: None,
        fallbacks: false,
        effort: "high",
        context_length: Some(1_000_000),
    },
    ModelInfo {
        id: "glm-5.3",
        name: "GLM-5.3",
        prices: Prices { input: 1.4, cached_input: 0.26, cache_write: 1.4, output: 4.4 },
        long_prompt: None,
        fallbacks: false,
        effort: "high",
        context_length: Some(1_000_000),
    },
    ModelInfo {
        id: "glm-5.3-flash",
        name: "GLM-5.3-Flash",
        prices: Prices { input: 0.15, cached_input: 0.03, cache_write: 0.15, output: 0.5 },
        long_prompt: None,
        fallbacks: false,
        effort: "high",
        context_length: Some(1_000_000),
    },
];

/// Every provider, Anthropic first: it is the one an organization uses until an owner chooses
/// another. Anthropic keeps the secret and settings it had before there were providers.
pub static PROVIDERS: [ProviderInfo; 4] = [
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
        catalog: false,
        prices_as_of: "2026-12-08",
    },
    ProviderInfo {
        id: AgentProvider::OpenAi,
        name: "OpenAI",
        // https://developers.openai.com/api/reference/resources/responses/methods/create
        wire: Wire::Responses,
        default_api_url: "https://api.openai.com/v1",
        key_secret: "agents.api_key.openai",
        url_setting: "agents:openai:api_url",
        model_setting: "agents:openai:default_model",
        default_model: "gpt-6.2-sol",
        models: &OPENAI_MODELS,
        catalog: false,
        prices_as_of: "2026-12-08",
    },
    // https://openrouter.ai/docs/api_reference/overview: Chat Completions at
    // `https://openrouter.ai/api/v1/chat/completions` with a Bearer key, the instructions as a
    // `system` message and the cap as `max_tokens`. The models are its catalog's ([`openrouter`]);
    // the default is Anthropic's default as OpenRouter names it, so that an organization that
    // switches keeps the model it had.
    ProviderInfo {
        id: AgentProvider::OpenRouter,
        name: "OpenRouter",
        wire: Wire::ChatCompletions(ChatDialect { system_role: "system", max_tokens_field: "max_tokens", reasoning_effort: false, attribution: true, reasoning_content: false }),
        default_api_url: "https://openrouter.ai/api/v1",
        key_secret: "agents.api_key.openrouter",
        url_setting: "agents:openrouter:api_url",
        model_setting: "agents:openrouter:default_model",
        default_model: "anthropic/claude-sonnet-5.5",
        models: &[],
        catalog: true,
        prices_as_of: "",
    },
    // https://docs.z.ai/api-reference/introduction: `https://api.z.ai/api/paas/v4` with a Bearer
    // key; https://docs.z.ai/api-reference/llm/chat-completion: Chat Completions with `system`
    // instructions, `max_tokens`, `reasoning_effort` and function tools. Z.AI documents no list of
    // models to fetch (https://docs.z.ai/llms.txt), so they are listed here. An organization on
    // the GLM Coding Plan sets the address to `https://api.z.ai/api/coding/paas/v4`
    // (https://docs.z.ai/devpack/quick-start).
    ProviderInfo {
        id: AgentProvider::Zai,
        name: "Z.AI",
        wire: Wire::ChatCompletions(ChatDialect { system_role: "system", max_tokens_field: "max_tokens", reasoning_effort: true, attribution: false, reasoning_content: true }),
        default_api_url: "https://api.z.ai/api/paas/v4",
        key_secret: "agents.api_key.zai",
        url_setting: "agents:zai:api_url",
        model_setting: "agents:zai:default_model",
        default_model: "glm-5.4",
        models: &ZAI_MODELS,
        catalog: false,
        prices_as_of: "2026-12-10",
    },
];

pub fn provider(id: AgentProvider) -> &'static ProviderInfo {
    PROVIDERS.iter().find(|provider| provider.id == id).expect("every provider is listed")
}

/// What one request cost, from the tokens the provider says it used; None for a model without
/// prices. Whether the prompt is a long one goes by all its tokens, cached or not.
pub fn cost(model: &Model, reply: &Reply) -> Option<f64> {
    let prices = match &model.long_prompt {
        Some((limit, prices)) if reply.input_tokens > *limit => prices,
        _ => model.prices.as_ref()?,
    };
    let uncached = (reply.input_tokens - reply.cached_tokens - reply.cache_write_tokens).max(0);

    Some(
        (uncached as f64 * prices.input
            + reply.cached_tokens as f64 * prices.cached_input
            + reply.cache_write_tokens as f64 * prices.cache_write
            + reply.output_tokens as f64 * prices.output)
            / 1_000_000.0,
    )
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
    /// The model's answer, sent back as the provider gave it when the conversation goes on: its
    /// message, or (Responses) its output items.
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
    /// The answer hit its cap (or the provider broke it off) and may be cut off in the middle.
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
    /// What the request cost in US dollars, where the provider says so itself (OpenRouter's
    /// `usage.cost`); the price list is the fallback.
    pub reported_cost: Option<f64>,
    /// The answer in the provider's own format, to be sent back as it is: a message, or for the
    /// Responses API the list of its output items, reasoning included.
    pub echo: Value,
}

// ---------- the request ----------

/// What OpenRouter is told the requests come from (https://openrouter.ai/docs/app-attribution).
pub const APP_TITLE: &str = "TeamHub";

/// Talks to one provider with one organization's key.
pub struct ModelClient {
    agent: ureq::Agent,
    url: String,
    key: String,
    timeout: Duration,
    wire: &'static Wire,
    /// The instance's public address, which a provider that wants attribution is told.
    referer: Option<String>,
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
    /// Every connection, redirects included, goes only where `outbound` lets it: never to the
    /// server's own network unless the operator allows it.
    pub fn new(provider: &'static ProviderInfo, api_url: &str, key: &str, timeout: Duration, outbound: &Outbound) -> Self {
        let config = ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false);
        let base = api_url.trim_end_matches('/');
        let url = match provider.wire {
            Wire::Messages => format!("{base}/v1/messages"),
            Wire::ChatCompletions(_) => format!("{base}/chat/completions"),
            Wire::Responses => format!("{base}/responses"),
        };

        Self { agent: outbound.agent(config), url, key: key.to_string(), timeout, wire: &provider.wire, referer: None }
    }

    /// The instance's public address, for a provider that is told where requests come from.
    pub fn with_referer(mut self, referer: Option<String>) -> Self {
        self.referer = referer;
        self
    }

    /// Asks the model for the next answer of the conversation.
    pub fn send(&self, model: &Model, system: &str, tools: &[Value], messages: &[Message], max_tokens: i64) -> ApiResult<Reply> {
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
                let mut headers = vec![("authorization", format!("Bearer {}", self.key)), ("content-type", "application/json".to_string())];

                // Both optional: the address only when the instance has a public one.
                if dialect.attribution {
                    if let Some(referer) = &self.referer {
                        headers.push(("http-referer", referer.clone()));
                    }

                    headers.push(("x-title", APP_TITLE.to_string()));
                }

                Ok(chat::reply(&self.post(&headers, &body, chat::final_error)?))
            }
            Wire::Responses => {
                let body = responses::body(model, system, tools, messages, max_tokens);
                let headers = vec![("authorization", format!("Bearer {}", self.key)), ("content-type", "application/json".to_string())];

                // Its errors have the shape of Chat Completions' (`{ error: { message, type, code } }`).
                Ok(responses::reply(&self.post(&headers, &body, chat::final_error)?))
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
                    // Refused before it was sent: asking again would be refused again.
                    if let Some(refused) = outbound::refusal(&error) {
                        return Err(refused);
                    }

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
        Reply { parts: Vec::new(), stop: Stop::EndTurn, input_tokens, cached_tokens, cache_write_tokens, output_tokens, reported_cost: None, echo: Value::Null }
    }

    #[test]
    fn the_listed_models_read_as_many_tokens_as_their_providers_document() {
        let context = |provider: AgentProvider, id: &str| Model::from(super::provider(provider).model(id).expect("listed")).context_length;

        for id in ["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5", "claude-fable-5-2"] {
            assert_eq!(context(AgentProvider::Anthropic, id), Some(1_000_000), "{id}");
        }
        assert_eq!(
            [context(AgentProvider::OpenAi, "gpt-6.2-sol"), context(AgentProvider::OpenAi, "gpt-6.2-astra"), context(AgentProvider::OpenAi, "gpt-6-luna")],
            [Some(1_050_000), Some(1_050_000), Some(1_050_000)],
            "each model's page names 1,050,000"
        );
        for id in ["glm-5.4", "glm-5.3", "glm-5.3-flash"] {
            assert_eq!(context(AgentProvider::Zai, id), Some(1_000_000), "{id}");
        }
        assert_eq!(Model::unpriced("vendor/model").context_length, None);
    }

    #[test]
    fn cost_follows_the_price_list_and_a_long_prompt_costs_more_where_the_provider_says_so() {
        let anthropic = provider(AgentProvider::Anthropic);
        let openai = provider(AgentProvider::OpenAi);
        let sonnet = &Model::from(anthropic.model("claude-sonnet-5-5").expect("the default model"));
        let haiku = &Model::from(anthropic.model("claude-haiku-5-5").expect("the small model"));
        let sol = &Model::from(openai.model("gpt-6.2-sol").expect("OpenAI's default model"));

        assert_eq!(cost(sonnet, &used(1_000_000, 0, 0, 100_000)), Some(3.0));
        assert_eq!(cost(haiku, &used(100_000, 0, 0, 10_000)), Some(0.015));
        assert_eq!(cost(haiku, &used(200_000, 0, 0, 10_000)), Some(0.125));
        assert_eq!(cost(sol, &used(1_000_000, 0, 0, 100_000)), Some(5.5), "past 272K input tokens: twice the input price, 1.5 times the output price");
        assert_eq!(cost(sol, &used(100_000, 0, 0, 100_000)), Some(1.2));
        assert_eq!(cost(sol, &used(272_000, 0, 0, 0)), Some(0.544), "272K tokens are not yet a long prompt");
        assert_eq!(cost(sol, &used(272_001, 0, 0, 0)), Some(1.088004));
        assert!(anthropic.model("gpt-4").is_none() && anthropic.model("gpt-6.2-sol").is_none());
        assert!(openai.model("claude-sonnet-5-5").is_none(), "each provider has its own models");
        assert_eq!((anthropic.fallback_model().id.as_str(), openai.fallback_model().id.as_str()), ("claude-sonnet-5-5", "gpt-6.2-sol"));
        // OpenRouter's models are its catalog's; without it, its default is known by its id alone,
        // and has no price at all, not a price of zero.
        let openrouter = provider(AgentProvider::OpenRouter).fallback_model();
        assert_eq!((openrouter.id.as_str(), cost(&openrouter, &used(1_000_000, 0, 0, 100_000))), ("anthropic/claude-sonnet-5.5", None));
    }

    #[test]
    fn tokens_read_from_the_prompt_cache_cost_less_and_tokens_written_to_it_more() {
        let openai = provider(AgentProvider::OpenAi);
        let sol = &Model::from(openai.model("gpt-6.2-sol").expect("OpenAI's default model"));
        let astra = &Model::from(openai.model("gpt-6.2-astra").expect("a model"));

        // 100K prompt tokens: 80K read from the cache at $0.10, 10K written at $2.50, 10K at $2.
        assert_eq!(cost(sol, &used(100_000, 80_000, 10_000, 0)), Some(0.053));
        assert_eq!(cost(astra, &used(100_000, 80_000, 0, 0)), Some(0.192));
        // Past 272K by all the prompt's tokens, cached ones too, at the long prices: $0.20 cached.
        assert_eq!(cost(sol, &used(300_000, 250_000, 0, 0)), Some(0.25));
    }

    #[test]
    fn zais_glm_models_are_billed_at_its_prices_and_a_cache_read_costs_less() {
        let zai = provider(AgentProvider::Zai);
        let glm = &Model::from(zai.model("glm-5.4").expect("Z.AI's default model"));
        let flash = &Model::from(zai.model("glm-5.3-flash").expect("the small model"));

        assert_eq!(cost(glm, &used(1_000_000, 0, 0, 100_000)), Some(1.84), "$1.40 in, $4.40 out");
        // 100K prompt tokens: 80K read from the cache at $0.26, 20K at $1.40.
        assert_eq!(cost(glm, &used(100_000, 80_000, 0, 0)), Some(0.0488));
        assert_eq!(cost(flash, &used(1_000_000, 0, 0, 1_000_000)), Some(0.65));
        assert_eq!(zai.models.iter().map(|model| model.id).collect::<Vec<_>>(), ["glm-5.4", "glm-5.3", "glm-5.3-flash"]);
        assert!(zai.models.iter().all(|model| ["low", "high", "max"].contains(&model.effort)), "the only efforts these models take");
        assert_eq!((zai.fallback_model().id.as_str(), zai.default_api_url, zai.catalog), ("glm-5.4", "https://api.z.ai/api/paas/v4", false));
        assert!(zai.model("gpt-6.2-sol").is_none() && provider(AgentProvider::OpenAi).model("glm-5.4").is_none(), "each provider has its own models");
    }

    #[test]
    fn each_provider_keeps_its_key_and_settings_apart_and_anthropic_keeps_the_old_names() {
        let anthropic = provider(AgentProvider::Anthropic);

        assert_eq!((anthropic.key_secret, anthropic.url_setting, anthropic.model_setting), ("agents.api_key", "agents:api_url", "agents:default_model"));

        for (index, one) in PROVIDERS.iter().enumerate() {
            for other in &PROVIDERS[index + 1..] {
                assert_ne!(one.key_secret, other.key_secret);
                assert_ne!(one.url_setting, other.url_setting);
                assert_ne!(one.model_setting, other.model_setting);
            }

            // The audit log's snapshot of the area `agents` sees them: `agents.` secrets, `agents:` settings.
            assert!(one.key_secret.starts_with("agents.") && one.url_setting.starts_with("agents:") && one.model_setting.starts_with("agents:"), "{}", one.name);
        }

        assert_eq!(PROVIDERS[0].id, AgentProvider::Anthropic, "the default comes first");
        assert_eq!(provider(AgentProvider::OpenRouter).key_secret, "agents.api_key.openrouter");
        assert_eq!(provider(AgentProvider::Zai).key_secret, "agents.api_key.zai");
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
    fn a_provider_on_the_servers_own_network_is_refused_at_once_and_not_reached() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        listener.set_nonblocking(true).expect("non-blocking");
        let address = format!("http://{}", listener.local_addr().expect("an address"));

        for provider in &PROVIDERS {
            let client = ModelClient::new(provider, &address, "sk-test", Duration::from_secs(5), &Outbound::strict());
            let started = std::time::Instant::now();
            let error = client.send(&provider.fallback_model(), "system", &[], &[Message::user("hello")], 100).err().expect("refused");

            assert_eq!(error.message, hub_app::outbound::INTERNAL_ADDRESS, "{}", provider.name);
            assert!(started.elapsed() < Duration::from_secs(1), "{}: not tried again", provider.name);
            assert!(listener.accept().is_err(), "{}: nothing connected", provider.name);
        }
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
            let client = ModelClient::new(provider, &address, "sk-test", Duration::from_secs(1), &Outbound::for_tests());
            let error = client.send(&provider.fallback_model(), "system", &[], &[Message::user("hello")], 100).err().expect("no answer");

            assert_eq!(error.message, "The model did not answer within 1 seconds");
            assert_eq!(accepted.load(Ordering::SeqCst), before + 1, "{}", provider.name);
        }
    }
}
