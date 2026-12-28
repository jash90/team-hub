//! The runner's view of `docs/agent-runs.md`. The server's own types live in its `agents`
//! module and only serialise, so these read the same JSON; unknown fields are ignored, and a
//! kind or state this version does not know reads as `Other` instead of failing the request.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::git::Committed;
use crate::model::{EventKind, ThreadKind, ThreadState};
use crate::secrets::Secret;

macro_rules! open_enum {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant,)+
            Other,
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ Self::Other => "other" }
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;

                Ok(match text.as_str() { $($text => Self::$variant,)+ _ => Self::Other })
            }
        }
    };
}

open_enum!(RunKind {
    Refine => "refine",
    Breakdown => "breakdown",
    Summarize => "summarize",
    Triage => "triage",
    Implement => "implement",
    Review => "review",
    Custom => "custom",
});
open_enum!(RunState {
    Queued => "queued",
    Claimed => "claimed",
    Running => "running",
    Waiting => "waiting",
    Succeeded => "succeeded",
    Failed => "failed",
    Cancelled => "cancelled",
});
open_enum!(RunEventKind { Message => "message", Tool => "tool", Status => "status", Question => "question", Answer => "answer", Error => "error" });
open_enum!(RunProposalState { Pending => "pending", Approved => "approved", Rejected => "rejected", Failed => "failed" });

/// The kinds a runner with a repository carries out.
pub const RUNNER_KINDS: [RunKind; 3] = [RunKind::Implement, RunKind::Review, RunKind::Custom];

impl RunState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// What a thread's state is called on its run. A queued thread has claimed its run and
    /// not started, which the run already says.
    pub fn of_thread(state: ThreadState) -> Option<Self> {
        match state {
            ThreadState::Queued => None,
            ThreadState::Running => Some(Self::Running),
            ThreadState::Waiting => Some(Self::Waiting),
            ThreadState::Done => Some(Self::Succeeded),
            ThreadState::Failed => Some(Self::Failed),
            ThreadState::Stopped => Some(Self::Cancelled),
        }
    }
}

impl RunKind {
    pub fn of_thread(kind: ThreadKind) -> Self {
        match kind {
            ThreadKind::Implement => Self::Implement,
            ThreadKind::Review => Self::Review,
            ThreadKind::Analyse | ThreadKind::Custom => Self::Custom,
        }
    }

    pub fn thread_kind(self) -> ThreadKind {
        match self {
            Self::Implement => ThreadKind::Implement,
            Self::Review => ThreadKind::Review,
            _ => ThreadKind::Custom,
        }
    }
}

