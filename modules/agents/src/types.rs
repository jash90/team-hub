//! The shapes of `docs/agent-runs.md`. The contract's `RunKind`, `RunEvent`, … carry an
//! `Agent` prefix here so their TypeScript bindings do not collide with other modules'.

use hub_core::diff::DiffLine;
use hub_core::Id;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
        #[ts(export)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

text_enum!(
    /// What a run is asked to do.
    AgentRunKind {
        Refine => "refine",
        Breakdown => "breakdown",
        Summarize => "summarize",
        Triage => "triage",
        Implement => "implement",
        Review => "review",
        Custom => "custom",
        Intake => "intake",
    }
);
text_enum!(
    /// `waiting` means the run needs a person: a question to answer or a proposal to decide.
    AgentRunState {
        Queued => "queued",
        Claimed => "claimed",
        Running => "running",
        Waiting => "waiting",
        Succeeded => "succeeded",
        Failed => "failed",
        Cancelled => "cancelled",
    }
);
text_enum!(AgentEventKind { Message => "message", Tool => "tool", Status => "status", Question => "question", Answer => "answer", Error => "error" });
text_enum!(AgentProposalKind {
    Comment => "comment",
    Transition => "transition",
    UpdateFields => "update_fields",
    CreateSubtasks => "create_subtasks",
    CreateIssue => "create_issue",
    CreateIssues => "create_issues",
    LogWork => "log_work",
    Push => "push",
    PullRequest => "pull_request",
});
text_enum!(AgentProposalState { Pending => "pending", Approved => "approved", Rejected => "rejected", Failed => "failed" });
text_enum!(
    /// A model provider: whom the server asks when it carries out a run itself (`providers/`), and
    /// whose models a runner's engine uses for a run (`AgentEngine`, docs/engines-and-providers.md).
    AgentProvider {
        Anthropic => "anthropic",
        OpenAi => "openai",
        OpenRouter => "openrouter",
        Zai => "zai",
    }
);
text_enum!(
    /// What an organization may give a provider and model of its own (TEAM-12): each kind of run
    /// the server carries out, and explorations (every e2e job whose runner is handed the
    /// organization's model: an exploration, the tests made from one, a scenario's run).
    AgentActivity {
        Refine => "refine",
        Breakdown => "breakdown",
        Summarize => "summarize",
        Triage => "triage",
        Custom => "custom",
        Intake => "intake",
        Explore => "explore",
    }
);
text_enum!(
    /// How a refresh of a provider's catalog went (`POST /providers/{id}/models/refresh`):
    /// fetched now; not asked, because it was less than a minute ago (`throttled`) or another
    /// reader is fetching it right now (`busy`); or asked and not answered, now or less than a
    /// minute ago, so the catalog kept is served (`unreachable`). A provider without a catalog
    /// lists its own models: `listed`.
    AgentCatalogRefresh {
        Fetched => "fetched",
        Throttled => "throttled",
        Busy => "busy",
        Unreachable => "unreachable",
        Listed => "listed",
    }
);

impl AgentProvider {
    /// The name of the key a person stores for this provider (Settings → My keys,
    /// `services::personal_keys`): a shared runner is handed it for their runs that use the
    /// provider, and nothing else (TEAM-34, docs/runners.md).
    pub const fn personal_key(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic_api_key",
            Self::OpenAi => "openai_api_key",
            Self::OpenRouter => "openrouter_api_key",
            Self::Zai => "zai_api_key",
        }
    }
}

