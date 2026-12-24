//! What the instance's administrator (its operator) limits: numbers that hold for the whole
//! instance, and for each organization its AI and the modules it may use. The administrator sets
//! limits and sees no organization's content: an organization's AI shows here without any key.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::types::{Id, ModuleInfo};

/// One number the administrator may set for the whole instance: what it is now, what it is when
/// the administrator has set nothing (the environment's value, or the built-in one), whether the
/// administrator set it, and the range it may take. The same for one organization alone, whose
/// default is the instance's number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceLimit {
    pub value: i64,
    pub default: i64,
    pub custom: bool,
    pub min: i64,
    pub max: i64,
}

/// What the administrator sets for the whole instance, each applied without a restart, and the room
/// kept free on the disk, which only the environment sets (`TEAM_HUB_DISK_RESERVE`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceLimits {
    /// How many agent runs the server carries out at once (`TEAM_HUB_SERVER_AGENT_RUNS`).
    pub server_agent_runs: InstanceLimit,
    /// How many comparisons of a downloaded file with its expected file run at once
    /// (`TEAM_HUB_COMPARISONS`); each may take 2 GB of memory.
    pub comparisons_at_once: InstanceLimit,
    /// The most tokens one of the server's agent runs may use.
    pub max_run_tokens: InstanceLimit,
    /// The most tokens one answer of the model may be in such a run.
    pub max_output_tokens: InstanceLimit,
    /// The most times the model is asked within such a run.
    pub max_steps: InstanceLimit,
    /// How many mails a second the queue sends (`TEAM_HUB_MAIL_PER_SECOND`).
    pub mail_per_second: InstanceLimit,
    /// How many invitations and links to set a new password one organization sends a day.
    pub invitations_per_day: InstanceLimit,
    /// How many people and how many projects an organization without limits of its own may have; 0
    /// for no limit.
    pub org_people: InstanceLimit,
    pub org_projects: InstanceLimit,
    /// What the files of an organization without a quota of its own may take together, in bytes
    /// (`TEAM_HUB_ORG_QUOTA`).
    pub org_quota_bytes: InstanceLimit,
    /// Whether anybody may register (`TEAM_HUB_REGISTRATION`), what it is without the
    /// administrator, and whether the administrator set it.
    pub registration: bool,
    pub registration_default: bool,
    pub registration_custom: bool,
    /// Read only: the free disk kept for the database.
    pub disk_reserve_bytes: i64,
}

/// What the administrator allows one organization's AI: none at all (`ai_off`, which wins over
/// everything), the providers it may use and the models of each (absent: all), and a ceiling on
/// what it may spend in a month, under which its owners set their own cap.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct OrgAiLimits {
    pub ai_off: bool,
    /// Provider ids (`anthropic`, `openai`, `openrouter`, `zai`); none means every provider.
    pub allowed_providers: Option<Vec<String>>,
    /// Model ids by provider id; a provider left out may use every model.
    pub allowed_models: BTreeMap<String, Vec<String>>,
    pub monthly_ceiling_usd: Option<f64>,
}

impl OrgAiLimits {
    /// Whether the organization may use provider `id` at all.
    pub fn allows_provider(&self, id: &str) -> bool {
        self.allowed_providers.as_ref().is_none_or(|allowed| allowed.iter().any(|each| each == id))
    }

    /// Whether the organization may use model `model` of provider `provider`.
    pub fn allows_model(&self, provider: &str, model: &str) -> bool {
        self.allows_provider(provider) && self.allowed_models.get(provider).is_none_or(|allowed| allowed.iter().any(|each| each == model))
    }

    /// The cap that holds: the owners' cap, held under the administrator's ceiling.
    pub fn effective_cap(&self, owner_cap: Option<f64>) -> Option<f64> {
        match (owner_cap, self.monthly_ceiling_usd) {
            (Some(cap), Some(ceiling)) => Some(cap.min(ceiling)),
            (cap, ceiling) => cap.or(ceiling),
        }
    }
}

