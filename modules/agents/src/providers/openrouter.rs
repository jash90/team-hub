//! OpenRouter's catalog: the models a run may be carried out with, fetched from OpenRouter itself
//! (https://openrouter.ai/docs/guides/overview/models), because it offers hundreds and which ones
//! changes from week to week.
//!
//! - `GET {apiUrl}/models?supported_parameters=tools` needs no key, so nothing of the
//!   organization's goes with it. Every run calls tools, so only models that can are asked for,
//!   and the answer is checked for it again here.
//! - `pricing.prompt` and `pricing.completion` are US dollars per token, as strings; they become
//!   dollars per million tokens, as the other providers' prices are. `input_cache_read` and
//!   `input_cache_write` are read where a model has them, else the prompt price stands in.
//! - A model without a price, with one that is not a number, or with a negative one (`-1` marks
//!   routers such as `openrouter/auto`, whose price depends on the model they pick) is left out,
//!   so the monthly cap never meets a model it cannot price. Free models (`0`) stay.
//! - The catalog is kept in memory for six hours, for each instance and address. When it cannot
//!   be fetched again, the one kept is served, however old, and asked for again only five
//!   minutes later, so no caller waits on an OpenRouter that is down. So it is when none was
//!   ever fetched: for five minutes every caller is told at once that OpenRouter cannot be
//!   reached. An answer without a single usable model is a failure too: it never replaces the
//!   catalog kept. An address whose name leads to the server's own network is refused before
//!   anything is sent ([`hub_app::outbound`]); with nothing kept, callers are told that, not
//!   that OpenRouter cannot be reached, for the same five minutes.
//! - `created` (Unix seconds, https://openrouter.ai/docs/api/api-reference/models/list-all-models-and-their-properties)
//!   is kept where it is a positive number, for the pickers' "newest" order, and the time of each
//!   fetch with the catalog ([`Fetched::at`]), which the pickers show as the date of its prices.
//! - A person may have the catalog fetched again at once ([`refresh`]), for the latest prices,
//!   but each address is asked at most once a minute that way: anyone in an organization may ask.
//!   It says how it went ([`Refreshed`], TEAM-12), so that the person is told why the prices did not
//!   change: asked too soon, another reader fetching it, or OpenRouter not answering. Asked again
//!   within that minute after OpenRouter did not answer, it says so again, not that it was asked
//!   too soon (TEAM-95): the person is told the catalog could not be fetched.
//! - One caller at a time fetches each address; while it does, the others are served what is
//!   kept. When nothing is kept yet, the model pickers are told at once that the catalog is
//!   being fetched (503, [`FETCHING`]), not that OpenRouter cannot be reached; a save that
//!   checks a model and the worker wait for that fetch instead ([`catalog_waiting`]), at most as
//!   long as it may take. It is fetched on the worker's thread or a request's blocking task,
//!   never inside a write transaction.

use std::collections::HashMap;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use hub_app::{outbound, ApiError, ApiResult, App};
use serde_json::Value;

use super::{Model, Prices};