impl AgentActivity {
    /// The activity of a run of `kind`; none for work in code, which a runner's own engine does.
    pub fn of_kind(kind: AgentRunKind) -> Option<Self> {
        match kind {
            AgentRunKind::Refine => Some(Self::Refine),
            AgentRunKind::Breakdown => Some(Self::Breakdown),
            AgentRunKind::Summarize => Some(Self::Summarize),
            AgentRunKind::Triage => Some(Self::Triage),
            AgentRunKind::Custom => Some(Self::Custom),
            AgentRunKind::Intake => Some(Self::Intake),
            AgentRunKind::Implement | AgentRunKind::Review => None,
        }
    }
}
text_enum!(
    /// The program a runner carries a run out with (docs/engines-and-providers.md). The server runs
    /// no engine: it takes only runs for Claude Code with Anthropic, which are what every run was
    /// before there were engines. `codex-login` is Codex too, run with the person's own Codex
    /// (ChatGPT) sign-in on their desktop app instead of an OpenAI key (TEAM-100), announced
    /// apart from `codex` so that a run asks for one or the other.
    AgentEngine {
        ClaudeCode => "claude-code",
        Codex => "codex",
        CodexLogin => "codex-login",
    }
);

impl AgentEngine {
    /// The engine of a run that names none, and of a runner that announces none.
    pub const DEFAULT: AgentEngine = AgentEngine::ClaudeCode;

    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::CodexLogin => "Codex (ChatGPT)",
        }
    }

    /// The provider a run on this engine uses when it names none, and a runner announcing the
    /// engine without its providers runs it with.
    pub fn default_provider(self) -> AgentProvider {
        match self {
            Self::ClaudeCode => AgentProvider::Anthropic,
            Self::Codex | Self::CodexLogin => AgentProvider::OpenAi,
        }
    }

    /// The pairs docs/engines-and-providers.md supports ("The decision"); the others are "not" or
    /// "later", and a run for one would wait for a runner that can never come.
    pub fn works_with(self, provider: AgentProvider) -> bool {
        matches!(
            (self, provider),
            (Self::ClaudeCode, AgentProvider::Anthropic | AgentProvider::Zai | AgentProvider::OpenRouter)
                | (Self::Codex | Self::CodexLogin, AgentProvider::OpenAi)
        )
    }

    /// True for an engine that works with the sign-in of the person at the runner, not with a
    /// key (TEAM-100: Codex with the person's own Codex sign-in, `codex-login`). Only the desktop
    /// app of the run's requester takes such a run: a runner nobody sits at, or the team's,
    /// never announces it (`runs::heartbeat` drops it), and somebody else's computer would run
    /// it on their sign-in, not the requester's.
    pub fn on_own_sign_in(self) -> bool {
        matches!(self, Self::CodexLogin)
    }

    /// Where this engine reaches the provider, when that is not the engine's own default: for
    /// Claude Code, the provider's Anthropic Messages endpoint (docs/engines-and-providers.md,
    /// "The twelve pairs"). None for Claude Code with Anthropic and Codex with OpenAI, which
    /// use their own defaults. These are not the server's addresses in `providers/`, which
    /// speak Chat Completions.
    pub fn base_url(self, provider: AgentProvider) -> Option<&'static str> {
        match (self, provider) {
            // https://docs.z.ai/devpack/tool/claude: `"ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic"`.
            (Self::ClaudeCode, AgentProvider::Zai) => Some("https://api.z.ai/api/anthropic"),
            // https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration:
            // `https://openrouter.ai/api`, not `…/api/v1` (Claude Code appends `/v1/messages`).
            (Self::ClaudeCode, AgentProvider::OpenRouter) => Some("https://openrouter.ai/api"),
            _ => None,
        }
    }
}

impl AgentProposalKind {
    /// Pushing a branch and opening a pull request happen where the code is. Such a proposal
    /// is shown here and decided in the runner's own app, by a person who has seen the
    /// changes; the runner then says how it went.
    pub fn decided_by_runner(self) -> bool {
        matches!(self, Self::Push | Self::PullRequest)
    }

    /// Whether a project may apply proposals of this kind without a person. Never what leaves
    /// a person's computer, nor a whole set of new issues at once.
    pub fn trustable(self) -> bool {
        !self.decided_by_runner() && self != Self::CreateIssues
    }
}

impl AgentRunState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

impl AgentRunKind {
    /// False for a kind that works on a project rather than on one issue: turning a
    /// description into new issues.
    pub fn needs_issue(self) -> bool {
        !matches!(self, Self::Intake)
    }

