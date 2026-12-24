//! What the instance's administrator (its operator) limits, applied without a restart:
//!
//! - for the whole instance, numbers kept in `setting` under `limits:…`: how many agent runs the
//!   server carries out at once, how many comparisons run at once, what one of the server's agent
//!   runs may use, whether anybody may register, how many mails a second go out, how many
//!   invitations an organization sends a day, how many people and projects an organization without
//!   limits of its own may have, and what the files of one without a quota of its own may take
//!   (`services::storage`). Each is the environment's value (or the built-in one) until the
//!   administrator sets it, and again once the administrator gives it back its default;
//! - for each organization, kept in `org_setting` under `operator:…`, where its owners' own saves
//!   never reach: how many people and projects it may have, its AI turned off, the providers and
//!   models it may use, a ceiling on what it may spend in a month, and the modules switched off for
//!   it alone.
//!
//! The administrator limits; they see no organization's content. Every change of an organization's
//! limits is written to that organization's audit log, naming the administrator as `as_operator`
//! does.

use std::collections::BTreeMap;

use hub_core::{AuditKind, Id, InstanceLimit, InstanceLimits, OrgAiLimits, OrgLimits};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::app::{get_org_setting, get_setting, set_org_setting, App, Tx};
use crate::config::Config;
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Snapshot, Target};
use crate::services::storage::LARGEST_QUOTA;

/// The most tokens one of the server's agent runs may use unless the administrator says otherwise.
pub const DEFAULT_MAX_RUN_TOKENS: i64 = 400_000;
/// The most one answer of the model may be in such a run unless the administrator says otherwise.
pub const DEFAULT_MAX_OUTPUT_TOKENS: i64 = 8000;
/// The most times the model is asked within such a run unless the administrator says otherwise.
pub const DEFAULT_MAX_STEPS: i64 = 6;
/// Messages the owners of one organization send per day unless the administrator says otherwise:
/// invitations, ones sent again and links to set a new password.
pub const DEFAULT_INVITATIONS_PER_DAY: i64 = 50;

/// What the refusal says when an organization's AI is turned off.
pub const AI_OFF: &str = "The administrator of this instance has turned AI off for this organization";

/// The area of an organization's settings that is the administrator's: its owners' saves of
/// `agents:…` and the rest never touch it, and the audit log compares it whole.
pub const ORG_AREA: &str = "operator";
const PEOPLE_SETTING: &str = "operator:people";
const PROJECTS_SETTING: &str = "operator:projects";
const AI_OFF_SETTING: &str = "operator:ai_off";
const ALLOWED_PROVIDERS_SETTING: &str = "operator:allowed_providers";
const ALLOWED_MODELS_SETTING: &str = "operator:allowed_models";
const CEILING_SETTING: &str = "operator:monthly_ceiling_usd";
/// The ids of the modules switched off for the organization, a JSON list (read in SQL by
/// `project_modules`).
pub const MODULES_OFF_SETTING: &str = "operator:modules_off";
/// The most a monthly ceiling may be, like an owner's own cap.
const LARGEST_CEILING: f64 = 1_000_000.0;

/// A number of the whole instance the administrator may set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knob {
    ServerAgentRuns,
    ComparisonsAtOnce,
    MaxRunTokens,
    MaxOutputTokens,
    MaxSteps,
    MailPerSecond,
    InvitationsPerDay,
    /// The most people of every organization without a limit of its own; 0 for no limit.
    OrgPeople,
    /// The same of its projects.
    OrgProjects,
    /// The storage quota of every organization without one of its own, in bytes.
    OrgQuota,
}