/// How long a fetched catalog is used before it is fetched again.
const FRESH_FOR: Duration = Duration::from_secs(6 * 60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
/// How long an old catalog is served without asking again, once fetching it again failed.
const RETRY_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long after a fetch of an address began a person's [`refresh`] may start another.
const REFRESH_AFTER: Duration = Duration::from_secs(60);
/// What a person is told when there is no catalog to show: OpenRouter's own words go to the log.
pub const UNREACHABLE: &str = "OpenRouter could not be reached, so its models cannot be listed; try again later";
/// What a person is told while the first fetch of the catalog is under way and none is kept yet.
pub const FETCHING: &str = "OpenRouter's models are being fetched; try again shortly";

/// A catalog as it was fetched: its models, in OpenRouter's order, and when.
#[derive(Debug, PartialEq)]
pub struct Fetched {
    pub models: Vec<Model>,
    /// When it was fetched: what its prices are as of.
    pub at: DateTime<Utc>,
}

impl Deref for Fetched {
    type Target = Vec<Model>;

    fn deref(&self) -> &Vec<Model> {
        &self.models
    }
}

pub type Catalog = Arc<Fetched>;

struct Kept {
    /// None while no catalog was ever fetched for the address.
    models: Option<Catalog>,
    /// Until when no one fetches it again: six hours after a fetch, five minutes after a failed
    /// one, and while a fetch is under way at most as long as it may take.
    fresh_until: Instant,
    /// How many callers are fetching it now: one, unless a fetch outlived its time and another
    /// caller took over. Heeded only before `fresh_until`, so a fetch that never ended does not
    /// keep the others waiting.
    fetching: u32,
    /// The last fetch was refused because the address leads to the server's own network.
    refused: bool,
    /// When a caller last began to fetch it, well or not: a [`refresh`] begins another only a
    /// minute later.
    asked_at: Option<Instant>,
    /// The last fetch that ended failed: a [`refresh`] that is not let ask again within the
    /// minute says the catalog could not be fetched, not that it was asked too soon (TEAM-95).
    failed: bool,
}

impl Kept {
    fn new(now: Instant) -> Self {
        Kept { models: None, fresh_until: now, fetching: 0, refused: false, asked_at: None, failed: false }
    }

    /// What a caller is told when no catalog is kept.
    fn missing(&self) -> ApiError {
        if self.refused {
            ApiError::bad_request(outbound::INTERNAL_ADDRESS)
        } else {
            ApiError::upstream(UNREACHABLE)
        }
    }
}

/// Why a fetch failed.
enum Failure {
    /// The address leads to the server's own network, so nothing was sent.
    Refused,
    /// Anything else, in words for the log.
    Other(String),
}

impl From<String> for Failure {
    fn from(failure: String) -> Self {
        Failure::Other(failure)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Refused => f.write_str("refused, it leads to the server's internal network"),
            Failure::Other(failure) => f.write_str(failure),
        }
    }
}

/// Keyed by the database too, so two applications in one process (tests) never share one, as
/// `TOKENS` in the GitHub module.
static CATALOGS: LazyLock<Mutex<HashMap<(PathBuf, String), Kept>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Told whenever a fetch ends, well or not, for the callers that wait for it.
static FETCHED: Condvar = Condvar::new();

fn key(app: &App, api_url: &str) -> (PathBuf, String) {
    (app.config.database_path(), api_url.trim_end_matches('/').to_string())
}

/// US dollars per token, as a string or a number, in dollars per million tokens; None for
/// anything that is not a price. Rounded to a millionth of a dollar per million tokens, so that
/// "0.000002" is 2 and not 1.9999999999999998.
fn price(value: &Value) -> Option<f64> {
    let per_token = match value {
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        Value::Number(number) => number.as_f64()?,
        _ => return None,
    };

    (per_token.is_finite() && per_token >= 0.0).then(|| (per_token * 1e12).round() / 1e6)
}

/// One entry of the catalog, if a run can use it: it calls tools and has prices.
fn model(entry: &Value) -> Option<Model> {
    let id = entry["id"].as_str().map(str::trim).filter(|id| !id.is_empty())?;
    let tools = entry["supported_parameters"].as_array().is_some_and(|parameters| parameters.iter().any(|parameter| parameter == "tools"));

    if !tools {
        return None;
    }

    let pricing = &entry["pricing"];
    let input = price(&pricing["prompt"])?;
    let output = price(&pricing["completion"])?;
    let prices = Prices {
        input,
        cached_input: price(&pricing["input_cache_read"]).unwrap_or(input),
        cache_write: price(&pricing["input_cache_write"]).unwrap_or(input),
        output,
    };

    Some(Model {
        id: id.to_string(),
        name: entry["name"].as_str().map(str::trim).filter(|name| !name.is_empty()).unwrap_or(id).to_string(),
        prices: Some(prices),
        long_prompt: None,
        fallbacks: false,
        effort: "",
        context_length: entry["context_length"].as_i64().filter(|length| *length > 0),
        tools: true,
        created: entry["created"].as_i64().filter(|created| *created > 0),
    })
}