    /// Kinds that need no repository, so the server itself can carry them out.
    pub fn server_can_run(self) -> bool {
        matches!(self, Self::Refine | Self::Breakdown | Self::Summarize | Self::Triage | Self::Custom | Self::Intake)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRun {
    pub id: Id,
    /// Null for a project's run (`intake`) until it is given the issue it made.
    pub issue_key: Option<String>,
    /// For a project's run without an issue yet: the first line of what it was asked.
    pub issue_summary: String,
    pub project_key: String,
    /// The epic a person chose for what a project's run proposes.
    pub parent_key: Option<String>,
    pub kind: AgentRunKind,
    /// Extra guidance from the requester; may be empty.
    pub instructions: String,
    pub state: AgentRunState,
    pub requested_by: Id,
    /// False: only the requester's own runners may claim it.
    pub shared: bool,
    /// Who carries it out: "server", or a runner's id.
    pub runner_id: Option<String>,
    pub runner_name: Option<String>,
    pub model: Option<String>,
    /// The engine a runner carries the run out with; only runners that announce it (with the
    /// provider) take the run. `claude-code` for a run that named none.
    pub engine: AgentEngine,
    /// Whose models the run uses: for a run the server holds or carried out, the provider the
    /// server asked; otherwise the provider the run asked its engine to use. Null for a run that
    /// asked none (on a runner: its engine's default provider, Anthropic for Claude Code) and for
    /// a run the server has not got to a model with.
    pub provider: Option<AgentProvider>,
    /// True while the run is queued for an engine and provider that no runner connected now
    /// and given such a run (for a run sent by name, that runner) announces: it waits until one
    /// does. Always false for a run of Claude Code with Anthropic not sent by name, which the
    /// server or any runner may take.
    pub engine_unserved: bool,
    /// "owner/name", for work in code.
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    /// The result in a few sentences (Markdown).
    pub summary: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub cancel_requested: bool,
    pub pending_proposals: i64,
    pub pending_question: bool,
    /// False when the run's runner has nobody at it: its pushes and pull requests are then
    /// decided here rather than in the runner's app. True for the server and for no runner.
    pub runner_interactive: bool,
    /// Whether the runner has uploaded what the thread committed (`GET /runs/{id}/changes`).
    pub has_changes: bool,
    /// The runner this run was sent to by name and waits for; null: any runner that fits.
    pub on_runner: Option<String>,
    pub on_runner_name: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

/// One commit of a run's thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentCommit {
    pub sha: String,
    pub subject: String,
    #[serde(default)]
    pub author: Option<String>,
}

/// One file a run's thread changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentChangedFile {
    pub path: String,
    /// "added", "modified", "deleted" or "renamed".
    pub status: String,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
}

/// What a run's thread has committed, uploaded by its runner so that a person can look
/// before anything is pushed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunChanges {
    /// The commit the thread started from.
    pub base: String,
    /// The thread's last commit.
    pub head: String,
    #[serde(default)]
    pub commits: Vec<AgentCommit>,
    #[serde(default)]
    pub files: Vec<AgentChangedFile>,
    /// A unified diff from `base` to `head`.
    #[serde(default)]
    pub patch: String,
    /// True when the runner cut the diff short.
    #[serde(default)]
    pub truncated: bool,
    /// When it was uploaded; set by the server.
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunEvent {
    pub id: Id,
    pub run_id: Id,
    pub kind: AgentEventKind,
    /// Markdown for message, question and answer; one line for tool and status.
    pub text: String,
    /// Optional details (a command, a file list).
    pub data: Value,
    /// The person, for answers.
    pub actor_id: Option<Id>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentProposal {
    pub id: Id,
    pub run_id: Id,
    pub kind: AgentProposalKind,
    pub payload: Value,
    pub state: AgentProposalState,
    pub decided_by: Option<Id>,
    pub decided_at: Option<String>,
    /// The person's reason, or why applying it failed.
    pub note: Option<String>,
    /// What applying it produced, e.g. `{ keys: ["WEB-31", "WEB-32"] }`.
    pub result: Value,
    /// What the proposal changes, for showing it before it is decided (not part of the
    /// contract's type): see `AgentProposalPreview`. Null when the issue is gone.
    pub preview: Option<AgentProposalPreview>,
}

/// One field a proposal would change, with its value now and after.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentFieldChange {
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// What a proposal would do, against the issue as it is now (or as it was when decided).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentProposalPreview {
    /// Fields that change, the description excepted.
    pub changes: Vec<AgentFieldChange>,
    /// The description line by line, when it changes.
    pub description_diff: Option<Vec<AgentDiffLine>>,
    /// For a transition: whether the project's workflow allows the move.
    pub allowed: Option<bool>,
    /// The type new issues would get: for new issues from a description, the epic's or,
    /// without an epic, the issues'.
    pub issue_type: Option<String>,
    /// For new issues under a new epic: the type the issues under it would get.
    pub child_type: Option<String>,
}

/// A line of a description diff (`hub_core::diff::DiffLine` with the fields readable back).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentDiffLine {
    /// "same", "added" or "removed".
    pub kind: String,
    pub text: String,
}