impl Knob {
    fn key(self) -> &'static str {
        match self {
            Self::ServerAgentRuns => "limits:server_agent_runs",
            Self::ComparisonsAtOnce => "limits:comparisons_at_once",
            Self::MaxRunTokens => "limits:max_run_tokens",
            Self::MaxOutputTokens => "limits:max_output_tokens",
            Self::MaxSteps => "limits:max_steps",
            Self::MailPerSecond => "limits:mail_per_second",
            Self::InvitationsPerDay => "limits:invitations_per_day",
            Self::OrgPeople => "limits:org_people",
            Self::OrgProjects => "limits:org_projects",
            Self::OrgQuota => "limits:org_quota_bytes",
        }
    }

    /// What a refusal calls it.
    fn name(self) -> &'static str {
        match self {
            Self::ServerAgentRuns => "The number of agent runs at once",
            Self::ComparisonsAtOnce => "The number of comparisons at once",
            Self::MaxRunTokens => "The most tokens of a run",
            Self::MaxOutputTokens => "The most tokens of an answer",
            Self::MaxSteps => "The most steps of a run",
            Self::MailPerSecond => "The number of mails a second",
            Self::InvitationsPerDay => "The number of invitations a day",
            Self::OrgPeople => "The limit of people",
            Self::OrgProjects => "The limit of projects",
            Self::OrgQuota => "The default storage quota in bytes",
        }
    }

    /// The range the administrator may set. Slots and comparisons stay within what one machine
    /// carries (a comparison may take 2 GB of memory); a run's tokens within what a model answers;
    /// the default quota between 100 MB, room for a few attachments, and the largest quota of all;
    /// people and projects from 0, which is no limit.
    fn range(self) -> (i64, i64) {
        match self {
            Self::ServerAgentRuns => (1, 32),
            Self::ComparisonsAtOnce => (1, 16),
            Self::MaxRunTokens => (10_000, 4_000_000),
            Self::MaxOutputTokens => (1000, 64_000),
            Self::MaxSteps => (1, 30),
            Self::MailPerSecond => (1, 100),
            Self::InvitationsPerDay => (1, 1000),
            Self::OrgPeople | Self::OrgProjects => (0, 1_000_000),
            Self::OrgQuota => (100 << 20, LARGEST_QUOTA),
        }
    }

    /// Refuses a number outside the range.
    fn check(self, value: i64) -> ApiResult<()> {
        let (min, max) = self.range();

        if (min..=max).contains(&value) {
            Ok(())
        } else {
            Err(ApiError::bad_request(format!("{} is a whole number from {min} to {max}", self.name())))
        }
    }

    /// What it is while the administrator has set nothing: the environment's value, or the built-in one.
    fn default(self, config: &Config) -> i64 {
        match self {
            Self::ServerAgentRuns => i64::try_from(config.server_agent_runs).unwrap_or(i64::MAX),
            Self::ComparisonsAtOnce => i64::try_from(config.comparisons_at_once).unwrap_or(i64::MAX),
            Self::MaxRunTokens => DEFAULT_MAX_RUN_TOKENS,
            Self::MaxOutputTokens => DEFAULT_MAX_OUTPUT_TOKENS,
            Self::MaxSteps => DEFAULT_MAX_STEPS,
            Self::MailPerSecond => i64::from(config.mail_per_second),
            Self::InvitationsPerDay => DEFAULT_INVITATIONS_PER_DAY,
            Self::OrgPeople | Self::OrgProjects => 0,
            Self::OrgQuota => config.org_quota_bytes,
        }
    }
}

const REGISTRATION_SETTING: &str = "limits:registration";

/// What the administrator set, while it is within its range; a value from outside it (written by
/// hand) counts as nothing set.
fn stored(connection: &Connection, knob: Knob) -> ApiResult<Option<i64>> {
    let (min, max) = knob.range();

    Ok(get_setting::<i64>(connection, knob.key())?.filter(|value| (min..=max).contains(value)))
}

/// What `knob` is now.
pub fn value(connection: &Connection, config: &Config, knob: Knob) -> ApiResult<i64> {
    Ok(stored(connection, knob)?.unwrap_or_else(|| knob.default(config)))
}

/// What `knob` is now, for background work that must go on whatever happens: its default when the
/// setting cannot be read, which is logged.
pub fn current(app: &App, knob: Knob) -> i64 {
    app.read(|connection| value(connection, &app.config, knob)).unwrap_or_else(|error| {
        tracing::warn!("cannot read the limit {}: {}", knob.key(), error.message);

        knob.default(&app.config)
    })
}