/// The models of an answer of `GET /models` that a run can use, in OpenRouter's order.
pub fn parse(answer: &Value) -> Vec<Model> {
    answer["data"].as_array().into_iter().flatten().filter_map(model).collect()
}

/// Only where the instance lets requests go ([`hub_app::Config::outbound`]).
fn fetch(app: &App, api_url: &str) -> Result<Vec<Model>, Failure> {
    let config = ureq::Agent::config_builder().timeout_global(Some(FETCH_TIMEOUT)).http_status_as_error(false);
    let agent = app.config.outbound.agent(config);
    let url = format!("{}/models", api_url.trim_end_matches('/'));
    let mut response = agent.get(&url).query("supported_parameters", "tools").call().map_err(|error| match outbound::refusal(&error) {
        Some(_) => Failure::Refused,
        None => Failure::Other(format!("unreachable: {error}")),
    })?;
    let status = response.status().as_u16();

    if !(200..300).contains(&status) {
        return Err(format!("status {status}").into());
    }

    let text = response.body_mut().read_to_string().map_err(|error| format!("the answer broke off: {error}"))?;
    let answer: Value = serde_json::from_str(&text).map_err(|error| format!("not JSON: {error}"))?;

    if !answer["data"].is_array() {
        return Err("no list of models".to_string().into());
    }

    let models = parse(&answer);

    if models.is_empty() {
        return Err("no model that calls tools and has a price".to_string().into());
    }

    Ok(models)
}

type Catalogs = HashMap<(PathBuf, String), Kept>;

fn lock() -> ApiResult<MutexGuard<'static, Catalogs>> {
    CATALOGS.lock().map_err(|_| poisoned())
}

fn poisoned() -> ApiError {
    ApiError::internal("the OpenRouter catalog cache is poisoned")
}

/// The answer while the first fetch is under way: not an outage, so not a 502.
fn fetching() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "fetching", FETCHING)
}

/// Whether `error` says the first fetch of the catalog is still under way ([`FETCHING`]).
pub fn is_fetching(error: &ApiError) -> bool {
    error.status == StatusCode::SERVICE_UNAVAILABLE && error.message == FETCHING
}

/// The catalog kept for this address, however old, without asking OpenRouter: for the settings,
/// which are read often and must not wait on another service.
pub fn cached(app: &App, api_url: &str) -> Option<Catalog> {
    lock().ok()?.get(&key(app, api_url)).and_then(|kept| kept.models.clone())
}

/// The catalog: the one kept while it is fresh, else fetched again; when that fails, the one
/// kept, however old, for [`RETRY_AFTER`] more. Fails when OpenRouter cannot be reached and
/// nothing is kept, and for [`RETRY_AFTER`] after that without asking again; and, while another
/// caller fetches the first one, with [`FETCHING`] at once.
pub fn catalog(app: &App, api_url: &str) -> ApiResult<Catalog> {
    get(app, api_url, false)
}

/// The catalog as [`catalog`], but while another caller fetches the first one, it waits for that
/// fetch, at most as long as a fetch may take, instead of failing at once: for a save that checks
/// a model against it and for the worker, which would otherwise go on without it.
pub fn catalog_waiting(app: &App, api_url: &str) -> ApiResult<Catalog> {
    get(app, api_url, true)
}

/// How a [`refresh`] went, for the person who asked (TEAM-12): the catalog was fetched now; it
/// was not asked for, because the last fetch began less than [`REFRESH_AFTER`] ago (`Throttled`)
/// or another caller is fetching it right now (`Busy`); or OpenRouter could not be had, so the
/// catalog kept is served (`Unreachable`): asked now, or asked less than [`REFRESH_AFTER`] ago
/// and not answered then (TEAM-95), which is not asked again before the minute is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refreshed {
    Fetched,
    Throttled,
    Busy,
    Unreachable,
}

/// How a [`get`] came by its catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Got {
    /// The one kept, without asking.
    Kept,
    Fetched,
    /// Asked, not answered: the one kept.
    Failed,
}