/// A model of a provider, as the administrator picks the ones an organization may use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AiModelInfo {
    pub id: String,
    pub name: String,
}

/// A provider of AI models the server can ask, with its own models, from which the administrator
/// picks what an organization may use. A provider with a catalog (OpenRouter) lists none: its ids,
/// `vendor/model`, are typed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AiProviderInfo {
    pub id: String,
    pub name: String,
    pub catalog: bool,
    pub models: Vec<AiModelInfo>,
}

/// A provider as the administrator sees it in one organization: whether the organization has a key
/// for it (yes or no, never the key nor its last characters), and its default model there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgAiProvider {
    pub id: String,
    pub name: String,
    pub key_configured: bool,
    pub default_model: String,
}

/// The provider and model one activity of the organization uses, and why the administrator's
/// limits keep it from running, if they do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgAiActivity {
    pub activity: String,
    pub provider: String,
    pub model: String,
    pub refusal: Option<String>,
}

/// One organization's AI as its owners set it up, for the administrator: no key, no hint of one, no
/// address, and nothing of its projects, issues or pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgAiView {
    pub providers: Vec<OrgAiProvider>,
    /// The provider the organization chose as its default.
    pub provider: String,
    pub activities: Vec<OrgAiActivity>,
    /// The kinds of run the server carries out for it.
    pub server_kinds: Vec<String>,
    /// The owners' own cap, and the one that holds under the administrator's ceiling.
    pub monthly_cap_usd: Option<f64>,
    pub effective_cap_usd: Option<f64>,
    pub spent_this_month_usd: f64,
    /// `ready`, `no_key`, `cap_reached`, `ai_off` or `not_allowed`.
    pub status: String,
}

/// What the administrator limits in one organization, and its AI as it is set up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgLimits {
    pub org_id: Id,
    pub name: String,
    /// How many people and how many projects it may have; 0 for no limit.
    pub people: InstanceLimit,
    pub projects: InstanceLimit,
    pub ai: OrgAiLimits,
    /// None when no module of this build keeps the AI, or it is switched off for the instance.
    pub ai_view: Option<OrgAiView>,
    /// The providers the server can ask, with their models, for picking what the organization may use.
    pub providers: Vec<AiProviderInfo>,
    /// Every module, with whether it is on for the instance and whether it is off for this organization.
    pub modules: Vec<ModuleInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_set_allows_everything_and_a_list_allows_what_it_names() {
        let open = OrgAiLimits::default();
        assert!(open.allows_provider("openai") && open.allows_model("openai", "gpt-5"));

        let limited = OrgAiLimits {
            allowed_providers: Some(vec!["anthropic".into(), "openrouter".into()]),
            allowed_models: BTreeMap::from([("anthropic".to_string(), vec!["claude-haiku".to_string()])]),
            ..OrgAiLimits::default()
        };
        assert!(!limited.allows_provider("openai") && !limited.allows_model("openai", "gpt-5"));
        assert!(limited.allows_model("anthropic", "claude-haiku") && !limited.allows_model("anthropic", "claude-opus"));
        assert!(limited.allows_model("openrouter", "vendor/any"), "a provider without a list of models may use every one");
    }

    #[test]
    fn the_ceiling_holds_the_owners_cap_under_it() {
        let ceiling = OrgAiLimits { monthly_ceiling_usd: Some(50.0), ..OrgAiLimits::default() };

        assert_eq!(ceiling.effective_cap(Some(20.0)), Some(20.0));
        assert_eq!(ceiling.effective_cap(Some(80.0)), Some(50.0));
        assert_eq!(ceiling.effective_cap(None), Some(50.0));
        assert_eq!(OrgAiLimits::default().effective_cap(Some(5.0)), Some(5.0));
        assert_eq!(OrgAiLimits::default().effective_cap(None), None);
    }
}