/// How many agent runs the server carries out at once.
pub fn server_agent_runs(app: &App) -> usize {
    usize::try_from(current(app, Knob::ServerAgentRuns)).unwrap_or(1).max(1)
}

/// How many comparisons of a downloaded file with its expected file run at once.
pub fn comparisons_at_once(app: &App) -> usize {
    usize::try_from(current(app, Knob::ComparisonsAtOnce)).unwrap_or(1).max(1)
}

/// How many mails a second the queue sends.
pub fn mail_per_second(app: &App) -> i64 {
    current(app, Knob::MailPerSecond).max(1)
}

/// How many invitations and links to set a new password one organization sends a day.
pub fn invitations_per_day(app: &App) -> u32 {
    u32::try_from(current(app, Knob::InvitationsPerDay)).unwrap_or(u32::MAX)
}

/// Whether anybody may register an account and found an organization.
pub fn registration(connection: &Connection, config: &Config) -> ApiResult<bool> {
    Ok(get_setting::<bool>(connection, REGISTRATION_SETTING)?.unwrap_or(config.registration))
}

/// The answer of whoever sets the instance up, whether anybody may register: kept as the
/// administrator's own choice only where it is not what holds already. An instance set up as its
/// environment has it goes on following the environment.
pub fn answer_registration(connection: &Connection, config: &Config, open: bool) -> ApiResult<()> {
    if registration(connection, config)? != open {
        crate::app::set_setting(connection, REGISTRATION_SETTING, &open)?;
    }

    Ok(())
}

/// What one of the server's agent runs may use (an intake run, which turns a description into a
/// whole tree of issues, keeps its own larger room for steps and answers: `agents::model`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLimits {
    pub max_run_tokens: i64,
    pub max_output_tokens: i64,
    pub max_steps: usize,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self { max_run_tokens: DEFAULT_MAX_RUN_TOKENS, max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS, max_steps: DEFAULT_MAX_STEPS as usize }
    }
}

/// What one of the server's agent runs may use now: read as a run starts.
pub fn run_limits(app: &App) -> RunLimits {
    RunLimits {
        max_run_tokens: current(app, Knob::MaxRunTokens),
        max_output_tokens: current(app, Knob::MaxOutputTokens),
        max_steps: usize::try_from(current(app, Knob::MaxSteps)).unwrap_or(1).max(1),
    }
}

fn limit(connection: &Connection, config: &Config, knob: Knob) -> ApiResult<InstanceLimit> {
    let (min, max) = knob.range();
    let set = stored(connection, knob)?;

    Ok(InstanceLimit { value: set.unwrap_or_else(|| knob.default(config)), default: knob.default(config), custom: set.is_some(), min, max })
}

/// Every limit of the instance, for its administrator.
pub fn instance(connection: &Connection, config: &Config) -> ApiResult<InstanceLimits> {
    let registration_set = get_setting::<bool>(connection, REGISTRATION_SETTING)?;

    Ok(InstanceLimits {
        server_agent_runs: limit(connection, config, Knob::ServerAgentRuns)?,
        comparisons_at_once: limit(connection, config, Knob::ComparisonsAtOnce)?,
        max_run_tokens: limit(connection, config, Knob::MaxRunTokens)?,
        max_output_tokens: limit(connection, config, Knob::MaxOutputTokens)?,
        max_steps: limit(connection, config, Knob::MaxSteps)?,
        mail_per_second: limit(connection, config, Knob::MailPerSecond)?,
        invitations_per_day: limit(connection, config, Knob::InvitationsPerDay)?,
        org_people: limit(connection, config, Knob::OrgPeople)?,
        org_projects: limit(connection, config, Knob::OrgProjects)?,
        org_quota_bytes: limit(connection, config, Knob::OrgQuota)?,
        registration: registration_set.unwrap_or(config.registration),
        registration_default: config.registration,
        registration_custom: registration_set.is_some(),
        disk_reserve_bytes: config.disk_reserve_bytes,
    })
}