/// The catalog fetched again now, for a person who asks for the latest prices; as [`catalog`]
/// otherwise. When a fetch of this address began less than [`REFRESH_AFTER`] ago, this one
/// does not ask OpenRouter and serves what [`catalog`] serves: anyone in an organization may
/// ask, and OpenRouter is not asked on each click. Says how it went ([`Refreshed`]).
pub fn refresh(app: &App, api_url: &str) -> ApiResult<(Catalog, Refreshed)> {
    // Decided under the one lock: whether this call made the catalog due, whether another
    // caller was fetching it then, and whether the last fetch failed.
    let (reset, fetching, failed) = {
        let mut catalogs = lock()?;
        let now = Instant::now();

        match catalogs.get_mut(&key(app, api_url)) {
            Some(entry) => {
                // A fetch under way began less than a minute ago too: it is never started twice.
                let due = entry.asked_at.is_none_or(|asked| now.duration_since(asked) >= REFRESH_AFTER);

                if due {
                    entry.fresh_until = now;
                }

                (due, entry.fetching > 0, entry.failed)
            }
            None => (true, false, false),
        }
    };
    let (catalog, got) = get_how(app, api_url, false)?;
    let refreshed = match got {
        Got::Fetched => Refreshed::Fetched,
        Got::Failed => Refreshed::Unreachable,
        // Made due, yet served the one kept: another caller took the fetch in between.
        Got::Kept if fetching || reset => Refreshed::Busy,
        // Not asked again within the minute, after OpenRouter did not answer: the catalog could
        // not be fetched, which "asked too soon" would hide (TEAM-95).
        Got::Kept if failed => Refreshed::Unreachable,
        Got::Kept => Refreshed::Throttled,
    };

    Ok((catalog, refreshed))
}

fn get(app: &App, api_url: &str, wait: bool) -> ApiResult<Catalog> {
    get_how(app, api_url, wait).map(|(catalog, _)| catalog)
}

fn get_how(app: &App, api_url: &str, wait: bool) -> ApiResult<(Catalog, Got)> {
    let key = key(app, api_url);

    {
        let mut catalogs = lock()?;
        let until = Instant::now() + FETCH_TIMEOUT;

        loop {
            let now = Instant::now();
            let entry = catalogs.entry(key.clone()).or_insert_with(|| Kept::new(now));

            if now >= entry.fresh_until {
                // This caller fetches it: until it is done, or could no longer be, the others do not.
                entry.fresh_until = now + FETCH_TIMEOUT;
                entry.fetching += 1;
                entry.asked_at = Some(now);
                break;
            }

            if let Some(models) = &entry.models {
                return Ok((models.clone(), Got::Kept));
            }

            if entry.fetching == 0 {
                return Err(entry.missing());
            }

            if !wait || now >= until {
                return Err(fetching());
            }

            catalogs = FETCHED.wait_timeout(catalogs, until - now).map_err(|_| poisoned())?.0;
        }
    }

    // Not under the lock: the request may take a while, and other addresses need not wait.
    let fetched = fetch(app, api_url);
    let mut catalogs = lock()?;
    let entry = catalogs.entry(key).or_insert_with(|| Kept::new(Instant::now()));
    entry.fetching = entry.fetching.saturating_sub(1);
    FETCHED.notify_all();

    match fetched {
        Ok(models) => {
            let models = Arc::new(Fetched { models, at: Utc::now() });
            entry.models = Some(models.clone());
            entry.fresh_until = Instant::now() + FRESH_FOR;
            entry.refused = false;
            entry.failed = false;

            Ok((models, Got::Fetched))
        }
        Err(failure) => {
            tracing::warn!("OpenRouter's model list at {api_url}: {failure}");
            entry.refused = matches!(failure, Failure::Refused);
            entry.failed = true;
            // Another caller may have fetched it meanwhile: its freshness stands.
            entry.fresh_until = entry.fresh_until.max(Instant::now() + RETRY_AFTER);

            entry.models.clone().map(|models| (models, Got::Failed)).ok_or_else(|| entry.missing())
        }
    }
}

