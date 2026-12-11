//! The engine, provider and model a run in code is ordered with by default (TEAM-39): a project's
//! default and a person's own, each a settings row of the organization. A default only fills the
//! web's picker, which the person can always change before ordering. The server applies none to a
//! run: a run that names no engine and no provider is Claude Code with Anthropic, as before, also
//! when it comes from the desktop app, a scheduled task or Retry (docs/agent-runs.md, "Engines").
//! The one model it names itself is a Codex run's with an OpenAI key, when a runner takes it
//! ([`unnamed_model`], TEAM-111).
//!
//! Which default wins: the person's, then the project's, then Claude Code with Anthropic and the
//! organization's default model ([`resolve`]).

use hub_app::access::project_access;
use hub_app::app::{clear_org_setting, get_org_setting, set_org_setting};
use hub_app::services::orgs;
use hub_app::{ApiError, ApiResult, AuthUser, Tx};
use hub_core::Id;
use rusqlite::Connection;

use crate::providers::{ProviderInfo, PROVIDERS};
use crate::runs::{model_of, optional, provider_name};
use crate::settings::org_default_model;
use crate::types::{AgentEngine, AgentProvider, AgentRunChoice, AgentRunDefaultSource, AgentRunDefaults, AgentRunPair};

/// Kept outside the `agents:` settings an owner saves, so that the audit of those saves never
/// carries a person's own choice.
fn project_setting(project_id: Id) -> String {
    format!("agent_run_default:project:{project_id}")
}

fn personal_setting(user_id: Id) -> String {
    format!("agent_run_default:user:{user_id}")
}

/// Whether a runner's `engine` can be pointed at `model` of `provider`. The desktop app's runner
/// refuses the others before the helper starts (`apps/desktop/core/src/providers.rs`,
/// `provider_model`): on Z.AI a Claude id would reach Z.AI as it is, and Claude Code on OpenRouter
/// is supported with `anthropic/…` models only (docs/engines-and-providers.md).
pub fn engine_takes_model(engine: AgentEngine, provider: AgentProvider, model: &str) -> bool {
    let plain = model.trim().trim_end_matches("[1m]").to_ascii_lowercase();

    match (engine, provider) {
        (AgentEngine::ClaudeCode, AgentProvider::Zai) => !plain.starts_with("claude") && !plain.contains('/'),
        (AgentEngine::ClaudeCode, AgentProvider::OpenRouter) => plain.starts_with("anthropic/") || plain.starts_with("~anthropic/"),
        (AgentEngine::ClaudeCode, AgentProvider::Anthropic) | (AgentEngine::Codex | AgentEngine::CodexLogin, AgentProvider::OpenAi) => {
            model_of(model.trim(), provider)
        }
        _ => false,
    }
}

/// Every pair docs/engines-and-providers.md supports, with the model a run for it gets when none
/// is picked: the organization's default of the provider when the engine can use it, else the
/// provider's own default.
pub fn pairs(connection: &Connection, org_id: Id) -> ApiResult<Vec<AgentRunPair>> {
    let mut pairs = Vec::new();

    for engine in AgentEngine::ALL.iter().copied() {
        for info in PROVIDERS.iter().filter(|info| engine.works_with(info.id)) {
            pairs.push(AgentRunPair { engine, provider: info.id, default_model: pair_model(connection, org_id, engine, info)? });
        }
    }

    Ok(pairs)
}

/// The model a run of `engine` with `info`'s provider gets when none is picked: the organization's
/// default of the provider when the engine can use it, else the provider's own default.
fn pair_model(connection: &Connection, org_id: Id, engine: AgentEngine, info: &ProviderInfo) -> ApiResult<String> {
    let organization = org_default_model(connection, org_id, info)?;

    Ok(if engine_takes_model(engine, info.id, &organization) { organization } else { info.default_model.to_string() })
}

/// The model a run of `engine` with `provider` that names none is told it runs on, where the
/// server must say: Codex with an OpenAI key (TEAM-111). Codex would otherwise pick its own model
/// and tell nobody which, so the run could neither show its model nor be priced. Claude Code is
/// pointed at a model by its runner, which reports it, and on a person's own ChatGPT sign-in
/// (`codex-login`) Codex picks among the models of their plan, which an API model may not be.
pub fn unnamed_model(connection: &Connection, org_id: Id, engine: AgentEngine, provider: AgentProvider) -> ApiResult<Option<String>> {
    match (engine, provider) {
        (AgentEngine::Codex, AgentProvider::OpenAi) => {
            let info = PROVIDERS.iter().find(|info| info.id == provider).expect("every provider is listed");

            pair_model(connection, org_id, engine, info).map(Some)
        }
        _ => Ok(None),
    }
}