/// What the administrator changes of the instance's limits: an absent field keeps its value, `null`
/// gives it back its default (the environment's value).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstanceLimitsInput {
    #[serde(deserialize_with = "hub_core::double_option")]
    pub server_agent_runs: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub comparisons_at_once: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub max_run_tokens: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub max_output_tokens: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub max_steps: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub mail_per_second: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub invitations_per_day: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub org_people: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub org_projects: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub org_quota_bytes: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub registration: Option<Option<bool>>,
}

/// Sets what `input` changes of the instance's limits, all of it or nothing: a number outside its
/// range refuses the whole save.
pub fn set_instance(connection: &Connection, config: &Config, input: &InstanceLimitsInput) -> ApiResult<InstanceLimits> {
    let changes = [
        (Knob::ServerAgentRuns, input.server_agent_runs),
        (Knob::ComparisonsAtOnce, input.comparisons_at_once),
        (Knob::MaxRunTokens, input.max_run_tokens),
        (Knob::MaxOutputTokens, input.max_output_tokens),
        (Knob::MaxSteps, input.max_steps),
        (Knob::MailPerSecond, input.mail_per_second),
        (Knob::InvitationsPerDay, input.invitations_per_day),
        (Knob::OrgPeople, input.org_people),
        (Knob::OrgProjects, input.org_projects),
        (Knob::OrgQuota, input.org_quota_bytes),
    ];

    for (knob, change) in changes {
        match change {
            Some(Some(value)) => {
                knob.check(value)?;
                crate::app::set_setting(connection, knob.key(), &value)?;
            }
            Some(None) => clear_setting(connection, knob.key())?,
            None => {}
        }
    }

    match input.registration {
        Some(Some(open)) => crate::app::set_setting(connection, REGISTRATION_SETTING, &open)?,
        Some(None) => clear_setting(connection, REGISTRATION_SETTING)?,
        None => {}
    }

    instance(connection, config)
}

fn clear_setting(connection: &Connection, key: &str) -> ApiResult<()> {
    connection.execute("DELETE FROM setting WHERE key = ?1", [key])?;

    Ok(())
}

/// What the administrator allows organization `org_id`'s AI.
pub fn org_ai(connection: &Connection, org_id: Id) -> ApiResult<OrgAiLimits> {
    Ok(OrgAiLimits {
        ai_off: get_org_setting(connection, org_id, AI_OFF_SETTING)?.unwrap_or(false),
        allowed_providers: get_org_setting(connection, org_id, ALLOWED_PROVIDERS_SETTING)?,
        allowed_models: get_org_setting(connection, org_id, ALLOWED_MODELS_SETTING)?.unwrap_or_default(),
        monthly_ceiling_usd: get_org_setting(connection, org_id, CEILING_SETTING)?,
    })
}

/// Whether the administrator turned organization `org_id`'s AI off.
pub fn ai_off(connection: &Connection, org_id: Id) -> ApiResult<bool> {
    Ok(get_org_setting(connection, org_id, AI_OFF_SETTING)?.unwrap_or(false))
}

/// Refuses AI work for organization `org_id` while the administrator has turned its AI off: no
/// run, no exploration, no key handed to anybody.
pub fn refuse_if_ai_off(connection: &Connection, org_id: Id) -> ApiResult<()> {
    if ai_off(connection, org_id)? {
        Err(ApiError::conflict(AI_OFF))
    } else {
        Ok(())
    }
}

fn set_or_clear<T: serde::Serialize>(connection: &Connection, org_id: Id, key: &str, value: Option<&T>) -> ApiResult<()> {
    match value {
        Some(value) => set_org_setting(connection, org_id, key, value),
        None => crate::app::clear_org_setting(connection, org_id, key),
    }
}

