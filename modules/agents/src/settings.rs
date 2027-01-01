//! How the server carries out runs itself: which model provider, its key and model, which
//! kinds of run, and how much it may spend in a month.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use hub_app::app::{clear_org_setting, get_org_setting, set_org_setting};
use hub_app::secrets::{clear_org_secret, get_org_secret, org_secret_hint, set_org_secret};
use hub_app::services::limits::{self, AI_OFF};
use hub_app::{ApiError, ApiResult, App, KnownModel, ModelPrices, OrgModel};
use hub_core::{double_option, AiModelInfo, AiProviderInfo, Id, OrgAiActivity, OrgAiLimits, OrgAiProvider, OrgAiView};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::providers::openrouter::{self, Catalog, Fetched, Refreshed};
use crate::providers::{provider, Model, ProviderInfo, Wire, PROVIDERS};
use crate::runs::SERVER_RUNNER;
use crate::types::{
    AgentActivity, AgentActivityModel, AgentCatalogRefresh, AgentModel, AgentModelsRefresh, AgentProvider, AgentProviderSettings, AgentRunKind, AgentSettings,
};

/// Which provider the server asks. Unset means Anthropic, as before there was a choice.
const PROVIDER_SETTING: &str = "agents:provider";
const KINDS_SETTING: &str = "agents:server_kinds";
const CAP_SETTING: &str = "agents:monthly_cap_usd";
/// Whether an exploration's runner is handed the organization's key (TEAM-27). Unset means no:
/// the key then reaches the computer of any member who may edit a project, so an owner says so.
const KEY_TO_RUNNERS_SETTING: &str = "agents:explore_key_to_runners";
/// Whose key that consent is for (TEAM-12): explorations' own provider when an owner agreed while
/// explorations asked one other than the default. Unset means the organization's default, as
/// before explorations could have a provider of their own.
const KEY_TO_RUNNERS_PROVIDER_SETTING: &str = "agents:explore_key_to_runners_provider";
/// The provider and model an owner gave each activity (TEAM-12), by the activity's name; an
/// activity left out uses the organization's default.
const ACTIVITY_MODELS_SETTING: &str = "agents:activity_models";

/// What an owner assigned one activity: a provider, and one of its models or (none) its default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Assignment {
    provider: AgentProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

fn assignments(connection: &Connection, org_id: Id) -> ApiResult<BTreeMap<String, Assignment>> {
    Ok(get_org_setting(connection, org_id, ACTIVITY_MODELS_SETTING)?.unwrap_or_default())
}

/// The provider whose key an owner lets explorations' runners have, if any: the one named when
/// they agreed, else the organization's default. A key of any other provider stays on the server
/// until an owner agrees again.
fn key_to_runners(connection: &Connection, org_id: Id) -> ApiResult<Option<AgentProvider>> {
    if !get_org_setting::<bool>(connection, org_id, KEY_TO_RUNNERS_SETTING)?.unwrap_or(false) {
        return Ok(None);
    }

    match get_org_setting::<String>(connection, org_id, KEY_TO_RUNNERS_PROVIDER_SETTING)?.as_deref().and_then(AgentProvider::parse) {
        Some(agreed) => Ok(Some(agreed)),
        None => chosen_provider(connection, org_id).map(Some),
    }
}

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

/// What the organization's key has cost since the first of this month: the server's own runs in
/// its projects, and what other modules did with the key (an exploration's model, TEAM-27,
/// `Module::model_spend`).
fn spent_this_month(app: &App, connection: &Connection, org_id: Id, now: DateTime<Utc>) -> ApiResult<f64> {
    let month = format!("{:04}-{:02}-01", now.year(), now.month());
    let runs: f64 = connection.query_row(
        "SELECT coalesce(sum(r.cost_usd), 0) FROM agent_run r JOIN project p ON p.id = r.project_id
         WHERE p.org_id = ?1 AND r.runner_id = ?2 AND coalesce(r.started_at, r.created_at) >= ?3",
        (org_id, SERVER_RUNNER, &month),
        |row| row.get(0),
    )?;

    Ok(runs + app.model_spend(connection, org_id, &month)?)
}

/// What the organization may spend this month and has spent of it.
struct Spending {
    /// The owners' own cap.
    cap: Option<f64>,
    /// The cap that holds: the owners' cap under the ceiling of the instance's administrator.
    effective_cap: Option<f64>,
    spent: f64,
    /// All of the cap that holds is spent.
    reached: bool,
}

