//! How the server carries out runs itself: which model provider, its key and model, which
//! kinds of run, and how much it may spend in a month.

use chrono::{DateTime, Datelike, Utc};
use hub_app::app::{clear_org_setting, get_org_setting, set_org_setting};
use hub_app::secrets::{clear_org_secret, get_org_secret, org_secret_hint, set_org_secret};
use hub_app::{ApiError, ApiResult, App};
use hub_core::{double_option, Id};
use rusqlite::Connection;
use serde::Deserialize;

use crate::providers::{provider, ModelInfo, ProviderInfo, PROVIDERS};
use crate::runs::SERVER_RUNNER;
use crate::types::{AgentModel, AgentProvider, AgentProviderSettings, AgentRunKind, AgentSettings};

/// Which provider the server asks. Unset means Anthropic, as before there was a choice.
const PROVIDER_SETTING: &str = "agents:provider";
const KINDS_SETTING: &str = "agents:server_kinds";
const CAP_SETTING: &str = "agents:monthly_cap_usd";

/// The key is sent to this address, so it must be HTTPS (or this machine, for tests).
fn clean_api_url(url: &str) -> ApiResult<String> {
    let url = url.trim().trim_end_matches('/');
    let local = ["http://127.0.0.1", "http://localhost"].iter().any(|prefix| url == *prefix || url.starts_with(&format!("{prefix}:")));

    if url.starts_with("https://") || local {
        Ok(url.to_string())
    } else {
        Err(ApiError::bad_request("The API address must start with https://"))
    }
}

pub fn server_kinds(connection: &Connection, org_id: Id) -> ApiResult<Vec<AgentRunKind>> {
    let stored: Option<Vec<String>> = get_org_setting(connection, org_id, KINDS_SETTING)?;

    Ok(match stored {
        Some(kinds) => kinds.iter().filter_map(|kind| AgentRunKind::parse(kind)).filter(|kind| kind.server_can_run()).collect(),
        None => AgentRunKind::ALL.iter().copied().filter(|kind| kind.server_can_run()).collect(),
    })
}

/// What the server's own runs in the organization's projects have cost since the first of this month.
fn spent_this_month(connection: &Connection, org_id: Id, now: DateTime<Utc>) -> ApiResult<f64> {
    let month = format!("{:04}-{:02}-01", now.year(), now.month());

    Ok(connection.query_row(
        "SELECT coalesce(sum(r.cost_usd), 0) FROM agent_run r JOIN project p ON p.id = r.project_id
         WHERE p.org_id = ?1 AND r.runner_id = ?2 AND coalesce(r.started_at, r.created_at) >= ?3",
        (org_id, SERVER_RUNNER, month),
        |row| row.get(0),
    )?)
}

fn chosen_provider(connection: &Connection, org_id: Id) -> ApiResult<AgentProvider> {
    Ok(get_org_setting::<String>(connection, org_id, PROVIDER_SETTING)?.as_deref().and_then(AgentProvider::parse).unwrap_or(AgentProvider::Anthropic))
}

/// One provider as the organization has set it up.
fn provider_settings(connection: &Connection, org_id: Id, provider: &ProviderInfo, owner: bool) -> ApiResult<AgentProviderSettings> {
    let key_hint = org_secret_hint(connection, org_id, provider.key_secret)?;

    Ok(AgentProviderSettings {
        id: provider.id,
        name: provider.name.to_string(),
        key_configured: key_hint.is_some(),
        key_hint: key_hint.filter(|_| owner),
        api_url: get_org_setting(connection, org_id, provider.url_setting)?.unwrap_or_else(|| provider.default_api_url.to_string()),
        default_model: get_org_setting::<String>(connection, org_id, provider.model_setting)?
            .filter(|id| provider.model(id).is_some())
            .unwrap_or_else(|| provider.default_model.to_string()),
        models: provider
            .models
            .iter()
            .map(|model| AgentModel { id: model.id.to_string(), name: model.name.to_string(), input_price: model.prices.input, output_price: model.prices.output })
            .collect(),
    })
}

/// The settings of one organization: every organization brings its own keys and pays for its own
/// runs. The server asks the provider the organization chose, with that provider's key alone.
pub fn load(connection: &Connection, org_id: Id, owner: bool, now: DateTime<Utc>) -> ApiResult<AgentSettings> {
    let chosen = chosen_provider(connection, org_id)?;
    let providers = PROVIDERS.iter().map(|provider| provider_settings(connection, org_id, provider, owner)).collect::<ApiResult<Vec<_>>>()?;
    let active = providers.iter().find(|settings| settings.id == chosen).cloned().expect("every provider is listed");
    let monthly_cap_usd: Option<f64> = get_org_setting(connection, org_id, CAP_SETTING)?;
    let spent_this_month_usd = spent_this_month(connection, org_id, now)?;
    let server_status = match (active.key_configured, monthly_cap_usd) {
        (false, _) => "no_key",
        (true, Some(cap)) if spent_this_month_usd >= cap => "cap_reached",
        _ => "ready",
    };

    Ok(AgentSettings {
        key_configured: active.key_configured,
        key_hint: active.key_hint,
        api_url: active.api_url,
        default_model: active.default_model,
        models: active.models,
        provider: chosen,
        providers,
        server_kinds: server_kinds(connection, org_id)?,
        monthly_cap_usd,
        spent_this_month_usd: (spent_this_month_usd * 10_000.0).round() / 10_000.0,
        server_status: server_status.to_string(),
    })
}