impl From<DiffLine> for AgentDiffLine {
    fn from(line: DiffLine) -> Self {
        Self { kind: line.kind.as_str().to_string(), text: line.text }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunDetail {
    pub run: AgentRun,
    pub events: Vec<AgentRunEvent>,
    pub proposals: Vec<AgentProposal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunner {
    /// Stable per installation.
    pub id: String,
    pub name: String,
    /// Whose it is; null for a runner that signs in with a credential of its own (TEAM-221).
    pub user_id: Option<Id>,
    pub kinds: Vec<AgentRunKind>,
    /// Project keys it has repositories for; null means any.
    pub projects: Option<Vec<String>>,
    pub version: String,
    pub last_seen_at: String,
    /// Seen in the last two minutes.
    pub online: bool,
    /// False for a runner with nobody at it (a container): see `AgentRun::runner_interactive`.
    pub interactive: bool,
    /// Takes only runs sent to it by name.
    pub pinned_only: bool,
    /// The team's: it takes anyone's runs and works on each with its requester's own keys.
    pub shared: bool,
    /// The engines it runs, each with the providers it can use there; Claude Code with Anthropic
    /// for a runner from before engines.
    pub engines: Vec<AgentRunnerEngine>,
}

text_enum!(
    /// Where the engine, provider and model a run in code starts with in the web's picker came
    /// from (TEAM-39): the person's own default, the project's, or neither (Claude Code with
    /// Anthropic and the organization's default model).
    AgentRunDefaultSource {
        Personal => "personal",
        Project => "project",
        Organization => "organization",
    }
);

/// An engine, a provider and a model to order a run in code with (TEAM-39). A null model is the
/// runner's default: the run names none (`AgentRunPair::default_model` is the one it likely gets).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunChoice {
    pub engine: AgentEngine,
    pub provider: AgentProvider,
    #[serde(default)]
    pub model: Option<String>,
}

/// An engine and provider that work together (docs/engines-and-providers.md), and the model a run
/// for them gets when nobody picks one: the organization's default model of the provider, when the
/// engine can use it, else the provider's own default.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunPair {
    pub engine: AgentEngine,
    pub provider: AgentProvider,
    pub default_model: String,
}

/// What the web's picker of a run in code starts with (TEAM-39): the person's default and the
/// project's as stored (null: none), the one that wins (`resolved`, from `source`), and every
/// pair there is to pick. A default only fills the picker; the server applies none to a run.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunDefaults {
    pub personal: Option<AgentRunChoice>,
    pub project: Option<AgentRunChoice>,
    pub resolved: AgentRunChoice,
    pub source: AgentRunDefaultSource,
    pub pairs: Vec<AgentRunPair>,
}