/// The monthly cap, what has been spent of it this month, and whether that is all of it. Apart
/// from whether there is a key: an activity on a provider of its own may have one while the
/// default has none, and the cap holds for it all the same. The administrator's ceiling holds the
/// owners' cap under it, and holds alone when they set none.
fn spending(app: &App, connection: &Connection, org_id: Id, limits: &OrgAiLimits, now: DateTime<Utc>) -> ApiResult<Spending> {
    let cap: Option<f64> = get_org_setting(connection, org_id, CAP_SETTING)?;
    let effective_cap = limits.effective_cap(cap);
    let spent = spent_this_month(app, connection, org_id, now)?;

    Ok(Spending { cap, effective_cap, spent, reached: effective_cap.is_some_and(|cap| spent >= cap) })
}

/// Why the instance's administrator does not let the organization ask `provider` for `model`: its
/// AI turned off, or the provider or the model not one it allows. None when they do.
fn operator_refusal(limits: &OrgAiLimits, provider: &ProviderInfo, model: &str) -> Option<String> {
    if limits.ai_off {
        Some(AI_OFF.to_string())
    } else if !limits.allows_provider(provider.id.as_str()) {
        Some(provider_not_allowed(provider))
    } else if !limits.allows_model(provider.id.as_str(), model) {
        Some(model_not_allowed(provider, model))
    } else {
        None
    }
}

fn provider_not_allowed(provider: &ProviderInfo) -> String {
    format!("The administrator of this instance does not allow {} in this organization", provider.name)
}

fn model_not_allowed(provider: &ProviderInfo, model: &str) -> String {
    format!("The administrator of this instance does not allow the model {model} of {} in this organization", provider.name)
}

fn chosen_provider(connection: &Connection, org_id: Id) -> ApiResult<AgentProvider> {
    Ok(get_org_setting::<String>(connection, org_id, PROVIDER_SETTING)?.as_deref().and_then(AgentProvider::parse).unwrap_or(AgentProvider::Anthropic))
}

fn agent_model(model: &Model, prices_as_of: Option<&str>) -> AgentModel {
    AgentModel {
        id: model.id.clone(),
        name: model.name.clone(),
        input_price: model.prices.map(|prices| prices.input),
        output_price: model.prices.map(|prices| prices.output),
        context_length: model.context_length,
        supports_tools: model.tools,
        created: model.created,
        prices_as_of: prices_as_of.map(str::to_string),
    }
}

/// The models a provider lists itself, with the day their prices were written down.
fn listed_models(provider: &ProviderInfo) -> Vec<AgentModel> {
    provider.models.iter().map(|info| agent_model(&Model::from(info), Some(provider.prices_as_of))).collect()
}

/// A catalog's models, with the moment it was fetched as the time of their prices.
fn catalog_models(catalog: &Fetched) -> Vec<AgentModel> {
    let at = catalog.at.to_rfc3339_opts(SecondsFormat::Secs, true);

    catalog.iter().map(|model| agent_model(model, Some(&at))).collect()
}

fn api_url(connection: &Connection, org_id: Id, provider: &ProviderInfo) -> ApiResult<String> {
    Ok(get_org_setting(connection, org_id, provider.url_setting)?.unwrap_or_else(|| provider.default_api_url.to_string()))
}

/// The model the organization set as the provider's default, else the provider's own.
pub fn org_default_model(connection: &Connection, org_id: Id, provider: &ProviderInfo) -> ApiResult<String> {
    // A catalog's model was checked against it when it was saved.
    Ok(get_org_setting::<String>(connection, org_id, provider.model_setting)?
        .filter(|id| provider.catalog || provider.model(id).is_some())
        .unwrap_or_else(|| provider.default_model.to_string()))
}

/// One provider as the organization has set it up. A provider with a catalog (OpenRouter) lists
/// only its default here, by its id: the catalog is not fetched while the database is open, and
/// [`with_cached_catalogs`] puts in the one kept.
fn provider_settings(connection: &Connection, org_id: Id, provider: &ProviderInfo, owner: bool) -> ApiResult<AgentProviderSettings> {
    let key_hint = org_secret_hint(connection, org_id, provider.key_secret)?;
    let default_model = org_default_model(connection, org_id, provider)?;
    let models = if provider.catalog {
        vec![agent_model(&Model::unpriced(&default_model), None)]
    } else {
        listed_models(provider)
    };

    Ok(AgentProviderSettings {
        id: provider.id,
        name: provider.name.to_string(),
        key_configured: key_hint.is_some(),
        key_hint: key_hint.filter(|_| owner),
        api_url: api_url(connection, org_id, provider)?,
        default_model,
        models,
    })
}

/// The settings with the catalog kept for each provider that has one, in place of its default
/// alone; nothing is fetched. Called once the database is closed again.
pub fn with_cached_catalogs(app: &App, mut settings: AgentSettings) -> AgentSettings {
    for entry in settings.providers.iter_mut().filter(|entry| provider(entry.id).catalog) {
        if let Some(catalog) = openrouter::cached(app, &entry.api_url) {
            entry.models = catalog_models(&catalog);

            if entry.id == settings.provider {
                settings.models = entry.models.clone();
            }
        }
    }

    settings
}