impl RunEventKind {
    pub fn of_thread(kind: EventKind) -> Self {
        match kind {
            EventKind::Message => Self::Message,
            EventKind::Tool => Self::Tool,
            EventKind::Status => Self::Status,
            EventKind::Question => Self::Question,
            EventKind::Answer => Self::Answer,
            EventKind::Error => Self::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRun {
    pub id: i64,
    pub issue_key: String,
    #[serde(default)]
    pub issue_summary: String,
    #[serde(default)]
    pub project_key: String,
    pub kind: RunKind,
    #[serde(default)]
    pub instructions: String,
    pub state: RunState,
    #[serde(default)]
    pub requested_by: i64,
    #[serde(default)]
    pub shared: bool,
    #[serde(default)]
    pub runner_id: Option<String>,
    #[serde(default)]
    pub runner_name: Option<String>,
    /// The runner the run was sent to by name; none: any runner that fits (docs/runners.md).
    #[serde(default)]
    pub on_runner: Option<String>,
    #[serde(default)]
    pub on_runner_name: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// The engine the run is for (docs/sidecar-protocol.md); none, as from a server that knows
    /// no engines: the default one. This runner refuses a run for an engine it has no helper for.
    #[serde(default)]
    pub engine: Option<String>,
    /// The provider the run asked its engine to use (docs/agent-runs.md); none, as from a server
    /// that knows no engines or for a run that asked none: the engine's own (Anthropic for Claude
    /// Code). The thread keeps it for its turns.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pull_request_url: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub input_tokens: Option<i64>,
    #[serde(default)]
    pub output_tokens: Option<i64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub pending_proposals: i64,
    #[serde(default)]
    pub pending_question: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEvent {
    pub id: i64,
    #[serde(default)]
    pub run_id: i64,
    pub kind: RunEventKind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub actor_id: Option<i64>,
    #[serde(default)]
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunProposal {
    pub id: i64,
    #[serde(default)]
    pub run_id: i64,
    pub kind: String,
    #[serde(default)]
    pub payload: Value,
    pub state: RunProposalState,
    #[serde(default)]
    pub decided_by: Option<i64>,
    #[serde(default)]
    pub decided_at: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunDetail {
    pub run: AgentRun,
    #[serde(default)]
    pub events: Vec<RunEvent>,
    #[serde(default)]
    pub proposals: Vec<RunProposal>,
}

/// The provider a run uses when it asked for none: its engine's own (Codex: OpenAI; Claude Code
/// and a run from a server that knows no engines: Anthropic), as `AgentEngine::default_provider`
/// on the server.
pub fn run_provider(engine: Option<&str>, provider: Option<&str>) -> String {
    match provider.map(str::trim).filter(|provider| !provider.is_empty()) {
        Some(provider) => provider.to_string(),
        None if matches!(engine.map(str::trim), Some(crate::policy::CODEX_ENGINE | crate::policy::CODEX_LOGIN_ENGINE)) => "openai".to_string(),
        None => "anthropic".to_string(),
    }
}

/// The requester's key for the provider of the run a shared runner took (`modelKey`, TEAM-34):
/// the server sends that one provider's key and no other.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelKey {
    pub provider: String,
    pub api_key: Secret,
    /// Where the run's engine reaches the provider; none: the engine's default
    /// (`providers::default_base_url`). The Claude Code helper is pointed there for that run alone.
    #[serde(default)]
    pub base_url: Option<String>,
}

/// Whose name the commits made for a run carry (`commitAuthor`, docs/runners.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CommitAuthor {
    pub name: String,
    pub email: String,
}

impl CommitAuthor {
    /// For a run whose server says nobody (one from before TEAM-225): git refuses a commit of nobody's.
    pub fn team_hub() -> Self {
        Self { name: "TeamHub".to_string(), email: "team-hub@localhost".to_string() }
    }

    /// Whether git takes it: a name of nothing but what git leaves out of one is no name to it.
    pub fn is_usable(&self) -> bool {
        let something = |text: &str| text.chars().any(|character| !character.is_control() && !" .,:;<>\"\\'".contains(character));

        something(&self.name) && something(&self.email) && !format!("{}{}", self.name, self.email).contains('\0')
    }

    /// The variables git reads it from. They count more than any configuration, `git -c` included, so an
    /// agent that commits in its shell signs with it too, and not with a name of its own making.
    pub fn variables(&self) -> [(&'static str, &str); 4] {
        [("GIT_AUTHOR_NAME", &self.name), ("GIT_AUTHOR_EMAIL", &self.email), ("GIT_COMMITTER_NAME", &self.name), ("GIT_COMMITTER_EMAIL", &self.email)]
    }
}

/// What a headless runner is given with the work it claims (docs/runners.md): the
/// requester's model key for the run's provider on a shared runner, and on any headless
/// runner a GitHub token for the work (its owner's own on a runner of their own working for
/// them, else one for the work's repository alone). Held in memory for that work only.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkKeys {
    /// The requester's Anthropic key, as a server from before TEAM-34 sends it (and a newer one
    /// too, for an Anthropic run).
    #[serde(default)]
    pub anthropic_api_key: Option<Secret>,
    #[serde(default)]
    pub model_key: Option<ModelKey>,
    #[serde(default, rename = "githubToken")]
    pub git_token: Option<Secret>,
    /// When `git_token` stops working (RFC 3339); none for a token that does not expire.
    #[serde(default, rename = "githubTokenExpiresAt")]
    pub git_token_expires_at: Option<String>,
    /// Where the work's repository is cloned from, e.g. `https://github.com`; none: where the
    /// runner was set up to clone from (`RUNNER_GIT_BASE`).
    #[serde(default)]
    pub git_base: Option<String>,
    /// Who asked for the run, as its commits name them; none from a server that does not say.
    #[serde(default)]
    pub commit_author: Option<CommitAuthor>,
}

impl WorkKeys {
    /// The key for a run with `provider`: the one the server sent for exactly that provider, or,
    /// from a server that sends no `modelKey`, its `anthropicApiKey` for an Anthropic run. Never
    /// another provider's key.
    pub fn model_key_for(&self, provider: &str) -> Option<&Secret> {
        match &self.model_key {
            Some(key) => (key.provider == provider).then_some(&key.api_key),
            None if provider == "anthropic" => self.anthropic_api_key.as_ref(),
            None => None,
        }
    }

    /// `model_key_for`, with the provider and the address it came with: what the helper of a
    /// run with `provider` is given. An `anthropicApiKey` alone, as a server from before TEAM-34
    /// sends it, is an Anthropic key with no address.
    pub fn run_key(&self, provider: &str) -> Option<ModelKey> {
        match &self.model_key {
            Some(key) => (key.provider == provider).then(|| key.clone()),
            None => self.model_key_for(provider).map(|api_key| ModelKey { provider: provider.to_string(), api_key: api_key.clone(), base_url: None }),
        }
    }

    /// What git is given for the work: its address, and its token.
    pub fn git(&self) -> crate::repos::WorkGit {
        crate::repos::WorkGit::new(self.git_base.as_deref(), self.git_token.clone())
    }

    /// Whether the GitHub token runs out within `margin` of `now`, so that a new one is asked
    /// for before git uses it. An expiry that cannot be read counts as running out.
    pub fn git_token_expiring(&self, now: chrono::DateTime<chrono::Utc>, margin: chrono::Duration) -> bool {
        self.git_token_expires_at
            .as_deref()
            .is_some_and(|at| chrono::DateTime::parse_from_rfc3339(at).map_or(true, |at| at.with_timezone(&chrono::Utc) - now <= margin))
    }
}

/// The answer to a claim: the run, and for a headless runner what it works with.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ClaimedRun {
    #[serde(flatten)]
    pub detail: AgentRunDetail,
    #[serde(default)]
    pub credentials: Option<WorkKeys>,
}

/// `POST /issues/{key}/runs`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRun {
    pub kind: RunKind,
    pub instructions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    pub shared: bool,
    /// This app's runner: the run is created already claimed by it, so that no other
    /// runner of the same person can take it first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner_id: Option<String>,
    /// Another runner to send the run to: it stays queued for that runner alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_runner: Option<String>,
    /// The engine and provider the run is for, as the thread it is made for runs (TEAM-113): a
    /// thread of Codex said more to after its run ended goes on with Codex, and its new run must
    /// say so. None, as before engines, for the default engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// `PATCH /runs/{id}`: only what changed is sent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<RunState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl RunPatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The fields of `self` that differ from what was last sent.
    pub fn changed_since(&self, sent: &RunPatch) -> RunPatch {
        fn pick<T: PartialEq + Clone>(now: &Option<T>, before: &Option<T>) -> Option<T> {
            if now.is_some() && now != before {
                now.clone()
            } else {
                None
            }
        }

        RunPatch {
            state: pick(&self.state, &sent.state),
            summary: pick(&self.summary, &sent.summary),
            branch: pick(&self.branch, &sent.branch),
            pull_request_url: pick(&self.pull_request_url, &sent.pull_request_url),
            model: pick(&self.model, &sent.model),
            input_tokens: pick(&self.input_tokens, &sent.input_tokens),
            output_tokens: pick(&self.output_tokens, &sent.output_tokens),
            cost_usd: pick(&self.cost_usd, &sent.cost_usd),
        }
    }
}

/// The contract's limit on the diff sent with a run's changes.
pub const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangedCommit {
    pub sha: String,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    /// `added`, `modified`, `deleted` or `renamed`.
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
}

/// `PUT /runs/{id}/changes`: what a headless runner's thread has committed, for a person to
/// look at on the web before anything is pushed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunChanges {
    pub base: String,
    pub head: String,
    pub commits: Vec<ChangedCommit>,
    pub files: Vec<ChangedFile>,
    pub patch: String,
    pub truncated: bool,
}

impl RunChanges {
    /// The commits and the diff between `base` and `head`. A diff past the limit is cut at
    /// the end of a line; the list of files stays whole.
    pub fn of(base: &str, head: &str, committed: Committed) -> Self {
        let truncated = committed.patch.len() > MAX_PATCH_BYTES;
        let mut patch = committed.patch;

        if truncated {
            let mut end = MAX_PATCH_BYTES;

            while !patch.is_char_boundary(end) {
                end -= 1;
            }

            patch.truncate(patch[..end].rfind('\n').map_or(end, |line_end| line_end + 1));
        }

        Self {
            base: base.to_string(),
            head: head.to_string(),
            commits: committed
                .commits
                .into_iter()
                .map(|commit| ChangedCommit {
                    sha: commit.sha,
                    subject: commit.subject,
                    author: Some(commit.author).filter(|author| !author.is_empty()),
                })
                .collect(),
            files: committed
                .files
                .into_iter()
                .map(|file| ChangedFile { path: file.path, status: file.status, additions: file.additions, deletions: file.deletions })
                .collect(),
            patch,
            truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(credentials: serde_json::Value) -> WorkKeys {
        serde_json::from_value(credentials).unwrap()
    }

    #[test]
    fn the_key_for_a_run_is_the_one_sent_for_its_provider_and_never_another_providers() {
        // TEAM-34: the provider-neutral shape, with the old field beside it for an Anthropic run.
        let anthropic = keys(serde_json::json!({
            "anthropicApiKey": "sk-ant-1", "modelKey": { "provider": "anthropic", "apiKey": "sk-ant-1" }, "githubToken": "ghs_1"
        }));
        assert_eq!(anthropic.model_key_for("anthropic").map(Secret::expose), Some("sk-ant-1"));
        assert_eq!(anthropic.model_key_for("zai"), None);

        // Another provider's key, with its address: kept for that provider alone.
        let zai = keys(serde_json::json!({ "modelKey": { "provider": "zai", "apiKey": "zai-1", "baseUrl": "https://api.z.ai/api/anthropic" } }));
        assert_eq!(zai.model_key.as_ref().and_then(|key| key.base_url.as_deref()), Some("https://api.z.ai/api/anthropic"));
        assert_eq!(zai.model_key_for("zai").map(Secret::expose), Some("zai-1"));
        assert_eq!(zai.model_key_for("anthropic"), None, "a Z.AI key is never an Anthropic one");

        // A server from before TEAM-34 sends `anthropicApiKey` alone.
        let old = keys(serde_json::json!({ "anthropicApiKey": "sk-ant-old", "githubToken": "ghs_1" }));
        assert_eq!(old.model_key_for("anthropic").map(Secret::expose), Some("sk-ant-old"));
        assert_eq!(old.model_key_for("openai"), None);

        // What the helper is given: the key with its provider and its address, never another's.
        let given = zai.run_key("zai").unwrap();

        assert_eq!((given.provider.as_str(), given.api_key.expose(), given.base_url.as_deref()), ("zai", "zai-1", Some("https://api.z.ai/api/anthropic")));
        assert_eq!(zai.run_key("openrouter"), None);
        assert_eq!(old.run_key("anthropic").map(|key| (key.provider, key.base_url)), Some(("anthropic".to_string(), None)));
        assert_eq!(old.run_key("zai"), None, "an old server's Anthropic key is never another provider's");

        // The key stays hidden in what is printed.
        assert!(!format!("{zai:?}").contains("zai-1"));
    }

    #[test]
    fn a_run_that_asks_for_no_provider_uses_its_engines_own() {
        assert_eq!(run_provider(None, None), "anthropic");
        assert_eq!(run_provider(Some("claude-code"), None), "anthropic");
        assert_eq!(run_provider(Some("codex"), None), "openai");
        assert_eq!(run_provider(Some("codex-login"), None), "openai", "Codex on the person's own sign-in is OpenAI too");
        assert_eq!(run_provider(Some("claude-code"), Some("zai")), "zai");
        assert_eq!(run_provider(Some("claude-code"), Some(" ")), "anthropic");
    }

    #[test]
    fn a_run_reads_from_the_contracts_json_and_survives_fields_and_kinds_it_does_not_know() {
        let json = serde_json::json!({
            "run": {
                "id": 7, "issueKey": "WEB-12", "issueSummary": "Login", "projectKey": "WEB", "kind": "translate", "instructions": "",
                "state": "claimed", "requestedBy": 1, "shared": false, "runnerId": "r1", "runnerName": "Desktop", "model": null, "repo": "acme/web",
                "branch": null, "pullRequestUrl": null, "summary": null, "inputTokens": null, "outputTokens": null, "costUsd": null,
                "cancelRequested": false, "pendingProposals": 0, "pendingQuestion": false, "createdAt": "2026-11-13T10:00:00Z",
                "startedAt": null, "finishedAt": null, "somethingNew": 1
            },
            "events": [{ "id": 1, "runId": 7, "kind": "answer", "text": "yes", "data": null, "actorId": 1, "at": "2026-11-13T10:01:00Z" }],
            "proposals": []
        });
        let detail: AgentRunDetail = serde_json::from_value(json).unwrap();

        assert_eq!(detail.run.kind, RunKind::Other);
        assert_eq!(detail.run.state, RunState::Claimed);
        assert_eq!(detail.events[0].kind, RunEventKind::Answer);
    }

    #[test]
    fn a_patch_sends_only_what_changed() {
        let sent = RunPatch { state: Some(RunState::Running), branch: Some("feature/WEB-1".into()), ..Default::default() };
        let now =
            RunPatch { state: Some(RunState::Succeeded), branch: Some("feature/WEB-1".into()), summary: Some("Done".into()), ..Default::default() };
        let patch = now.changed_since(&sent);

        assert_eq!(serde_json::to_value(&patch).unwrap(), serde_json::json!({ "state": "succeeded", "summary": "Done" }));
        assert!(now.changed_since(&now).is_empty());
    }

    #[test]
    fn a_long_diff_is_cut_at_a_line_and_says_so() {
        let line = "+żółw ".repeat(100) + "\n";
        let patch = line.repeat(MAX_PATCH_BYTES / line.len() + 10);
        let changes = RunChanges::of("a", "b", Committed { commits: Vec::new(), files: Vec::new(), patch: patch.clone() });

        assert!(changes.truncated);
        assert!(changes.patch.len() <= MAX_PATCH_BYTES && changes.patch.ends_with('\n'));
        assert!(patch.starts_with(&changes.patch));

        let short = RunChanges::of("a", "b", Committed { commits: Vec::new(), files: Vec::new(), patch: "diff\n".into() });

        assert_eq!((short.truncated, short.patch.as_str()), (false, "diff\n"));
    }
}