/// An engine a runner announced, and the providers it can use with it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentRunnerEngine {
    pub engine: AgentEngine,
    pub providers: Vec<AgentProvider>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentModel {
    pub id: String,
    pub name: String,
    /// US dollars per million tokens; null for an OpenRouter model while its catalog has not been
    /// fetched, when only its id is known.
    pub input_price: Option<f64>,
    pub output_price: Option<f64>,
    /// The most tokens the model reads at once, where the provider says: OpenRouter's catalog, or
    /// the documentation of a provider's own models.
    pub context_length: Option<i64>,
    /// Whether the model can call tools; every model offered for runs can.
    pub supports_tools: bool,
    /// When the provider added the model, in Unix seconds, where it says (OpenRouter's catalog);
    /// null for the providers' own lists.
    pub created: Option<i64>,
    /// What the prices are as of: the day they were written down for a provider's own list
    /// (`2026-12-08`), the moment the catalog was fetched for OpenRouter (RFC 3339, UTC); null
    /// for an OpenRouter model known by its id alone.
    pub prices_as_of: Option<String>,
}

/// One model provider of an organization: its key (never the key itself; its hint only to
/// owners), where requests go, and its models.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentProviderSettings {
    pub id: AgentProvider,
    pub name: String,
    pub key_configured: bool,
    pub key_hint: Option<String>,
    pub api_url: String,
    pub default_model: String,
    pub models: Vec<AgentModel>,
}

/// The provider and model one activity uses (TEAM-12). `provider` and `model` are what an owner
/// assigned (null: the organization's default; a null model with a provider: that provider's
/// default model); `effectiveProvider` and `effectiveModel` are who is asked now.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentActivityModel {
    pub activity: AgentActivity,
    pub provider: Option<AgentProvider>,
    pub model: Option<String>,
    pub effective_provider: AgentProvider,
    pub effective_model: String,
    /// The provider assigned has no key any more, so the organization's default is used.
    pub falls_back: bool,
    /// Whether the activity can be carried out now: its provider has a key, this month's cap is
    /// not spent and the instance's administrator allows it.
    pub ready: bool,
    /// Why the instance's administrator does not let the activity run now: the organization's AI
    /// turned off, or its provider or model not one the administrator allows. The settings stay as
    /// they are; runs that would use them are refused with this.
    pub refusal: Option<String>,
}

/// A provider's models after a refresh of its catalog, and how the refresh went.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentModelsRefresh {
    pub models: Vec<AgentModel>,
    pub outcome: AgentCatalogRefresh,
}

/// How the server carries out runs. Everyone may read it (the keys themselves are never
/// returned, and their hints only to owners); owners change it. `keyConfigured` to `models`
/// describe the provider the server uses now, `provider`; `providers` describes each of them.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentSettings {
    pub key_configured: bool,
    pub key_hint: Option<String>,
    pub api_url: String,
    pub default_model: String,
    pub models: Vec<AgentModel>,
    pub provider: AgentProvider,
    pub providers: Vec<AgentProviderSettings>,
    /// The kinds the server carries out itself when a key is configured.
    pub server_kinds: Vec<AgentRunKind>,
    /// The owners' own cap.
    pub monthly_cap_usd: Option<f64>,
    /// The cap that holds: the owners' cap, held under the ceiling of the instance's
    /// administrator, or that ceiling when the owners set none.
    pub effective_cap_usd: Option<f64>,
    pub spent_this_month_usd: f64,
    /// "ready", "no_key", "cap_reached", "ai_off" (the instance's administrator turned the
    /// organization's AI off) or "not_allowed" (the default provider or model is not one the
    /// administrator allows): why the server does or does not take runs.
    pub server_status: String,
    /// What the instance's administrator allows the organization's AI, for its owners to see why
    /// a provider, a model or a cap is not theirs to choose.
    pub limits: hub_core::OrgAiLimits,
    /// An owner lets an exploration's runner have the organization's key (TEAM-27): it then goes,
    /// in plain text, to the computer of whoever runs the job. Off until an owner turns it on, and
    /// (TEAM-12) for the key of the provider explorations asked then: once they ask another, it
    /// reads off and no key goes until an owner agrees again.
    pub explore_key_to_runners: bool,
    /// Each activity's provider and model (TEAM-12), in the order of `AgentActivity::ALL`.
    pub activity_models: Vec<AgentActivityModel>,
}

/// The proposal kinds a project applies without waiting for a person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentTrust {
    pub kinds: Vec<AgentProposalKind>,
}