/// Makes this instance's catalogs due for fetching again, as six hours later, and its failed
/// fetches due for another try, as five minutes later. The catalogs stay kept, to be served
/// while OpenRouter cannot be reached. For tests.
pub fn expire(app: &App) {
    if let Ok(mut catalogs) = CATALOGS.lock() {
        let database = app.config.database_path();
        let now = Instant::now();

        for (_, kept) in catalogs.iter_mut().filter(|((path, _), _)| *path == database) {
            kept.fresh_until = now;
            kept.asked_at = None;
        }
    }
}

/// Makes the last fetch of this instance's catalogs as long ago as a [`refresh`] needs, while
/// they stay fresh: a plain read still serves the one kept. For tests.
pub fn allow_refresh(app: &App) {
    if let Ok(mut catalogs) = CATALOGS.lock() {
        let database = app.config.database_path();

        for (_, kept) in catalogs.iter_mut().filter(|((path, _), _)| *path == database) {
            kept.asked_at = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_models_that_call_tools_and_have_a_price_are_kept_at_prices_per_million_tokens() {
        let answer = json!({ "data": [
            {
                "id": "anthropic/claude-sonnet-5.5", "name": "Anthropic: Claude Sonnet 5.5", "context_length": 1_000_000, "created": 1_765_000_000,
                "pricing": { "prompt": "0.000002", "completion": "0.00001", "input_cache_read": "0.0000001", "input_cache_write": "0.0000025", "request": "0" },
                "supported_parameters": ["max_tokens", "tools", "tool_choice"],
            },
            { "id": "free/model:free", "name": "", "created": 0, "pricing": { "prompt": "0", "completion": "0" }, "supported_parameters": ["tools"] },
            { "id": "chat/no-tools", "name": "No tools", "pricing": { "prompt": "0.000001", "completion": "0.000001" }, "supported_parameters": ["max_tokens"] },
            { "id": "openrouter/auto", "name": "Auto Router", "pricing": { "prompt": "-1", "completion": "-1" }, "supported_parameters": ["tools"] },
            { "id": "broken/price", "name": "Broken", "pricing": { "prompt": "abc", "completion": "0.000001" }, "supported_parameters": ["tools"] },
            { "id": "missing/price", "name": "Missing", "pricing": { "prompt": "0.000001" }, "supported_parameters": ["tools"] },
            { "id": "", "name": "No id", "pricing": { "prompt": "0", "completion": "0" }, "supported_parameters": ["tools"] },
        ] });
        let models = parse(&answer);

        assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["anthropic/claude-sonnet-5.5", "free/model:free"]);
        let sonnet = &models[0];
        assert_eq!(sonnet.prices, Some(Prices { input: 2.0, cached_input: 0.1, cache_write: 2.5, output: 10.0 }));
        assert_eq!((sonnet.name.as_str(), sonnet.context_length, sonnet.tools, sonnet.fallbacks, sonnet.effort), ("Anthropic: Claude Sonnet 5.5", Some(1_000_000), true, false, ""));
        let free = &models[1];
        assert_eq!(
            (free.name.as_str(), free.prices.map(|prices| (prices.input, prices.cached_input)), free.context_length),
            ("free/model:free", Some((0.0, 0.0)), None),
            "a model without a name is called by its id"
        );
        assert_eq!((sonnet.created, free.created), (Some(1_765_000_000), None), "a date of 0 is no date");
        assert!(parse(&json!({ "error": "x" })).is_empty());
    }

    #[test]
    fn a_price_is_a_number_of_dollars_per_token_of_at_least_zero() {
        assert_eq!(price(&json!("0.00000005")), Some(0.05));
        assert_eq!(price(&json!(0.000003)), Some(3.0));
        assert_eq!(price(&json!(" 0 ")), Some(0.0));

        for wrong in [json!("-1"), json!(-0.5), json!("NaN"), json!("inf"), json!(""), json!(null), json!({})] {
            assert_eq!(price(&wrong), None, "{wrong}");
        }
    }
}