/// What a run in code is ordered with when neither the person nor the project set a default:
/// Claude Code with Anthropic, and the organization's default model (a null model: the pair's).
pub fn fallback() -> AgentRunChoice {
    AgentRunChoice { engine: AgentEngine::DEFAULT, provider: AgentEngine::DEFAULT.default_provider(), model: None }
}

/// The default that wins: the person's, then the project's, then [`fallback`].
pub fn resolve(personal: Option<&AgentRunChoice>, project: Option<&AgentRunChoice>) -> (AgentRunChoice, AgentRunDefaultSource) {
    match (personal, project) {
        (Some(choice), _) => (choice.clone(), AgentRunDefaultSource::Personal),
        (None, Some(choice)) => (choice.clone(), AgentRunDefaultSource::Project),
        (None, None) => (fallback(), AgentRunDefaultSource::Organization),
    }
}

/// A choice as it may be stored: a pair that works, and a model (if any) the engine can use with
/// the provider.
fn checked(choice: &AgentRunChoice) -> ApiResult<AgentRunChoice> {
    let (engine, provider) = (choice.engine, choice.provider);

    if !engine.works_with(provider) {
        return Err(ApiError::bad_request(format!("The {} engine does not work with {}", engine.name(), provider_name(provider))));
    }

    // As a run's model is checked (`runs::create`).
    let model = optional(choice.model.as_deref(), "model", 80)?;

    if let Some(model) = &model {
        if !engine_takes_model(engine, provider, model) {
            return Err(ApiError::bad_request(format!("{model} is not a model the {} engine can use with {}", engine.name(), provider_name(provider))));
        }
    }

    Ok(AgentRunChoice { engine, provider, model })
}

/// A stored default; none when nothing is stored, or what is stored no longer makes a pair that
/// works (it then fills nothing in).
fn stored(connection: &Connection, org_id: Id, key: &str) -> ApiResult<Option<AgentRunChoice>> {
    Ok(get_org_setting::<AgentRunChoice>(connection, org_id, key)?.and_then(|choice| checked(&choice).ok()))
}

fn store(tx: &Tx, org_id: Id, key: &str, choice: Option<&AgentRunChoice>) -> ApiResult<()> {
    match choice {
        Some(choice) => set_org_setting(tx, org_id, key, &checked(choice)?),
        None => clear_org_setting(tx, org_id, key),
    }
}

/// The defaults for the caller in the organization they are in, for a run in `project` (a key the
/// caller may see), or for no project (their own settings).
pub fn defaults(connection: &Connection, user: &AuthUser, project: Option<&str>) -> ApiResult<AgentRunDefaults> {
    let personal = stored(connection, user.org, &personal_setting(user.id))?;
    let project = match project.map(str::trim).filter(|key| !key.is_empty()) {
        Some(key) => {
            let access = project_access(connection, user, key)?;

            stored(connection, orgs::project_org(connection, access.id)?, &project_setting(access.id))?
        }
        None => None,
    };
    let (resolved, source) = resolve(personal.as_ref(), project.as_ref());

    Ok(AgentRunDefaults { personal, project, resolved, source, pairs: pairs(connection, user.org)? })
}

/// The caller's own default in the organization they are in; none clears it.
pub fn set_personal(tx: &Tx, user: &AuthUser, choice: Option<&AgentRunChoice>) -> ApiResult<AgentRunDefaults> {
    store(tx, user.org, &personal_setting(user.id), choice)?;

    defaults(tx, user, None)
}

/// A project's default, set by an administrator of the project; none clears it.
pub fn set_project(tx: &Tx, user: &AuthUser, key: &str, choice: Option<&AgentRunChoice>) -> ApiResult<AgentRunDefaults> {
    let access = project_access(tx, user, key)?;
    access.require_admin()?;
    store(tx, orgs::project_org(tx, access.id)?, &project_setting(access.id), choice)?;

    defaults(tx, user, Some(&access.key))
}

/// A deleted project's default goes with it.
pub fn forget_project(connection: &Connection, project_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM org_setting WHERE key = ?1", [project_setting(project_id)])?;

    Ok(())
}

/// A person who leaves an organization leaves their default there behind.
pub fn forget_person(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    clear_org_setting(connection, org_id, &personal_setting(user_id))
}