/// The models of one provider for the pickers: its own list, or its catalog, fetched if the one
/// kept is old (OpenRouter's needs no key), or with `refresh` fetched again now unless it was
/// a minute ago ([`openrouter::refresh`]). Fails only when the catalog cannot be had at all.
pub fn models(app: &App, org_id: Id, id: AgentProvider, refresh: bool) -> ApiResult<Vec<AgentModel>> {
    if refresh {
        return refresh_models(app, org_id, id).map(|refreshed| refreshed.models);
    }

    let provider = provider(id);

    if !provider.catalog {
        return Ok(listed_models(provider));
    }

    let url = app.read(|connection| api_url(connection, org_id, provider))?;

    let catalog = openrouter::catalog(app, &url)?;

    Ok(catalog_models(&catalog))
}

/// A provider's models fetched again now, for the pickers' "refresh prices", with how that went,
/// so that a person who asked is told why the prices did not change ([`openrouter::refresh`]).
pub fn refresh_models(app: &App, org_id: Id, id: AgentProvider) -> ApiResult<AgentModelsRefresh> {
    let provider = provider(id);

    if !provider.catalog {
        return Ok(AgentModelsRefresh { models: listed_models(provider), outcome: AgentCatalogRefresh::Listed });
    }

    let url = app.read(|connection| api_url(connection, org_id, provider))?;
    let (catalog, refreshed) = openrouter::refresh(app, &url)?;
    let outcome = match refreshed {
        Refreshed::Fetched => AgentCatalogRefresh::Fetched,
        Refreshed::Throttled => AgentCatalogRefresh::Throttled,
        Refreshed::Busy => AgentCatalogRefresh::Busy,
        Refreshed::Unreachable => AgentCatalogRefresh::Unreachable,
    };

    Ok(AgentModelsRefresh { models: catalog_models(&catalog), outcome })
}

/// Each activity's provider and model: the one assigned while it has a key, else the
/// organization's default (`default`) with `fallsBack` set when one was assigned. A model no
/// longer on a provider's own list gives way to that provider's default; a catalog's model was
/// checked when it was saved.
fn activity_models(
    connection: &Connection,
    org_id: Id,
    providers: &[AgentProviderSettings],
    default: &AgentProviderSettings,
    cap_reached: bool,
    limits: &OrgAiLimits,
) -> ApiResult<Vec<AgentActivityModel>> {
    let assigned = assignments(connection, org_id)?;

    Ok(AgentActivity::ALL
        .iter()
        .map(|&activity| {
            let assignment = assigned.get(activity.as_str());
            let own = assignment.and_then(|assignment| providers.iter().find(|settings| settings.id == assignment.provider)).filter(|settings| settings.key_configured);
            let (effective, model) = match (assignment, own) {
                (Some(assignment), Some(settings)) => {
                    let info = provider(settings.id);
                    let model = assignment.model.clone().filter(|id| info.catalog || info.model(id).is_some()).unwrap_or_else(|| settings.default_model.clone());

                    (settings, model)
                }
                _ => (default, default.default_model.clone()),
            };
            // On whom the activity asks now: a provider assigned without a key falls back as it
            // always has, and the administrator's limits hold for the one asked.
            let refusal = operator_refusal(limits, provider(effective.id), &model);

            AgentActivityModel {
                activity,
                provider: assignment.map(|assignment| assignment.provider),
                model: assignment.and_then(|assignment| assignment.model.clone()),
                effective_provider: effective.id,
                effective_model: model,
                falls_back: assignment.is_some() && own.is_none(),
                ready: effective.key_configured && !cap_reached && refusal.is_none(),
                refusal,
            }
        })
        .collect())
}

/// The provider and model `activity` uses, as [`load`] gives them.
pub fn activity_model(settings: &AgentSettings, activity: AgentActivity) -> &AgentActivityModel {
    settings.activity_models.iter().find(|entry| entry.activity == activity).expect("every activity is listed")
}

/// Whether the server can carry out a run of `kind` now: the instance's administrator allows the
/// organization's AI, the kind's provider and model, the provider has a key and this month's cap is
/// not spent. None when it can; else why not.
pub fn refusal_for(settings: &AgentSettings, kind: AgentRunKind) -> Option<ApiError> {
    if settings.limits.ai_off {
        return Some(ApiError::conflict(AI_OFF));
    }

    let entry = AgentActivity::of_kind(kind).map(|activity| activity_model(settings, activity));

    match entry {
        Some(entry) if entry.ready => None,
        Some(entry) if entry.refusal.is_some() => entry.refusal.clone().map(ApiError::conflict),
        Some(_) if held_by_cap(settings, kind) => Some(ApiError::conflict("The server has spent this month's budget for the model")),
        _ => Some(ApiError::conflict("The server has no key for the model, so nothing would carry this run out")),
    }
}