/// `limits` as the administrator may set them for `providers`, the providers the server can ask:
/// every provider and model named is one of theirs (a model of a provider with a catalog is any
/// `vendor/model`), each named once, and the ceiling an amount from 0 to a million dollars.
fn checked(limits: &OrgAiLimits, providers: &[hub_core::AiProviderInfo]) -> ApiResult<OrgAiLimits> {
    let known = |id: &str| providers.iter().find(|provider| provider.id == id).ok_or_else(|| ApiError::bad_request(format!("{id} is not a provider the server can ask")));
    let allowed_providers = match &limits.allowed_providers {
        Some(ids) => {
            let mut kept: Vec<String> = Vec::new();

            for id in ids.iter().map(|id| id.trim()) {
                known(id)?;

                if !kept.iter().any(|each| each == id) {
                    kept.push(id.to_string());
                }
            }

            Some(kept)
        }
        None => None,
    };
    let mut allowed_models = BTreeMap::new();

    for (id, models) in &limits.allowed_models {
        let provider = known(id.trim())?;
        let mut kept: Vec<String> = Vec::new();

        for model in models.iter().map(|model| model.trim()) {
            let fits = if provider.catalog {
                model.contains('/') && model.chars().count() <= 200 && !model.chars().any(char::is_control)
            } else {
                provider.models.iter().any(|known| known.id == model)
            };

            if !fits {
                return Err(ApiError::bad_request(format!("{model} is not one of the models of {}", provider.name)));
            }

            if !kept.iter().any(|each| each == model) {
                kept.push(model.to_string());
            }
        }

        allowed_models.insert(provider.id.clone(), kept);
    }

    if limits.monthly_ceiling_usd.is_some_and(|ceiling| !(0.0..=LARGEST_CEILING).contains(&ceiling)) {
        return Err(ApiError::bad_request("The monthly ceiling is an amount in US dollars"));
    }

    Ok(OrgAiLimits { ai_off: limits.ai_off, allowed_providers, allowed_models, monthly_ceiling_usd: limits.monthly_ceiling_usd })
}

/// Replaces what the administrator allows organization `org_id`'s AI with `limits`, and writes what
/// changed to its audit log. Nothing the owners set is rewritten: settings that point outside the
/// new limits stay, and are refused when a run would use them.
pub fn set_org_ai(tx: &Tx, org_id: Id, limits: &OrgAiLimits) -> ApiResult<OrgAiLimits> {
    let limits = checked(limits, &tx.app().ai_providers())?;
    let name = org_name(tx, org_id)?;
    let before = Snapshot::take(tx, org_id, ORG_AREA)?;

    set_or_clear(tx, org_id, AI_OFF_SETTING, limits.ai_off.then_some(&true))?;
    set_or_clear(tx, org_id, ALLOWED_PROVIDERS_SETTING, limits.allowed_providers.as_ref())?;
    set_or_clear(tx, org_id, ALLOWED_MODELS_SETTING, (!limits.allowed_models.is_empty()).then_some(&limits.allowed_models))?;
    set_or_clear(tx, org_id, CEILING_SETTING, limits.monthly_ceiling_usd.as_ref())?;
    audit::operator_changed(tx, &tx.actor, org_id, before, AuditKind::OrgLimitsChanged, Target::new("organization", Some(org_id), name))?;

    org_ai(tx, org_id)
}

/// How many people (`Knob::OrgPeople`, kept in `key`) or projects (`Knob::OrgProjects`) organization
/// `org_id` may have: its own number, or the instance's; 0 for no limit.
fn org_limit(connection: &Connection, org_id: Id, knob: Knob, key: &str) -> ApiResult<InstanceLimit> {
    let (min, max) = knob.range();
    let default = stored(connection, knob)?.unwrap_or(0);
    let own = get_org_setting::<i64>(connection, org_id, key)?;

    Ok(InstanceLimit { value: own.unwrap_or(default), default, custom: own.is_some(), min, max })
}