/// What an owner changes of one provider. Blank or absent fields keep what is stored.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInput {
    pub id: AgentProvider,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default)]
    pub api_url: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
}

/// `apiKey`, `clearApiKey`, `apiUrl` and `defaultModel` are Anthropic's, as they were before
/// there were other providers; `providers` changes any of them, `provider` chooses which the
/// server asks.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsInput {
    /// Blank or absent keeps the stored key.
    pub api_key: Option<String>,
    pub clear_api_key: bool,
    pub api_url: Option<String>,
    pub default_model: Option<String>,
    pub provider: Option<AgentProvider>,
    pub providers: Vec<ProviderInput>,
    pub server_kinds: Option<Vec<AgentRunKind>>,
    /// Null removes the cap.
    #[serde(deserialize_with = "double_option")]
    pub monthly_cap_usd: Option<Option<f64>>,
}

fn save_provider(app: &App, connection: &Connection, org_id: Id, provider: &ProviderInfo, input: &ProviderInput) -> ApiResult<()> {
    if input.clear_api_key {
        clear_org_secret(connection, org_id, provider.key_secret)?;
    }

    if let Some(key) = input.api_key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
        set_org_secret(connection, &app.config.secret_key, org_id, provider.key_secret, key)?;
    }

    if let Some(url) = input.api_url.as_deref().map(str::trim) {
        let url = if url.is_empty() { provider.default_api_url.to_string() } else { clean_api_url(url)? };
        set_org_setting(connection, org_id, provider.url_setting, &url)?;
    }

    if let Some(id) = &input.default_model {
        let known = provider.model(id.trim()).ok_or_else(|| ApiError::bad_request("That is not one of the models the server can use"))?;
        set_org_setting(connection, org_id, provider.model_setting, &known.id)?;
    }

    Ok(())
}

pub fn save(app: &App, connection: &Connection, org_id: Id, input: &SettingsInput) -> ApiResult<()> {
    let anthropic = ProviderInput {
        id: AgentProvider::Anthropic,
        api_key: input.api_key.clone(),
        clear_api_key: input.clear_api_key,
        api_url: input.api_url.clone(),
        default_model: input.default_model.clone(),
    };
    save_provider(app, connection, org_id, provider(AgentProvider::Anthropic), &anthropic)?;

    for change in &input.providers {
        save_provider(app, connection, org_id, provider(change.id), change)?;
    }

    if let Some(chosen) = input.provider {
        set_org_setting(connection, org_id, PROVIDER_SETTING, &chosen.as_str())?;
    }

    if let Some(kinds) = &input.server_kinds {
        let kinds: Vec<&str> = kinds.iter().filter(|kind| kind.server_can_run()).map(|kind| kind.as_str()).collect();
        set_org_setting(connection, org_id, KINDS_SETTING, &kinds)?;
    }

    match input.monthly_cap_usd {
        Some(Some(cap)) if !(0.0..=1_000_000.0).contains(&cap) => return Err(ApiError::bad_request("The monthly cap is an amount in US dollars")),
        Some(Some(cap)) => set_org_setting(connection, org_id, CAP_SETTING, &cap)?,
        Some(None) => clear_org_setting(connection, org_id, CAP_SETTING)?,
        None => {}
    }

    Ok(())
}

/// What the server needs to carry out a run. None while it should not take any: no key for the
/// chosen provider, or this month's cap is spent.
pub struct ServerSetup {
    pub provider: &'static ProviderInfo,
    pub api_key: String,
    pub api_url: String,
    pub default_model: &'static ModelInfo,
    pub kinds: Vec<AgentRunKind>,
}

impl ServerSetup {
    /// The model a run asks: the one it names if the provider has it, else the organization's default.
    pub fn model_for(&self, named: Option<&str>) -> &'static ModelInfo {
        named.and_then(|id| self.provider.model(id)).unwrap_or(self.default_model)
    }
}

pub fn server_setup(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<Option<ServerSetup>> {
    app.read(|connection| {
        let settings = load(connection, org_id, true, now)?;
        let provider = provider(settings.provider);
        let Some(api_key) = get_org_secret(connection, &app.config.secret_key, org_id, provider.key_secret)? else { return Ok(None) };

        if settings.server_status != "ready" {
            return Ok(None);
        }

        Ok(Some(ServerSetup {
            provider,
            api_key,
            api_url: settings.api_url,
            default_model: provider.model(&settings.default_model).unwrap_or_else(|| provider.fallback_model()),
            kinds: settings.server_kinds,
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_only_ever_goes_to_https_or_to_this_machine() {
        assert_eq!(clean_api_url(" https://api.anthropic.com/ ").ok().as_deref(), Some("https://api.anthropic.com"));
        assert_eq!(clean_api_url("http://127.0.0.1:4010").ok().as_deref(), Some("http://127.0.0.1:4010"));
        assert!(clean_api_url("http://example.com").is_err());
        assert!(clean_api_url("http://localhost.evil.example").is_err());
    }
}