/// Whether runs of `kind` wait for this month's cap alone: their provider has a key, the
/// administrator allows them, and the cap is spent.
pub fn held_by_cap(settings: &AgentSettings, kind: AgentRunKind) -> bool {
    AgentActivity::of_kind(kind).map(|activity| activity_model(settings, activity)).is_some_and(|entry| {
        !entry.ready && entry.refusal.is_none() && settings.providers.iter().any(|provider| provider.id == entry.effective_provider && provider.key_configured)
    })
}

/// The settings of one organization: every organization brings its own keys and pays for its own
/// runs. The server asks the provider the organization chose, with that provider's key alone.
pub fn load(app: &App, connection: &Connection, org_id: Id, owner: bool, now: DateTime<Utc>) -> ApiResult<AgentSettings> {
    let chosen = chosen_provider(connection, org_id)?;
    let providers = PROVIDERS.iter().map(|provider| provider_settings(connection, org_id, provider, owner)).collect::<ApiResult<Vec<_>>>()?;
    let active = providers.iter().find(|settings| settings.id == chosen).cloned().expect("every provider is listed");
    let limits = limits::org_ai(connection, org_id)?;
    let spending = spending(app, connection, org_id, &limits, now)?;
    let server_status = match (operator_refusal(&limits, provider(chosen), &active.default_model), active.key_configured, spending.reached) {
        (Some(_), _, _) if limits.ai_off => "ai_off",
        (Some(_), _, _) => "not_allowed",
        (None, false, _) => "no_key",
        (None, true, true) => "cap_reached",
        _ => "ready",
    };
    let activity_models = activity_models(connection, org_id, &providers, &active, spending.reached, &limits)?;

    Ok(AgentSettings {
        key_configured: active.key_configured,
        key_hint: active.key_hint,
        api_url: active.api_url,
        default_model: active.default_model,
        models: active.models,
        provider: chosen,
        providers,
        server_kinds: server_kinds(connection, org_id)?,
        monthly_cap_usd: spending.cap,
        effective_cap_usd: spending.effective_cap,
        spent_this_month_usd: (spending.spent * 10_000.0).round() / 10_000.0,
        server_status: server_status.to_string(),
        limits,
        explore_key_to_runners: key_to_runners(connection, org_id)?
            .is_some_and(|agreed| activity_models.iter().any(|entry| entry.activity == AgentActivity::Explore && entry.effective_provider == agreed)),
        activity_models,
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
    pub explore_key_to_runners: Option<bool>,
    /// Each entry sets one activity's provider and model (TEAM-12); a null provider gives it
    /// back to the organization's default. Activities left out keep theirs.
    pub activity_models: Vec<ActivityModelInput>,
}

/// What an owner sets for one activity: a provider the organization has a key for, and one of its
/// models, or none for that provider's default.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityModelInput {
    pub activity: AgentActivity,
    #[serde(default)]
    pub provider: Option<AgentProvider>,
    #[serde(default)]
    pub model: Option<String>,
}

impl ActivityModelInput {
    /// The model named, unless blank.
    fn model(&self) -> Option<&str> {
        self.model.as_deref().map(str::trim).filter(|model| !model.is_empty())
    }
}

/// Refuses an address the save sets that leads to the server's own network, unless the operator
/// allows it. Called before the save's transaction: it may wait for a name to be looked up.
pub fn check_addresses(app: &App, input: &SettingsInput) -> ApiResult<()> {
    let entered = input.api_url.iter().chain(input.providers.iter().filter_map(|change| change.api_url.as_ref()));

    for url in entered.map(|url| url.trim()).filter(|url| !url.is_empty()) {
        app.config.outbound.check_url(&clean_api_url(url)?)?;
    }

    Ok(())
}

/// The catalog a save checks a model against: fetched before the save's transaction, from the
/// address the same save sets, if it sets one, or waited for while another caller fetches it.
/// None when the save chooses no such model, or when the catalog cannot be had, which the save
/// then refuses; a fetch still under way after that wait fails the save with
/// [`openrouter::FETCHING`], not as if OpenRouter could not be reached.
pub fn catalog_for_save(app: &App, org_id: Id, input: &SettingsInput) -> ApiResult<Option<Catalog>> {
    let for_default = input.providers.iter().find(|change| provider(change.id).catalog && change.default_model.is_some()).map(|change| change.id);
    // An activity given a model of a provider with a catalog (TEAM-12) is checked against it too.
    let for_activity = input.activity_models.iter().filter(|change| change.model().is_some()).find_map(|change| change.provider.filter(|id| provider(*id).catalog));
    let Some(id) = for_default.or(for_activity) else { return Ok(None) };
    let provider = provider(id);
    let set_url = input.providers.iter().filter(|change| change.id == id).find_map(|change| change.api_url.as_deref());
    let url = match set_url.map(str::trim) {
        Some("") => provider.default_api_url.to_string(),
        Some(url) => clean_api_url(url)?,
        None => app.read(|connection| api_url(connection, org_id, provider))?,
    };

    match openrouter::catalog_waiting(app, &url) {
        Ok(catalog) => Ok(Some(catalog)),
        Err(error) if openrouter::is_fetching(&error) => Err(error),
        Err(_) => Ok(None),
    }
}

fn save_provider(app: &App, connection: &Connection, org_id: Id, provider: &ProviderInfo, input: &ProviderInput, catalog: Option<&Catalog>) -> ApiResult<()> {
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

    if let Some(id) = input.default_model.as_deref().map(str::trim) {
        set_org_setting(connection, org_id, provider.model_setting, &known_model(provider, id, catalog)?)?;
    }

    Ok(())
}

/// Model `id` as `provider` knows it: on its own list, or in its catalog, fetched before the save.
fn known_model(provider: &ProviderInfo, id: &str, catalog: Option<&Catalog>) -> ApiResult<String> {
    let known = if provider.catalog {
        let catalog = catalog.ok_or_else(|| ApiError::upstream(format!("{} could not be reached, so the model cannot be checked; try again later", provider.name)))?;

        catalog.iter().find(|model| model.id == id).map(|model| model.id.clone())
    } else {
        provider.model(id).map(|model| model.id.to_string())
    };

    known.ok_or_else(|| ApiError::bad_request("That is not one of the models the server can use"))
}

/// Sets the activities' providers and models, after the same save's keys: a provider without a
/// key in the organization is refused, so that no activity is set up to fall back from the start.
fn save_activities(connection: &Connection, org_id: Id, changes: &[ActivityModelInput], catalog: Option<&Catalog>) -> ApiResult<()> {
    if changes.is_empty() {
        return Ok(());
    }

    let mut assigned = assignments(connection, org_id)?;

    for change in changes {
        let Some(id) = change.provider else {
            assigned.remove(change.activity.as_str());
            continue;
        };
        let provider = provider(id);

        if org_secret_hint(connection, org_id, provider.key_secret)?.is_none() {
            return Err(ApiError::bad_request(format!("{} has no key in this organization, so no activity can use it; add its key first", provider.name)));
        }

        let model = change.model().map(|model| known_model(provider, model, catalog)).transpose()?;
        assigned.insert(change.activity.as_str().to_string(), Assignment { provider: id, model });
    }

    if assigned.is_empty() {
        clear_org_setting(connection, org_id, ACTIVITY_MODELS_SETTING)
    } else {
        set_org_setting(connection, org_id, ACTIVITY_MODELS_SETTING, &assigned)
    }
}

/// Refuses what a save sets outside what the instance's administrator allows the organization: a
/// provider or a model not on their lists, a cap above their ceiling, or no cap while there is one.
/// Only what the save sets: settings that already point outside the limits stay, and runs that
/// would use them are refused (`refusal_for`, `server_setup`, `org_model`).
fn check_limits(connection: &Connection, org_id: Id, input: &SettingsInput) -> ApiResult<()> {
    let limits = limits::org_ai(connection, org_id)?;
    let allowed_provider = |id: AgentProvider| match limits.allows_provider(id.as_str()) {
        true => Ok(()),
        false => Err(ApiError::bad_request(provider_not_allowed(provider(id)))),
    };
    let allowed_model = |id: AgentProvider, model: Option<&str>| match model.map(str::trim).filter(|model| !model.is_empty()) {
        Some(model) if !limits.allows_model(id.as_str(), model) => Err(ApiError::bad_request(model_not_allowed(provider(id), model))),
        _ => Ok(()),
    };

    if let Some(chosen) = input.provider {
        allowed_provider(chosen)?;
    }

    allowed_model(AgentProvider::Anthropic, input.default_model.as_deref())?;

    for change in &input.providers {
        allowed_model(change.id, change.default_model.as_deref())?;
    }

    for change in &input.activity_models {
        if let Some(id) = change.provider {
            allowed_provider(id)?;
            allowed_model(id, change.model())?;
        }
    }

    match (input.monthly_cap_usd, limits.monthly_ceiling_usd) {
        (Some(Some(cap)), Some(ceiling)) if cap > ceiling => Err(ApiError::bad_request(format!(
            "The monthly cap cannot be above {ceiling} US dollars, the ceiling the administrator of this instance set"
        ))),
        (Some(None), Some(ceiling)) => Err(ApiError::bad_request(format!(
            "The administrator of this instance set a ceiling of {ceiling} US dollars a month, so the cap cannot be removed"
        ))),
        _ => Ok(()),
    }
}

/// `catalog` is what [`catalog_for_save`] fetched before the transaction.
pub fn save(app: &App, connection: &Connection, org_id: Id, input: &SettingsInput, catalog: Option<&Catalog>) -> ApiResult<()> {
    check_limits(connection, org_id, input)?;

    let anthropic = ProviderInput {
        id: AgentProvider::Anthropic,
        api_key: input.api_key.clone(),
        clear_api_key: input.clear_api_key,
        api_url: input.api_url.clone(),
        default_model: input.default_model.clone(),
    };
    save_provider(app, connection, org_id, provider(AgentProvider::Anthropic), &anthropic, None)?;

    for change in &input.providers {
        save_provider(app, connection, org_id, provider(change.id), change, catalog)?;
    }

    if let Some(chosen) = input.provider {
        set_org_setting(connection, org_id, PROVIDER_SETTING, &chosen.as_str())?;
    }

    save_activities(connection, org_id, &input.activity_models, catalog)?;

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

    if let Some(hand) = input.explore_key_to_runners {
        set_org_setting(connection, org_id, KEY_TO_RUNNERS_SETTING, &hand)?;
        // The consent is for the key of explorations' provider as this save leaves it.
        let settings = load(app, connection, org_id, true, Utc::now())?;
        let explore = activity_model(&settings, AgentActivity::Explore).effective_provider;

        if hand && explore != settings.provider {
            set_org_setting(connection, org_id, KEY_TO_RUNNERS_PROVIDER_SETTING, &explore.as_str())?;
        } else {
            clear_org_setting(connection, org_id, KEY_TO_RUNNERS_PROVIDER_SETTING)?;
        }
    }

    Ok(())
}

/// What the server needs to carry out a run of one kind: the provider of the kind's activity
/// (TEAM-12), with its key, address and model.
pub struct ServerSetup {
    pub provider: &'static ProviderInfo,
    pub api_key: String,
    pub api_url: String,
    /// The activity's model: the one assigned, else its provider's default. For a provider with a
    /// catalog, by its id alone unless the catalog is kept.
    pub default_model: Model,
    /// The instance's public address, which OpenRouter is told requests come from: only an
    /// https one, as `TEAM_HUB_BASE_URL` left unset means `http://localhost:…`, which is nobody's.
    pub referer: Option<String>,
    /// The provider assigned to the activity, when it has no key any more and the organization's
    /// default stands in: the run says so.
    pub fell_back_from: Option<&'static ProviderInfo>,
    /// The models of the provider the instance's administrator allows the organization; none: all.
    pub allowed_models: Option<Vec<String>>,
}

impl ServerSetup {
    /// The model a run asks: the one it names if the provider has it, else the activity's model;
    /// a model of another provider gets the activity's model too.
    ///
    /// With a catalog (OpenRouter) the model must be in it: one the run names is not swapped for
    /// another, and the run fails. OpenRouter's ids are always `vendor/model`, while Claude's and
    /// OpenAI's never hold a slash, so a named id without one is another provider's. Without any
    /// catalog the run goes ahead with the id, checked when it was saved or picked, and its cost
    /// is what OpenRouter reports: a step it reports no cost for stops the run.
    ///
    /// A model the run names that the instance's administrator does not allow the organization
    /// fails the run, which says why; the activity's own model was checked with the settings.
    pub fn model_for(&self, named: Option<&str>, catalog: Option<&[Model]>) -> ApiResult<Model> {
        let chosen = self.chosen_model(named, catalog)?;

        match &self.allowed_models {
            Some(allowed) if !allowed.iter().any(|id| *id == chosen.id) => Err(ApiError::conflict(model_not_allowed(self.provider, &chosen.id))),
            _ => Ok(chosen),
        }
    }

    fn chosen_model(&self, named: Option<&str>, catalog: Option<&[Model]>) -> ApiResult<Model> {
        if !self.provider.catalog {
            return Ok(named.and_then(|id| self.provider.model(id)).map(Model::from).unwrap_or_else(|| self.default_model.clone()));
        }

        let wanted = named.filter(|id| id.contains('/')).unwrap_or(&self.default_model.id);

        match catalog {
            Some(models) => models
                .iter()
                .find(|model| model.id == wanted)
                .cloned()
                .ok_or_else(|| ApiError::conflict(format!("The model {wanted} is not available on {}", self.provider.name))),
            None if wanted == self.default_model.id => Ok(self.default_model.clone()),
            None => Ok(Model::unpriced(wanted)),
        }
    }
}

/// The kinds of run the server may take now for one organization, each with whom it asks.
pub struct OrgSetup {
    setups: Vec<(AgentRunKind, ServerSetup)>,
}

impl OrgSetup {
    /// The kinds it takes: those turned on whose activity's provider has a key, while this month's
    /// cap is not spent. Each organization brings its own keys and pays for its own runs.
    pub fn kinds(&self) -> Vec<AgentRunKind> {
        self.setups.iter().map(|(kind, _)| *kind).collect()
    }

    /// Who carries out a run of `kind`.
    pub fn take(self, kind: AgentRunKind) -> Option<ServerSetup> {
        self.setups.into_iter().find(|(each, _)| *each == kind).map(|(_, setup)| setup)
    }
}

/// The model `id` of `provider` as a run is given it: from its own list, or from the catalog kept.
fn setup_model(app: &App, provider: &ProviderInfo, api_url: &str, id: &str) -> Model {
    if provider.catalog {
        let kept = openrouter::cached(app, api_url).and_then(|catalog| catalog.iter().find(|model| model.id == id).cloned());

        kept.unwrap_or_else(|| Model::unpriced(id))
    } else {
        provider.model(id).map(Model::from).unwrap_or_else(|| provider.fallback_model())
    }
}

/// What the server may carry out for the organization now. Nothing while the instance's
/// administrator has turned its AI off, and no kind whose provider or model they do not allow
/// (`AgentActivityModel::ready`).
pub fn server_setup(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<OrgSetup> {
    // For each kind: its provider, key, address, model, and the provider it fell back from.
    let ready = app.read(|connection| {
        let settings = load(app, connection, org_id, true, now)?;
        let mut ready = Vec::new();

        if settings.limits.ai_off {
            return Ok(ready);
        }

        for &kind in &settings.server_kinds {
            let Some(entry) = AgentActivity::of_kind(kind).map(|activity| activity_model(&settings, activity)).filter(|entry| entry.ready) else { continue };
            let provider = provider(entry.effective_provider);
            let Some(api_key) = get_org_secret(connection, &app.config.secret_key, org_id, provider.key_secret)? else { continue };
            let api_url = settings.providers.iter().find(|each| each.id == provider.id).map(|each| each.api_url.clone()).expect("every provider is listed");
            let fell_back_from = entry.provider.filter(|_| entry.falls_back).map(crate::providers::provider);

            let allowed_models = settings.limits.allowed_models.get(provider.id.as_str()).cloned();

            ready.push((kind, provider, api_key, api_url, entry.effective_model.clone(), fell_back_from, allowed_models));
        }

        Ok(ready)
    })?;
    let base = app.config.base_url.trim().trim_end_matches('/');
    let referer = base.starts_with("https://").then(|| base.to_string());
    let setups = ready
        .into_iter()
        .map(|(kind, provider, api_key, api_url, model, fell_back_from, allowed_models)| {
            let default_model = setup_model(app, provider, &api_url, &model);

            (kind, ServerSetup { provider, api_key, api_url, default_model, referer: referer.clone(), fell_back_from, allowed_models })
        })
        .collect();

    Ok(OrgSetup { setups })
}

/// The model the organization chose for its AI work, as another module hands it on
/// (`AiModels::org_model`, TEAM-27): the chosen provider, its address, models and default model, and
/// its key when one is set and an owner lets explorations' runners have it. With an `activity`
/// (`AiModels::org_model_for`, TEAM-12), the provider and model of that activity instead: the one
/// assigned while it has a key, else the organization's default.
///
/// While the instance's administrator has turned the organization's AI off, or does not allow the
/// provider or model it would hand, there is no model but the refusal, which says why: nothing
/// goes to a runner. A model a request may name is one the administrator allows.
pub fn org_model(app: &App, connection: &Connection, org_id: Id, activity: Option<AgentActivity>) -> ApiResult<OrgModel> {
    let now = Utc::now();
    let settings = load(app, connection, org_id, true, now)?;
    let (provider_id, default_model) = match activity {
        Some(activity) => {
            let entry = activity_model(&settings, activity);

            (entry.effective_provider, entry.effective_model.clone())
        }
        None => (settings.provider, settings.default_model.clone()),
    };
    let provider = provider(provider_id);

    if let Some(refusal) = operator_refusal(&settings.limits, provider, &default_model) {
        return Err(ApiError::conflict(refusal));
    }

    let api_url = settings.providers.iter().find(|each| each.id == provider_id).map(|each| each.api_url.clone()).expect("every provider is listed");
    // OpenAI is still "chat" to the runners, with the role and cap field of its Chat Completions:
    // a runner from before TEAM-115 knows no other wire and would drop the model, and one from
    // after it speaks the Responses API for the provider `openai` whatever the wire says.
    let (system_role, max_tokens_field) = match &provider.wire {
        Wire::Messages => (None, None),
        Wire::ChatCompletions(dialect) => (Some(dialect.system_role), Some(dialect.max_tokens_field)),
        Wire::Responses => (Some("developer"), Some("max_completion_tokens")),
    };
    let models = allowed_org_models(org_models(app, provider, &api_url), settings.limits.allowed_models.get(provider.id.as_str()));
    let cap_reached = spending(app, connection, org_id, &settings.limits, now)?.reached;

    Ok(OrgModel {
        provider: provider.id.as_str().to_string(),
        provider_name: provider.name.to_string(),
        wire: match provider.wire {
            Wire::Messages => "messages",
            Wire::ChatCompletions(_) | Wire::Responses => "chat",
        },
        system_role,
        max_tokens_field,
        api_url,
        default_model,
        models,
        catalog: provider.catalog,
        api_key: match key_to_runners(connection, org_id)? {
            Some(agreed) if agreed == provider.id => get_org_secret(connection, &app.config.secret_key, org_id, provider.key_secret)?,
            _ => None,
        },
        cap_reached,
    })
}

/// Of `models`, those the instance's administrator allows, when they named some; when none of
/// them is listed (a catalog not kept), the ones they named: an empty list would read as any model.
fn allowed_org_models(models: Vec<KnownModel>, allowed: Option<&Vec<String>>) -> Vec<KnownModel> {
    let Some(allowed) = allowed else { return models };
    let kept: Vec<KnownModel> = models.into_iter().filter(|model| allowed.contains(&model.id)).collect();

    if kept.is_empty() {
        allowed.iter().map(|id| KnownModel { id: id.clone(), name: id.clone() }).collect()
    } else {
        kept
    }
}

/// The models a request may name: the provider's own list, or for a provider with a catalog
/// (OpenRouter) the one kept for the address, never fetched here. Empty while none is kept, which
/// [`OrgModel`] reads as any model.
fn org_models(app: &App, provider: &ProviderInfo, api_url: &str) -> Vec<KnownModel> {
    if !provider.catalog {
        return provider.models.iter().map(|model| KnownModel { id: model.id.to_string(), name: model.name.to_string() }).collect();
    }

    openrouter::cached(app, api_url)
        .map(|catalog| catalog.iter().map(|model| KnownModel { id: model.id.clone(), name: model.name.clone() }).collect())
        .unwrap_or_default()
}

/// Every provider the server can ask, with its own models, for the instance's administrator to
/// pick what an organization may use (`AiModels::ai_providers`).
pub fn ai_providers() -> Vec<AiProviderInfo> {
    PROVIDERS
        .iter()
        .map(|provider| AiProviderInfo {
            id: provider.id.as_str().to_string(),
            name: provider.name.to_string(),
            catalog: provider.catalog,
            models: provider.models.iter().map(|model| AiModelInfo { id: model.id.to_string(), name: model.name.to_string() }).collect(),
        })
        .collect()
}

/// Organization `org_id`'s AI for the instance's administrator (`AiModels::org_ai_view`): copied out
/// of its settings field by field, never the key, its hint or the address it goes to.
pub fn org_ai_view(app: &App, connection: &Connection, org_id: Id) -> ApiResult<OrgAiView> {
    let settings = load(app, connection, org_id, false, Utc::now())?;

    Ok(OrgAiView {
        providers: settings
            .providers
            .iter()
            .map(|each| OrgAiProvider { id: each.id.as_str().to_string(), name: each.name.clone(), key_configured: each.key_configured, default_model: each.default_model.clone() })
            .collect(),
        provider: settings.provider.as_str().to_string(),
        activities: settings
            .activity_models
            .iter()
            .map(|entry| OrgAiActivity {
                activity: entry.activity.as_str().to_string(),
                provider: entry.effective_provider.as_str().to_string(),
                model: entry.effective_model.clone(),
                refusal: entry.refusal.clone(),
            })
            .collect(),
        server_kinds: settings.server_kinds.iter().map(|kind| kind.as_str().to_string()).collect(),
        monthly_cap_usd: settings.monthly_cap_usd,
        effective_cap_usd: settings.effective_cap_usd,
        spent_this_month_usd: settings.spent_this_month_usd,
        status: settings.server_status,
    })
}

/// What a model of one of the providers costs organization `org_id`: from the provider's own list,
/// or for a provider with a catalog (OpenRouter) from the one kept for the organization's address.
/// None while that catalog is not kept or does not have the model: e2e then takes the report's own
/// cost, which for OpenRouter is what OpenRouter billed.
pub fn model_prices(app: &App, connection: &Connection, org_id: Id, provider_id: &str, model: &str) -> ApiResult<Option<ModelPrices>> {
    let Some(provider) = PROVIDERS.iter().find(|provider| provider.id.as_str() == provider_id) else { return Ok(None) };
    let prices = if provider.catalog {
        let url = api_url(connection, org_id, provider)?;

        openrouter::cached(app, &url).and_then(|catalog| catalog.iter().find(|known| known.id == model).and_then(|known| known.prices))
    } else {
        provider.model(model).map(|known| known.prices)
    };

    Ok(prices.map(|prices| ModelPrices { input: prices.input, cached_input: prices.cached_input, cache_write: prices.cache_write, output: prices.output }))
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