/// The limit of people organization `org_id` has reached, so that nobody new gets in; none while
/// there is room. Its people are the active ones, as the administrator sees them counted
/// (`suspension::organizations`). `user_id` who is one of them already takes no new place.
pub fn people_full(connection: &Connection, org_id: Id, user_id: Option<Id>) -> ApiResult<Option<i64>> {
    let limit = org_limit(connection, org_id, Knob::OrgPeople, PEOPLE_SETTING)?.value;
    let (people, already): (i64, bool) = connection.query_row(
        "SELECT count(*), coalesce(max(user_id = ?2), 0) FROM org_member WHERE org_id = ?1 AND active = 1",
        (org_id, user_id),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    Ok((limit > 0 && people >= limit && !already).then_some(limit))
}

/// Refuses another person in organization `org_id` once it has as many as it may; what it has stays.
pub fn refuse_if_people_full(connection: &Connection, org_id: Id, user_id: Option<Id>) -> ApiResult<()> {
    match people_full(connection, org_id, user_id)? {
        Some(limit) => Err(ApiError::conflict(format!(
            "This organization has reached its limit of people ({limit}), set by the administrator of this instance. Its owner can deactivate somebody who has left, or ask the administrator to raise the limit"
        ))),
        None => Ok(()),
    }
}

/// Refuses another project in organization `org_id` once it has as many as it may, archived ones
/// included; what it has stays.
pub fn refuse_if_projects_full(connection: &Connection, org_id: Id) -> ApiResult<()> {
    let limit = org_limit(connection, org_id, Knob::OrgProjects, PROJECTS_SETTING)?.value;
    let projects: i64 = connection.query_row("SELECT count(*) FROM project WHERE org_id = ?1", [org_id], |row| row.get(0))?;

    if limit > 0 && projects >= limit {
        return Err(ApiError::conflict(format!(
            "This organization has reached its limit of projects ({limit}), archived ones included, set by the administrator of this instance. Its owner can delete a project it no longer needs, or ask the administrator to raise the limit"
        )));
    }

    Ok(())
}

/// What the administrator changes of how many people and projects one organization may have: an
/// absent field keeps its value, `null` gives it back the instance's default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OrgCountsInput {
    #[serde(deserialize_with = "hub_core::double_option")]
    pub people: Option<Option<i64>>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub projects: Option<Option<i64>>,
}

/// Sets how many people and projects organization `org_id` may have, and writes what changed to its
/// audit log. One that has more keeps them all: only adding is refused.
pub fn set_org_counts(tx: &Tx, org_id: Id, input: &OrgCountsInput) -> ApiResult<()> {
    let name = org_name(tx, org_id)?;
    let before = Snapshot::take(tx, org_id, ORG_AREA)?;

    for (knob, key, change) in [(Knob::OrgPeople, PEOPLE_SETTING, input.people), (Knob::OrgProjects, PROJECTS_SETTING, input.projects)] {
        if let Some(value) = change {
            value.map_or(Ok(()), |value| knob.check(value))?;
            set_or_clear(tx, org_id, key, value.as_ref())?;
        }
    }

    audit::operator_changed(tx, &tx.actor, org_id, before, AuditKind::OrgLimitsChanged, Target::new("organization", Some(org_id), name))
}

