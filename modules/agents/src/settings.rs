//! How the server carries out runs itself: which model provider, its key and model, which
//! kinds of run, and how much it may spend in a month.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use hub_app::app::{clear_org_setting, get_org_setting, set_org_setting};
use hub_app::secrets::{clear_org_secret, get_org_secret, org_secret_hint, set_org_secret};
use hub_app::{ApiError, ApiResult, App, KnownModel, ModelPrices, OrgModel};
use hub_core::{double_option, Id};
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

/// The monthly cap, what has been spent of it this month, and whether that is all of it. Apart
/// from whether there is a key: an activity on a provider of its own may have one while the
/// default has none, and the cap holds for it all the same.
fn spending(app: &App, connection: &Connection, org_id: Id, now: DateTime<Utc>) -> ApiResult<(Option<f64>, f64, bool)> {
    let cap: Option<f64> = get_org_setting(connection, org_id, CAP_SETTING)?;
    let spent = spent_this_month(app, connection, org_id, now)?;

    Ok((cap, spent, cap.is_some_and(|cap| spent >= cap)))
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
fn activity_models(connection: &Connection, org_id: Id, providers: &[AgentProviderSettings], default: &AgentProviderSettings, cap_reached: bool) -> ApiResult<Vec<AgentActivityModel>> {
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

            AgentActivityModel {
                activity,
                provider: assignment.map(|assignment| assignment.provider),
                model: assignment.and_then(|assignment| assignment.model.clone()),
                effective_provider: effective.id,
                effective_model: model,
                falls_back: assignment.is_some() && own.is_none(),
                ready: effective.key_configured && !cap_reached,
            }
        })
        .collect())
}

/// The provider and model `activity` uses, as [`load`] gives them.
pub fn activity_model(settings: &AgentSettings, activity: AgentActivity) -> &AgentActivityModel {
    settings.activity_models.iter().find(|entry| entry.activity == activity).expect("every activity is listed")
}

/// Whether the server can carry out a run of `kind` now: it takes the kind, the kind's provider
/// has a key and this month's cap is not spent. None when it can; else why not.
pub fn refusal_for(settings: &AgentSettings, kind: AgentRunKind) -> Option<ApiError> {
    let entry = AgentActivity::of_kind(kind).map(|activity| activity_model(settings, activity));

    match entry {
        Some(entry) if entry.ready => None,
        Some(_) if held_by_cap(settings, kind) => Some(ApiError::conflict("The server has spent this month's budget for the model")),
        _ => Some(ApiError::conflict("The server has no key for the model, so nothing would carry this run out")),
    }
}

/// Whether runs of `kind` wait for this month's cap alone: their provider has a key, and the cap is spent.
pub fn held_by_cap(settings: &AgentSettings, kind: AgentRunKind) -> bool {
    AgentActivity::of_kind(kind).map(|activity| activity_model(settings, activity)).is_some_and(|entry| {
        !entry.ready && settings.providers.iter().any(|provider| provider.id == entry.effective_provider && provider.key_configured)
    })
}

/// The settings of one organization: every organization brings its own keys and pays for its own
/// runs. The server asks the provider the organization chose, with that provider's key alone.
pub fn load(app: &App, connection: &Connection, org_id: Id, owner: bool, now: DateTime<Utc>) -> ApiResult<AgentSettings> {
    let chosen = chosen_provider(connection, org_id)?;
    let providers = PROVIDERS.iter().map(|provider| provider_settings(connection, org_id, provider, owner)).collect::<ApiResult<Vec<_>>>()?;
    let active = providers.iter().find(|settings| settings.id == chosen).cloned().expect("every provider is listed");
    let (monthly_cap_usd, spent_this_month_usd, cap_reached) = spending(app, connection, org_id, now)?;
    let server_status = match (active.key_configured, cap_reached) {
        (false, _) => "no_key",
        (true, true) => "cap_reached",
        _ => "ready",
    };
    let activity_models = activity_models(connection, org_id, &providers, &active, cap_reached)?;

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

/// `catalog` is what [`catalog_for_save`] fetched before the transaction.
pub fn save(app: &App, connection: &Connection, org_id: Id, input: &SettingsInput, catalog: Option<&Catalog>) -> ApiResult<()> {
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
    pub fn model_for(&self, named: Option<&str>, catalog: Option<&[Model]>) -> ApiResult<Model> {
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

pub fn server_setup(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<OrgSetup> {
    // For each kind: its provider, key, address, model, and the provider it fell back from.
    let ready = app.read(|connection| {
        let settings = load(app, connection, org_id, true, now)?;
        let mut ready = Vec::new();

        for &kind in &settings.server_kinds {
            let Some(entry) = AgentActivity::of_kind(kind).map(|activity| activity_model(&settings, activity)).filter(|entry| entry.ready) else { continue };
            let provider = provider(entry.effective_provider);
            let Some(api_key) = get_org_secret(connection, &app.config.secret_key, org_id, provider.key_secret)? else { continue };
            let api_url = settings.providers.iter().find(|each| each.id == provider.id).map(|each| each.api_url.clone()).expect("every provider is listed");
            let fell_back_from = entry.provider.filter(|_| entry.falls_back).map(crate::providers::provider);

            ready.push((kind, provider, api_key, api_url, entry.effective_model.clone(), fell_back_from));
        }

        Ok(ready)
    })?;
    let base = app.config.base_url.trim().trim_end_matches('/');
    let referer = base.starts_with("https://").then(|| base.to_string());
    let setups = ready
        .into_iter()
        .map(|(kind, provider, api_key, api_url, model, fell_back_from)| {
            let default_model = setup_model(app, provider, &api_url, &model);

            (kind, ServerSetup { provider, api_key, api_url, default_model, referer: referer.clone(), fell_back_from })
        })
        .collect();

    Ok(OrgSetup { setups })
}

/// The model the organization chose for its AI work, as another module hands it on
/// (`Module::org_model`, TEAM-27): the chosen provider, its address, models and default model, and
/// its key when one is set and an owner lets explorations' runners have it. With an `activity`
/// (`Module::org_model_for`, TEAM-12), the provider and model of that activity instead: the one
/// assigned while it has a key, else the organization's default.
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
    let api_url = settings.providers.iter().find(|each| each.id == provider_id).map(|each| each.api_url.clone()).expect("every provider is listed");
    // OpenAI is still "chat" to the runners, with the role and cap field of its Chat Completions:
    // a runner from before TEAM-115 knows no other wire and would drop the model, and one from
    // after it speaks the Responses API for the provider `openai` whatever the wire says.
    let (system_role, max_tokens_field) = match &provider.wire {
        Wire::Messages => (None, None),
        Wire::ChatCompletions(dialect) => (Some(dialect.system_role), Some(dialect.max_tokens_field)),
        Wire::Responses => (Some("developer"), Some("max_completion_tokens")),
    };
    let models = org_models(app, provider, &api_url);
    let (_, _, cap_reached) = spending(app, connection, org_id, now)?;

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