fn org_name(connection: &Connection, org_id: Id) -> ApiResult<String> {
    query_one(connection, "SELECT name FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?.ok_or_else(|| ApiError::not_found("Organization"))
}

/// What the administrator limits in organization `org_id`, with its AI as its owners set it up,
/// without any key, and every module with whether it is off for it.
pub fn org_limits(connection: &Connection, app: &App, org_id: Id) -> ApiResult<OrgLimits> {
    Ok(OrgLimits {
        org_id,
        name: org_name(connection, org_id)?,
        people: org_limit(connection, org_id, Knob::OrgPeople, PEOPLE_SETTING)?,
        projects: org_limit(connection, org_id, Knob::OrgProjects, PROJECTS_SETTING)?,
        ai: org_ai(connection, org_id)?,
        ai_view: app.org_ai_view(connection, org_id)?,
        providers: app.ai_providers(),
        modules: app.module_infos_in(connection, org_id)?,
    })
}

/// The ids of the modules the administrator switched off for organization `org_id`.
pub fn modules_off(connection: &Connection, org_id: Id) -> ApiResult<Vec<String>> {
    Ok(get_org_setting(connection, org_id, MODULES_OFF_SETTING)?.unwrap_or_default())
}

/// Whether the administrator switched module `module_id` off for organization `org_id`.
pub fn module_off_in_org(connection: &Connection, org_id: Id, module_id: &str) -> ApiResult<bool> {
    Ok(modules_off(connection, org_id)?.iter().any(|id| id == module_id))
}

/// Switches module `module_id` off for organization `org_id` alone, or on again, as the
/// administrator: a module switched off for it has no routes, screens, badges or background work
/// there, as if every one of its projects had switched it off. A module cannot be on without the
/// ones it depends on, nor one switched off under another that depends on it. Written to the
/// organization's audit log; its open browsers load or drop the module's screens.
pub fn set_org_module(tx: &Tx, org_id: Id, module_id: &str, enabled: bool) -> ApiResult<()> {
    let app = tx.app();
    let module = app.modules.iter().find(|module| module.meta().id == module_id).ok_or_else(|| ApiError::not_found("Module"))?;
    let name = org_name(tx, org_id)?;
    let mut off = modules_off(tx, org_id)?;
    let was_off = off.iter().any(|id| id == module_id);

    if enabled {
        if let Some(missing) = module.meta().depends_on.iter().find(|dependency| off.iter().any(|id| id == *dependency)) {
            return Err(ApiError::conflict(format!("Enable the \"{missing}\" module first")));
        }
    } else if let Some(dependant) = app
        .enabled_modules()
        .find(|other| other.meta().depends_on.contains(&module_id) && !off.iter().any(|id| id == other.meta().id))
    {
        return Err(ApiError::conflict(format!("The \"{}\" module depends on this one", dependant.meta().id)));
    }

    // Already as asked: nothing to write, nothing in the log.
    if was_off != enabled {
        return Ok(());
    }

    if enabled {
        off.retain(|id| id != module_id);
    } else {
        off.push(module_id.to_string());
        off.sort();
    }

    set_or_clear(tx, org_id, MODULES_OFF_SETTING, (!off.is_empty()).then_some(&off))?;

    let shown = audit::as_operator(tx, &tx.actor, org_id)?;
    let target = Target::new("module", None, format!("{module_id} ({name})"));
    audit::record(tx, &shown, org_id, AuditKind::OrgModuleSwitched, target, json!({ "module": module_id, "enabled": enabled }))?;

    tx.emit_in(org_id, "instance.modules", None, json!({ "module": module_id, "enabled": enabled }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::{AiModelInfo, AiProviderInfo};

    fn providers() -> Vec<AiProviderInfo> {
        vec![
            AiProviderInfo { id: "anthropic".into(), name: "Anthropic".into(), catalog: false, models: vec![AiModelInfo { id: "claude-a".into(), name: "A".into() }] },
            AiProviderInfo { id: "openrouter".into(), name: "OpenRouter".into(), catalog: true, models: Vec::new() },
        ]
    }

    #[test]
    fn only_providers_and_models_the_server_knows_can_be_allowed() {
        let named = |providers: Option<Vec<&str>>, models: Vec<(&str, Vec<&str>)>| OrgAiLimits {
            allowed_providers: providers.map(|ids| ids.into_iter().map(String::from).collect()),
            allowed_models: models.into_iter().map(|(id, models)| (id.to_string(), models.into_iter().map(String::from).collect())).collect(),
            ..OrgAiLimits::default()
        };

        let kept = checked(&named(Some(vec![" anthropic", "anthropic"]), vec![("anthropic", vec!["claude-a"]), ("openrouter", vec!["x/y"])]), &providers()).unwrap();
        assert_eq!(kept.allowed_providers, Some(vec!["anthropic".to_string()]), "trimmed and named once");
        assert_eq!(kept.allowed_models["openrouter"], vec!["x/y".to_string()]);

        assert!(checked(&named(Some(vec!["acme"]), Vec::new()), &providers()).is_err());
        assert!(checked(&named(None, vec![("anthropic", vec!["claude-z"])]), &providers()).is_err());
        assert!(checked(&named(None, vec![("openrouter", vec!["no-slash"])]), &providers()).is_err());
        assert!(checked(&OrgAiLimits { monthly_ceiling_usd: Some(-1.0), ..OrgAiLimits::default() }, &providers()).is_err());
        assert!(checked(&named(Some(vec!["anthropic"]), Vec::new()), &[]).is_err(), "nothing can be allowed in a build without AI");
    }
}
