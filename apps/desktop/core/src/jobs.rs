//! Test jobs (docs/e2e-jobs.md): a headless runner checks a repository out, runs its e2e
//! suite with recording on, and sends the report and the files it names back.
//!
//! A job runs the repository's own code, so it is kept apart from the runner: a folder of
//! its own (not a thread's working tree, and with a repository that holds one commit and no
//! way back to the runner's clone), an environment made from nothing, a process group of its
//! own, and, when the runner is root, another user who can read neither the runner's state
//! nor its clones. One job runs at a time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::api::HubClient;
use crate::app::Core;
use crate::claude_login::{ClaudeBridge, ClaudeLogin};
use crate::codex_login::{CodexSignIn, E2eCredentials};
use crate::config::Paths;
use crate::error::{CoreError, CoreResult};
use crate::git;
use crate::headless::Folders;
use crate::model::SandboxState;
use crate::recording_compression;
use crate::recording_upload;
use crate::runner::say;
use crate::repos::WorkGit;
use crate::runs::WorkKeys;
use crate::sign_in_pause::rfc3339;
use crate::suites::{self, is_inside_path, shown, Suite};
use crate::threads::kill_group;
use crate::video_stash::{self, VideoStash};

/// The server cuts a log line here; the runner does not send more.
const MAX_LINE: usize = 2000;
/// More lines than this waiting to be sent means the suite prints faster than anyone reads.
const MAX_WAITING_LINES: usize = 1000;
/// What one file of a run, and the files of one run together, may take on a server that hands no
/// limits with the job (one from before they were the operator's to set): its fixed ones then.
const MAX_ARTIFACT_BYTES: u64 = 200 * 1024 * 1024;
const MAX_RUN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_REPORT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TIMEOUT_MINUTES: u64 = 240;
const DEFAULT_OUTPUT: &str = ".e2e";
const REPORT_FILE: &str = "report.json";
const TRACE_PAGE: &str = "trace.md";
/// The config an exploration runs with, written beside the suite's own (docs/e2e-jobs.md →
/// "Exploring the app").
pub const EXPLORE_CONFIG: &str = "e2e.team-hub-explore.config.ts";
/// The steps an exploration takes at most and its time limit in ms, as `e2e explore --max-steps`
/// and `--timeout` take them (`STEP_BOUNDS` and `TIMEOUT_BOUNDS` of e2e 0.26's
/// `dist/explore/bounds.js`, TEAM-133).
const EXPLORE_STEPS: std::ops::RangeInclusive<i64> = 1..=100;
const EXPLORE_TIMEOUT_MS: std::ops::RangeInclusive<i64> = 180_000..=7_200_000;
/// What a job whose exploration has a time limit of its own gets beyond it, for cloning, installing
/// and uploading.
const EXPLORE_MARGIN_MINUTES: u64 = 15;
/// The config the tests made from an exploration are verified with, written beside the suite's own
/// (docs/e2e-jobs.md → "Scenarios from an exploration").
pub const SCENARIOS_CONFIG: &str = "e2e.team-hub-scenarios.config.ts";
/// The config a scenario composed in team-hub runs with, written beside team-hub's own suite's
/// (docs/e2e-jobs.md → "Running a scenario").
pub const SCENARIO_RUN_CONFIG: &str = "e2e.team-hub-scenario-run.config.ts";
/// The test of a scenario composed in team-hub, among the files of team-hub's own suite: the one name
/// the server gives it (`hub_mod_e2e::library_test::TEST_FILE`).
pub const SCENARIO_RUN_FILE: &str = "tests/scenario.e2e.ts";
/// The folder of team-hub's own suite a scenario's test files go into (TEAM-89, docs/e2e-jobs.md →
/// "Test files"): its upload steps name `fixtures/<name>` (`hub_mod_e2e::library_test::FIXTURES`). Not
/// hidden: e2e's upload tool refuses hidden paths.
pub const FIXTURES: &str = "fixtures";
/// The test files one scenario's run is handed, at most (`hub_mod_e2e::library_test::MAX_TEST_FILES`), and
/// the largest one (the server takes 25 MB).
const MAX_TEST_FILES: usize = 64;
const MAX_TEST_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// The files of tests one job verifies, at most, and what they hold together.
const MAX_SCENARIO_FILES: usize = 16;
const MAX_SCENARIO_BYTES: usize = 1024 * 1024;
/// The environment variable of `e2e explore` that holds the organization's model key, and only
/// that process's (docs/e2e-jobs.md → "Exploring the app").
pub const MODEL_KEY_VARIABLE: &str = "TEAM_HUB_MODEL_KEY";
/// The environment variable of `e2e explore` that holds the requester's own Codex (ChatGPT) sign-in
/// as e2e's credentials (`E2eCredentials`), and only that process's, for an exploration on it
/// (TEAM-134, docs/e2e-jobs.md → "The model and its key"): e2e reads it in place of its `oauth.json`.
pub const OAUTH_CREDENTIALS_VARIABLE: &str = "E2E_OAUTH_CREDENTIALS";
/// The name the config of an exploration on the requester's Codex sign-in registers the sign-in's
/// access token under, as one of the run's e2e secrets, so that e2e redacts it from the start.
pub const CODEX_ACCESS_SECRET: &str = "TEAM_HUB_CODEX_ACCESS_TOKEN";
/// The model an exploration on the requester's Codex sign-in takes when it names none (the server's
/// `hub_mod_e2e::jobs::DEFAULT_CODEX_MODEL`).
pub const DEFAULT_CODEX_MODEL: &str = "gpt-6.3-astra";
/// The packages `chatgpt()` of e2e needs: `ai` for e2e's agent, and `@ai-sdk/openai`, which
/// `e2e/oauth/chatgpt` imports itself, so that it has to be found from e2e's own folder.
const CODEX_LOGIN_PACKAGES: [&str; 2] = ["ai", "@ai-sdk/openai"];
/// What an exploration's config prints when the suite's e2e has no `e2e/oauth/chatgpt`.
const NO_CHATGPT_SAID: &str = "[runner] The suite's e2e has no e2e/oauth/chatgpt, which exploring on a Codex sign-in needs";
/// Why such an exploration then failed.
pub const NO_CHATGPT: &str = "Exploring on a Codex sign-in needs an e2e in the suite that has e2e/oauth/chatgpt (0.25 or newer).";
/// What an exploration's config prints, once, when the Codex sign-in answers that its usage limit is
/// reached (TEAM-156), followed by when it resets (seconds since the epoch) or "unknown".
const USAGE_LIMIT_SAID: &str = "[runner] Codex usage limit; resets at ";
/// e2e's code for an error of the model's provider, which for the ChatGPT usage limit carries the
/// provider's message alone ("The usage limit has been reached"), with no reset time.
const PROVIDER_FAILED: &str = "MODEL_PROVIDER_FAILED";
/// Why an exploration on its requester's Codex sign-in was given back to the queue (TEAM-156).
pub const USAGE_LIMIT_GIVEN_BACK: &str =
    "The Codex (ChatGPT) sign-in it explores on reached its usage limit before the exploration could report: it is taken again once the limit resets";
/// The executor of an exploration on its requester's own Claude subscription (TEAM-157), written beside
/// its config: an e2e `StepExecutor` whose model the desktop app's Claude helper runs (`claude_login`).
pub const CLAUDE_EXECUTOR_FILE: &str = "team-hub-claude-executor.mjs";
const CLAUDE_EXECUTOR: &str = include_str!("claude_executor.mjs");
/// The secret the config registers the Claude helper's token as, so that e2e redacts it.
pub const CLAUDE_TOKEN_SECRET: &str = "TEAM_HUB_CLAUDE_BRIDGE_TOKEN";
/// What an exploration's config prints when the suite's e2e cannot run a custom executor in explore.
const NO_CLAUDE_AGENT_SAID: &str = "[runner] The suite's e2e cannot explore with a custom executor, which exploring on a Claude subscription needs";
/// Why such an exploration then failed.
pub const NO_CLAUDE_AGENT: &str = "Exploring on a Claude subscription needs e2e 0.26 or newer in the suite (an executor with extend and answer, and e2e/agent's createGrammarTools, createVerdictTool and createProjectTools).";
/// Why an exploration on its requester's Claude subscription was given back to the queue (TEAM-157).
pub const CLAUDE_USAGE_LIMIT_GIVEN_BACK: &str =
    "The Claude subscription it explores on reached its usage limit before the exploration could report: it is taken again once the limit resets";
/// Why a batch of the tests made from an exploration on that subscription was given back (TEAM-163).
pub const CLAUDE_USAGE_LIMIT_GIVEN_BACK_BATCH: &str =
    "The Claude subscription it verifies on reached its usage limit before the batch could report: the batch is verified again once the limit resets";
/// Why the report of a batch of the tests made from an exploration was not sent (TEAM-163): the Claude
/// subscription they run on reached its usage limit during the batch. The tests it cut short would be
/// left out for good, so the job is given back and the batch is verified again once the limit resets.
pub const CLAUDE_LIMIT_DURING_BATCH: &str =
    "The Claude subscription reached its usage limit while the tests were verified: their report is not sent, so that the tests it cut short are not left out; the batch is verified again once the limit resets.";
/// Why an exploration ended without its report: the usage limit of the requester's sign-in came first.
pub const USAGE_LIMIT_BEFORE_ANY_STEP: &str = "The usage limit of the sign-in it explores on was reached before the exploration explored anything.";
/// The AI SDK packages an exploration with the organization's model needs: `ai`, which e2e itself
/// loads for its built-in agent, and the provider package each model is built with
/// (`JobModel::package`): `@ai-sdk/anthropic` for "messages", `@ai-sdk/openai` for OpenAI (its
/// Responses API, TEAM-115) and `@ai-sdk/openai-compatible` for any other "chat" provider. Pinned to
/// the versions e2e 0.26.1 is built and tested with (the devDependencies of its package.json), which
/// fit each other (one `@ai-sdk/provider` 4.0.39 and `@ai-sdk/provider-utils` 5.0.86 for all) and
/// e2e's optional peer ranges (`ai` ^7, `@ai-sdk/anthropic` ^4, `@ai-sdk/openai-compatible` ^3).
pub const MODEL_PACKAGES: [(&str, &str); 4] =
    [("ai", "7.0.186"), ("@ai-sdk/anthropic", "4.0.112"), ("@ai-sdk/openai-compatible", "3.0.97"), ("@ai-sdk/openai", "4.0.126")];
/// How long installing them may take.
const MODEL_PACKAGES_TIMEOUT: Duration = Duration::from_secs(600);
/// What team-hub's own e2e suite is made of (TEAM-24, docs/e2e-jobs.md → "Without a suite in the
/// repository"): e2e and its web engine, pinned as the server's scaffold pins them in its
/// package.json (`hub_mod_e2e::scaffold::PACKAGES`), and the model's packages above.
pub const SUITE_PACKAGES: [(&str, &str); 6] =
    [("e2e", "0.26.1"), ("@e2e-dev/web", "0.17.2"), MODEL_PACKAGES[0], MODEL_PACKAGES[1], MODEL_PACKAGES[2], MODEL_PACKAGES[3]];
/// Where team-hub's own suite is made in a job's folder: beside the checkout (`src`), not in it.
pub const OWN_SUITE: &str = "suite";
/// The config file of team-hub's own suite.
const OWN_SUITE_CONFIG: &str = "e2e.config.ts";
/// The variable team-hub's own suite reads the address of the app from: a job in it gets the address
/// it was asked for there, unless the project's variables set it. A suite of the repository's own
/// gets nothing of the kind, whatever it reads that variable for.
pub const APP_URL_VARIABLE: &str = "APP_URL";
/// The files of team-hub's own suite one job is handed, at most, and what they hold together.
const MAX_SCAFFOLD_FILES: usize = 32;
const MAX_SCAFFOLD_BYTES: usize = 512 * 1024;
/// What an exploration's config prints when the suite's own model wins over the organization's.
const SUITE_MODEL_SAID: &str = "[runner] Model: the suite's own model";
/// What the config of an exploration says once it handed the agent the brief of earlier runs (TEAM-29).
const BRIEF_HANDED_SAID: &str = "[runner] The agent's instructions hold what team-hub knows from earlier explorations";
/// What it says when the suite's agent has an executor of its own, which takes no instructions.
const BRIEF_NOT_HANDED_SAID: &str =
    "[runner] The suite's agent has an executor of its own, which takes no instructions: it explores without what team-hub knows from earlier explorations";
/// Set by a suite that brings its own browser: nothing is downloaded then.
const OWN_BROWSER_VARIABLE: &str = "CHROMIUM_EXECUTABLE";
const BROWSERS_VARIABLE: &str = "PLAYWRIGHT_BROWSERS_PATH";

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("valid regex"));

/// `E2eJob`, as far as a runner reads it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestJob {
    pub id: i64,
    pub project_key: String,
    #[serde(default)]
    pub state: String,
    /// Empty for an exploration of a project that has only an app: nothing is checked out.
    #[serde(default)]
    pub repo: String,
    #[serde(rename = "ref", default)]
    pub reference: String,
    /// "run" runs the suite; "list" only lists its tests; "explore" explores the app toward a
    /// goal (`e2e explore`). A server from before kinds sends none.
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub filter: Option<String>,
    /// What an exploration is to find out, as the person typed it.
    #[serde(default)]
    pub goal: Option<String>,
    /// The address an exploration opens.
    #[serde(default)]
    pub app_url: Option<String>,
    /// The session an exploration starts signed in as (`e2e explore --session`).
    #[serde(default)]
    pub session: Option<String>,
    /// The model an exploration asked for: the organization's (whose model goes with the claim), or,
    /// with `model_source` "codex-login", the Codex model it explores with on its requester's sign-in.
    #[serde(default)]
    pub model: Option<String>,
    /// "codex-login": an exploration on its requester's own Codex (ChatGPT) sign-in, which this desktop
    /// app holds (TEAM-134); none: the organization's model, or the suite's own.
    #[serde(default)]
    pub model_source: Option<String>,
    /// The steps an exploration takes at most (`e2e explore --max-steps`, 1 to 100, TEAM-133); none:
    /// e2e's default, 8.
    #[serde(default)]
    pub max_steps: Option<i64>,
    /// An exploration's time limit in ms (`e2e explore --timeout`, 180000 to 7200000, TEAM-133);
    /// none: e2e's default, 600000.
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    /// The suite's folder for a run of tests picked from a listing (docs/e2e-jobs.md →
    /// "Finding the suites"); none: the suite is found on the commit.
    #[serde(default)]
    pub suite: Option<String>,
    #[serde(default)]
    pub video: String,
    #[serde(default)]
    pub trace: String,
    #[serde(default)]
    pub cancel_requested: bool,
}

fn default_kind() -> String {
    "run".to_string()
}

impl TestJob {
    pub fn lists_tests(&self) -> bool {
        self.kind == "list"
    }

    pub fn explores(&self) -> bool {
        self.kind == "explore"
    }

    /// The job verifies the tests made from an exploration (`scenarios`, TEAM-30).
    pub fn verifies_scenarios(&self) -> bool {
        self.kind == "scenarios"
    }

    /// The job runs a scenario composed in team-hub of the steps of the project's library, in
    /// team-hub's own suite (`scenario-run`, TEAM-84).
    pub fn runs_scenario(&self) -> bool {
        self.kind == "scenario-run"
    }

    /// An exploration on its requester's own Codex (ChatGPT) sign-in (TEAM-134).
    pub fn on_codex_login(&self) -> bool {
        self.explores() && self.model_source.as_deref() == Some(crate::codex_login::ENGINE)
    }

    /// An exploration on its requester's own Claude subscription (TEAM-157), or the tests made from one
    /// verified on it (TEAM-163).
    pub fn on_claude_login(&self) -> bool {
        (self.explores() || self.verifies_scenarios()) && self.model_source.as_deref() == Some(crate::claude_login::MODEL_SOURCE)
    }

    /// Its tests or exploration take agent steps: the organization's model goes with it.
    fn takes_model(&self) -> bool {
        self.explores() || self.verifies_scenarios() || self.runs_scenario()
    }

    /// It checks a repository out: every job but an exploration of a project with only an app.
    pub fn has_repository(&self) -> bool {
        !self.repo.trim().is_empty()
    }
}

fn default_install() -> String {
    "npm ci".to_string()
}

fn default_timeout() -> u64 {
    30
}

impl TestJob {
    /// A person asked for the job to stop. A job that is held is only marked; the answer to
    /// the runner's next write says so, by the mark or by the state it has then.
    fn is_called_off(&self) -> bool {
        self.cancel_requested || self.state == "cancelled"
    }
}

/// A write to a job that has already ended is answered 409: it is over, whoever ended it.
fn is_over(error: &CoreError) -> bool {
    matches!(error, CoreError::Api { status: 409, .. })
}

/// `E2eSettings` with the values of the secrets, as the claim hands them out.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSettings {
    #[serde(default)]
    pub directory: String,
    #[serde(default = "default_install")]
    pub install_command: String,
    /// No command is set: pick one from the lockfile where the dependencies go.
    #[serde(default)]
    pub install_auto: bool,
    #[serde(default)]
    pub run_args: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    #[serde(default = "default_timeout")]
    pub timeout_minutes: u64,
}

impl std::fmt::Debug for JobSettings {
    /// Secrets are shown by name only.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobSettings")
            .field("directory", &self.directory)
            .field("install_command", &self.install_command)
            .field("install_auto", &self.install_auto)
            .field("run_args", &self.run_args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .field("timeout_minutes", &self.timeout_minutes)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ClaimedJob {
    pub job: TestJob,
    pub settings: JobSettings,
    /// For a shared runner: the keys of the person the job runs for.
    #[serde(default)]
    pub credentials: Option<WorkKeys>,
    /// For an exploration, and for the tests made from one: the organization's model and key, when
    /// an owner set one in team-hub (a server from before TEAM-27 sends none).
    #[serde(default)]
    pub model: Option<JobModel>,
    /// For a `scenarios` job: the files of tests to verify.
    #[serde(default)]
    pub scenarios: Option<JobScenarios>,
    /// For an exploration and a `scenarios` job: team-hub's own suite, made when the repository has
    /// no suite or there is no repository (a server from before TEAM-24 sends none).
    #[serde(default)]
    pub scaffold: Option<JobScaffold>,
    /// For a scenario's run whose upload steps use test files (TEAM-89): each file to download to
    /// `fixtures/<name>` of team-hub's own suite before the run.
    #[serde(default, rename = "testFiles")]
    pub test_files: Vec<JobTestFile>,
    /// For an exploration: what earlier runs of the project left (TEAM-29), which the agent starts
    /// with as instructions (`explore_config`). A server from before TEAM-29 sends none, nor does one
    /// for an exploration asked without it.
    #[serde(default)]
    pub brief: Option<String>,
    /// What one file of the run, and the run's files together, may take in the job's project, as the
    /// instance's operator set them (docs/e2e-jobs.md → "Artifacts"). A server from before sends none:
    /// its fixed 200 MB and 2 GB then.
    #[serde(default, rename = "artifactLimits")]
    pub artifact_limits: ArtifactLimits,
}

/// What the server takes of a run's files (`artifactLimits` of a claim): the most one file may take,
/// and all of them together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactLimits {
    pub max_file_bytes: u64,
    pub max_run_bytes: u64,
}

impl Default for ArtifactLimits {
    fn default() -> Self {
        Self { max_file_bytes: MAX_ARTIFACT_BYTES, max_run_bytes: MAX_RUN_BYTES }
    }
}

impl ArtifactLimits {
    /// Why a file of `size` bytes is left out of a run whose files sent so far take `sent` bytes,
    /// for the job's log; `None` when the server would take it.
    pub fn left_out(&self, path: &str, size: u64, sent: u64) -> Option<String> {
        let megabytes = |bytes: u64| bytes / (1024 * 1024);

        if size > self.max_file_bytes {
            return Some(format!("[runner] {path} is left out: {} MB is more than one file may take ({} MB)", megabytes(size), megabytes(self.max_file_bytes)));
        }

        if sent.saturating_add(size) > self.max_run_bytes {
            return Some(format!("[runner] {path} is left out: {} MB is past what a run may hold ({} MB)", megabytes(size), megabytes(self.max_run_bytes)));
        }

        None
    }
}

/// A test file a scenario's run is handed (docs/e2e-jobs.md → "Test files"): downloaded from
/// `GET /jobs/{id}/test-files/{fileId}` and checked by its size and SHA-256 (hex).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JobTestFile {
    pub id: i64,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// The name of a test file as it is written into `fixtures/`: a plain, visible file name, as the
/// server keeps it. Anything else is refused, whatever the server sent.
pub fn checked_test_file_name(name: &str) -> Result<&str, String> {
    let plain = !name.is_empty()
        && name.chars().count() <= 128
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.contains("..")
        && !name.chars().any(char::is_control)
        && Path::new(name).components().count() == 1;

    match plain {
        true => Ok(name),
        false => Err(format!("\"{name}\" is not a name a test file can have in team-hub's own suite.")),
    }
}

/// The SHA-256 of `bytes`, in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};

    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// team-hub's own e2e suite (TEAM-24, docs/e2e-jobs.md → "Without a suite in the repository"): the
/// folder of the repository it goes into with the tests made from an exploration, and its files,
/// each path relative to that folder.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct JobScaffold {
    pub folder: String,
    pub files: Vec<ScenarioFile>,
}

/// What `scaffold` is, checked: a folder of the repository that is neither hidden nor out of it, and
/// the files team-hub writes there (`package.json`, `e2e.config.ts`, `README.md`, `.gitignore`,
/// setup tests in `tests/setup`, and the test of a scenario's run, `SCENARIO_RUN_FILE`), none twice,
/// not too many nor too large.
pub fn checked_scaffold(scaffold: &JobScaffold) -> Result<(&str, Vec<&ScenarioFile>), String> {
    let normal = |path: &str| {
        is_inside_path(path)
            && !path.contains('\\')
            && Path::new(path).components().all(|part| matches!(part, std::path::Component::Normal(name) if !name.to_string_lossy().starts_with(['.', '-'])))
    };
    let folder = scaffold.folder.trim_end_matches('/');
    let size: usize = scaffold.files.iter().map(|file| file.content.len()).sum();

    if folder.is_empty() || !normal(folder) {
        return Err(format!("\"{}\" is not a folder of the repository team-hub's own suite can go into.", scaffold.folder));
    }

    if scaffold.files.is_empty() || scaffold.files.len() > MAX_SCAFFOLD_FILES || size > MAX_SCAFFOLD_BYTES {
        return Err("The files of team-hub's own suite are not what team-hub writes: none, or too many.".to_string());
    }

    let mut seen = std::collections::HashSet::new();

    for file in &scaffold.files {
        let setup = file.path.strip_prefix("tests/setup/").is_some_and(|name| !name.contains('/') && name.ends_with(".setup.e2e.ts") && normal(name));
        let known = matches!(file.path.as_str(), "package.json" | "e2e.config.ts" | "README.md" | ".gitignore" | SCENARIO_RUN_FILE) || setup;

        if !known || !seen.insert(file.path.as_str()) {
            return Err(format!("\"{}\" is not a file of team-hub's own suite.", file.path));
        }
    }

    if !seen.contains(OWN_SUITE_CONFIG) {
        return Err("team-hub's own suite came without its e2e.config.ts.".to_string());
    }

    Ok((folder, scaffold.files.iter().collect()))
}

/// The tests made from an exploration that a `scenarios` job verifies: files to write into the
/// suite's folder, each path relative to it (docs/e2e-jobs.md → "Scenarios from an exploration").
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct JobScenarios {
    #[serde(default)]
    pub folder: String,
    pub files: Vec<ScenarioFile>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ScenarioFile {
    pub path: String,
    pub content: String,
}

/// The paths of `scenarios`, checked: a test file of e2e (`.e2e.ts`) in a folder inside the suite's,
/// none hidden, none twice, and not too many or too large to be what team-hub writes.
pub fn checked_scenarios(scenarios: Option<&JobScenarios>) -> Result<Vec<&ScenarioFile>, String> {
    let scenarios = scenarios.ok_or("The job names no tests to verify.")?;
    let size: usize = scenarios.files.iter().map(|file| file.content.len()).sum();

    if scenarios.files.is_empty() || scenarios.files.len() > MAX_SCENARIO_FILES || size > MAX_SCENARIO_BYTES {
        return Err("The job's tests are not what team-hub writes: none, or too many.".to_string());
    }

    let mut seen = std::collections::HashSet::new();

    for file in &scenarios.files {
        let inside = is_inside_path(&file.path)
            && !file.path.contains('\\')
            && file.path.ends_with(".e2e.ts")
            // Neither hidden nor anything e2e could take for an option.
            && Path::new(&file.path).components().all(|part| matches!(part, std::path::Component::Normal(name) if !name.to_string_lossy().starts_with(['.', '-'])));

        if !inside || !seen.insert(file.path.as_str()) {
            return Err(format!("\"{}\" is not a test file inside the suite's folder.", file.path));
        }
    }

    Ok(scenarios.files.iter().collect())
}

/// What `npx` runs to verify the tests made from an exploration: `e2e run` of their files alone
/// (the setups their sessions need come along: e2e imports every test file to find them), with the
/// config that adds the organization's model, one attempt each (a test that needs a retry has not
/// verified), and the job's recording modes.
pub fn scenarios_arguments(job: &TestJob, files: &[&ScenarioFile]) -> Vec<String> {
    let mut arguments = owned(&["--no", "--", "e2e", "run"]);

    arguments.extend(files.iter().map(|file| file.path.clone()));
    arguments.extend(owned(&["--config", SCENARIOS_CONFIG, "--output", DEFAULT_OUTPUT, "--retries", "0"]));
    arguments.extend([format!("--video={}", mode(&job.video, "off")), format!("--trace={}", mode(&job.trace, "off"))]);

    arguments
}

/// What `npx` runs for a scenario composed in team-hub (docs/e2e-jobs.md → "Running a scenario"):
/// `e2e run` of its test alone, with the config that adds the organization's model, one attempt (the
/// steps of a scenario are reported as they went, not as a retry made them go), and a video and a
/// trace whatever the job says: a scenario's run always records them. Nothing of the project's run
/// arguments or filters: the suite is team-hub's own.
pub fn scenario_run_arguments() -> Vec<String> {
    owned(&["--no", "--", "e2e", "run", SCENARIO_RUN_FILE, "--config", SCENARIO_RUN_CONFIG, "--output", DEFAULT_OUTPUT, "--retries", "0", "--video=on", "--trace=on"])
}

/// The files of `wanted` that a listing of the suite (`e2e list --reporter json`) does not name: the
/// suite's config does not find tests there.
pub fn not_listed<'a>(listing: &[u8], wanted: &[&'a ScenarioFile]) -> Result<Vec<&'a str>, String> {
    let listed = serde_json::from_slice::<Value>(listing).ok().and_then(|listed| listed.get("pairs").cloned());
    let Some(Value::Array(pairs)) = listed else {
        return Err("e2e list did not print the JSON it prints with --reporter json.".to_string());
    };
    let files: std::collections::HashSet<&str> = pairs.iter().filter_map(|pair| pair.get("file").and_then(Value::as_str)).collect();

    Ok(wanted.iter().map(|file| file.path.as_str()).filter(|path| !files.contains(path)).collect())
}

/// The model an organization's owner set in team-hub (Settings → AI agents: the provider chosen,
/// its address, the model, and its key), as the claim of an exploration hands it over. The key
/// goes into the environment of `e2e explore` alone (`MODEL_KEY_VARIABLE`), never into a file,
/// and never shows in the log.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobModel {
    pub provider: String,
    #[serde(default)]
    pub provider_name: String,
    /// "messages": the Anthropic Messages API at `{apiUrl}/v1/messages`; "chat": OpenAI Chat
    /// Completions at `{apiUrl}/chat/completions`, except for OpenAI itself (provider "openai"),
    /// whose model is built for its Responses API at `{apiUrl}/responses` since TEAM-115: OpenAI
    /// refuses function tools beside a reasoning effort on Chat Completions. The server keeps
    /// saying "chat" for it, so that older runners still build a model.
    pub wire: String,
    pub api_url: String,
    pub model: String,
    pub api_key: String,
    /// For "chat": the role of the instructions and the field that caps an answer, where the
    /// provider differs from a plain Chat Completions request (`system`, `max_tokens`). Not used
    /// for OpenAI, whose Responses API has neither.
    #[serde(default)]
    pub system_role: Option<String>,
    #[serde(default)]
    pub max_tokens_field: Option<String>,
}

impl std::fmt::Debug for JobModel {
    /// The key is never shown.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobModel")
            .field("provider", &self.provider)
            .field("wire", &self.wire)
            .field("api_url", &self.api_url)
            .field("model", &self.model)
            .field("api_key", &"***")
            .finish()
    }
}

impl JobModel {
    /// Whether this runner can build the model: it knows the wire format.
    pub fn is_known(&self) -> bool {
        matches!(self.wire.as_str(), "messages" | "chat")
    }

    /// Whether the model is OpenAI's, built for its Responses API rather than Chat Completions
    /// (TEAM-115).
    fn uses_responses(&self) -> bool {
        self.wire == "chat" && self.provider == "openai"
    }

    /// The provider package the model is built with.
    fn package(&self) -> &'static str {
        match self.wire.as_str() {
            "messages" => "@ai-sdk/anthropic",
            _ if self.uses_responses() => "@ai-sdk/openai",
            _ => "@ai-sdk/openai-compatible",
        }
    }

    /// How the log names it.
    fn shown(&self) -> String {
        let name = if self.provider_name.is_empty() { &self.provider } else { &self.provider_name };

        format!("{name} / {}", self.model)
    }
}

/// An exploration on its requester's own Codex (ChatGPT) sign-in (TEAM-134): the Codex model it asked
/// for, and the sign-in as e2e takes it, read from this desktop app's when the job was claimed. The
/// sign-in goes into the environment of `e2e explore` alone (`OAUTH_CREDENTIALS_VARIABLE`), never into
/// a file, and never shows in the log.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexLoginModel {
    pub model: String,
    pub credentials: E2eCredentials,
}

/// An exploration on its requester's own Claude subscription (TEAM-157): the Claude model it asked for,
/// and the desktop app's helper that runs it on the Claude Code login of this computer, for this job
/// alone. Only its address and token go into the environment of `e2e explore` (`BRIDGE_VARIABLE`).
#[derive(Debug)]
pub struct ClaudeLoginModel {
    pub model: String,
    pub bridge: ClaudeBridge,
}

/// The model a config of the runner's builds for a suite that brings none: the organization's, with
/// its key, a Codex model on the requester's own sign-in (TEAM-134), `chatgpt(model)` of e2e, or a
/// Claude model on the requester's own subscription (TEAM-157), an executor of the runner's.
#[derive(Debug, Clone, Copy)]
enum Built<'a> {
    Org(&'a JobModel),
    CodexLogin(&'a str),
    ClaudeLogin(&'a str),
}

impl<'a> Built<'a> {
    /// The organization's model, which every other job than an exploration on a sign-in takes.
    fn org(self) -> Option<&'a JobModel> {
        match self {
            Self::Org(model) => Some(model),
            Self::CodexLogin(_) | Self::ClaudeLogin(_) => None,
        }
    }

    /// Whether this runner can build it.
    fn is_known(self) -> bool {
        match self {
            Self::Org(model) => model.is_known(),
            Self::CodexLogin(_) | Self::ClaudeLogin(_) => true,
        }
    }
}

/// `PATCH /jobs/{id}`: only what is set is sent.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct JobPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The organization's model went with an exploration, but the suite's own runs instead.
    #[serde(rename = "suiteModel", skip_serializing_if = "std::ops::Not::not")]
    pub suite_model: bool,
    /// An exploration or a `scenarios` job was handed team-hub's own suite, but runs in the
    /// repository's: the server learns that the repository has a suite.
    #[serde(rename = "repoSuite", skip_serializing_if = "std::ops::Not::not")]
    pub repo_suite: bool,
    /// An exploration was handed the brief of earlier runs (TEAM-29), but the suite's agent has an
    /// executor of its own and explored without it: the server keeps no brief the agent never had.
    #[serde(rename = "briefDropped", skip_serializing_if = "std::ops::Not::not")]
    pub brief_dropped: bool,
}

/// Who a job's processes run as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobUser {
    /// The runner's own user (a developer's machine, a test): a job is kept apart by its
    /// environment and its folder only.
    Same,
    /// Another, unprivileged user, because the runner is root.
    Other { name: String, uid: u32, gid: u32 },
    /// The runner is root and the user named for jobs does not exist: no job is run, rather
    /// than run a repository's code as root.
    Missing { name: String },
}

impl JobUser {
    /// Root runs jobs as the user called `name`; anyone else runs them as themselves. Naming
    /// root itself is saying that no separation is wanted.
    #[cfg(unix)]
    pub fn for_runner(name: &str) -> Self {
        // SAFETY: `geteuid` only reads; `getpwnam` returns a record owned by libc that is
        // copied before anything else can ask for another.
        unsafe {
            if libc::geteuid() != 0 {
                return Self::Same;
            }

            let Ok(wanted) = std::ffi::CString::new(name) else { return Self::Missing { name: name.to_string() } };
            let record = libc::getpwnam(wanted.as_ptr());

            match record.as_ref() {
                None => Self::Missing { name: name.to_string() },
                Some(found) if found.pw_uid == 0 => Self::Same,
                Some(found) => Self::Other { name: name.to_string(), uid: found.pw_uid, gid: found.pw_gid },
            }
        }
    }

    #[cfg(not(unix))]
    pub fn for_runner(_name: &str) -> Self {
        Self::Same
    }

    /// One line for the runner's log.
    pub fn describe(&self) -> String {
        match self {
            Self::Same => "Test jobs run as the runner's own user: they are kept apart by their environment and folder only.".to_string(),
            Self::Other { name, uid, .. } => format!("Test jobs run as user {name} (uid {uid}), who cannot read the runner's state or clones."),
            Self::Missing { name } => {
                format!("This runner is root and there is no user \"{name}\" to run test jobs as: jobs will fail until there is one.")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct JobOptions {
    pub folders: Folders,
    pub user: JobUser,
    /// How often waiting log lines are sent.
    pub log_every: Duration,
    /// How often the server is asked whether the job was cancelled.
    pub look_every: Duration,
    /// How often the queue is looked at when nothing announces a job.
    pub idle_every: Duration,
    /// How long one of a job's `timeoutMinutes` lasts. A minute; a test makes it shorter.
    pub minute: Duration,
    /// Set on a person's computer where the system has a sandbox: the job's processes see
    /// the disk read-only, write only in the job's own folder and the browsers' folder, and
    /// are shown nothing of these folders (credentials, the app's own state).
    pub hidden: Option<Vec<PathBuf>>,
    /// The person's Codex (ChatGPT) sign-in, on the desktop app: an exploration they asked for on it
    /// explores on it (TEAM-134). None on a runner nobody sits at, which never has one.
    pub codex_sign_in: Option<Arc<CodexSignIn>>,
    /// The person's Claude Code login, on the desktop app: an exploration they asked for on their Claude
    /// subscription explores on it (TEAM-157). None on a runner nobody sits at, which never has one.
    pub claude_login: Option<Arc<ClaudeLogin>>,
    /// How often, at most, the desktop app looks for videos to keep safe while a job records them
    /// (`VideoStash`). Ten seconds; a test makes it shorter.
    pub stash_every: Duration,
}

impl JobOptions {
    pub fn new(folders: Folders, user: JobUser) -> Self {
        Self {
            folders,
            user,
            log_every: Duration::from_secs(1),
            look_every: Duration::from_secs(3),
            idle_every: Duration::from_secs(10),
            minute: Duration::from_secs(60),
            hidden: None,
            codex_sign_in: None,
            claude_login: None,
            stash_every: Duration::from_secs(10),
        }
    }

    /// For the desktop app: beside its other data, as the person's own user (there is no
    /// other to switch to), inside the same kind of sandbox as agent shells where there is one.
    pub fn for_desktop(paths: &Paths, sandbox: SandboxState) -> Self {
        let hidden = (cfg!(target_os = "linux") && sandbox == SandboxState::Available).then(|| crate::policy::private_paths(&paths.state));

        Self { hidden, ..Self::new(Folders::under(&paths.root()), JobUser::Same) }
    }
}

/// Why a job ended without a run.
enum Failure {
    Cancelled,
    RunnerStopped,
    Because(String),
}

impl Failure {
    fn because(reason: impl Into<String>) -> Self {
        Self::Because(reason.into())
    }

    fn text(&self) -> String {
        match self {
            Self::Cancelled => "Cancelled.".to_string(),
            Self::RunnerStopped => "The runner was stopped while this job ran (a restart or a redeploy). Start the job again.".to_string(),
            Self::Because(reason) => reason.clone(),
        }
    }
}

/// One job being carried out: what its processes get, and the log lines not sent yet.
struct Session {
    id: i64,
    step: &'static str,
    env: BTreeMap<String, String>,
    /// Values that must not show in the log.
    masked: Vec<String>,
    deadline: Instant,
    /// The minutes the job may take: the project's limit, or more for an exploration whose own time
    /// limit needs more (`explore_minutes`).
    timeout_minutes: u64,
    /// The exploration's own time limit in whole minutes, when it set the job's deadline (TEAM-133):
    /// the job then has it and `EXPLORE_MARGIN_MINUTES` more, past the project's limit.
    explore_minutes: Option<u64>,
    waiting: Vec<String>,
    /// The process groups this job started, for what they leave behind.
    groups: Vec<u32>,
    /// Set while `e2e explore` runs: its error lines are noted (`said`, `unknown_command`,
    /// `unknown_budget`).
    watching: bool,
    /// The last line `e2e explore` printed that starts with one of e2e's error codes
    /// (`MODEL_UNAVAILABLE: …`), for the reason the job failed when no report came.
    said: Option<String>,
    /// `e2e explore` was not a command the suite's e2e knows.
    unknown_command: bool,
    /// The suite's e2e did not know `--max-steps` or `--timeout` (TEAM-133).
    unknown_budget: bool,
    /// The config said the suite's e2e has no `e2e/oauth/chatgpt` (TEAM-134, `NO_CHATGPT_SAID`).
    no_chatgpt: bool,
    /// The organization's model went with the job, but the suite's own runs: its model could not
    /// be added, or the config said the suite brings one. Every word to the server says so, so
    /// that the job costs the key nothing.
    suite_model: bool,
    /// The job was handed team-hub's own suite but found the repository's and runs in it. Every
    /// word to the server says so, so that it learns the repository has a suite.
    repo_suite: bool,
    /// The config said the suite's agent explores without the brief it was handed (TEAM-29,
    /// `BRIEF_NOT_HANDED_SAID`). Every word to the server says so, so that the report does not show it.
    brief_dropped: bool,
    /// On the desktop app, while the job's main command runs: its videos, kept safe as they are
    /// recorded (TEAM-155).
    stash: Option<VideoStash>,
    /// `e2e explore` said its model reached the Codex usage limit (TEAM-156): with when it resets
    /// (seconds since the epoch), when the config could tell.
    codex_limited: Option<Option<i64>>,
    /// The config said the suite's e2e cannot explore with the Claude executor (TEAM-157).
    no_claude_agent: bool,
}

/// A line of e2e's that names an error by its code: `MODEL_UNAVAILABLE: explore runs …`.
static ERROR_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+: \S").expect("valid regex"));

/// Whether a line `e2e explore` printed says the model reached the Codex usage limit (TEAM-156): the
/// line the config prints (`USAGE_LIMIT_SAID`), with when it resets when it could tell, or e2e's
/// `MODEL_PROVIDER_FAILED` line that mentions a usage limit, which never tells.
fn usage_limit_said(line: &str) -> Option<Option<i64>> {
    if let Some(at) = line.find(USAGE_LIMIT_SAID) {
        let told = line[at + USAGE_LIMIT_SAID.len()..].trim();

        return Some(told.split_whitespace().next().and_then(|seconds| seconds.parse::<i64>().ok()).filter(|seconds| *seconds > 0));
    }

    (line.starts_with(PROVIDER_FAILED) && line.to_lowercase().contains("usage limit")).then_some(None)
}

impl Session {
    fn push(&mut self, line: &str) {
        let mut text = ANSI.replace_all(line, "").into_owned();

        for secret in &self.masked {
            text = text.replace(secret.as_str(), "***");
        }

        if self.watching {
            let said = text.trim();

            if ERROR_LINE.is_match(said) {
                self.said = Some(said.chars().take(MAX_LINE).collect());
            }

            if said.to_lowercase().contains("unknown command") {
                self.unknown_command = true;
            }

            // Commander's "error: unknown option '--max-steps'" from an e2e older than the budgets.
            if said.to_lowercase().contains("unknown option") && (said.contains("--max-steps") || said.contains("--timeout")) {
                self.unknown_budget = true;
            }

            if said == SUITE_MODEL_SAID {
                self.suite_model = true;
            }

            if said == NO_CHATGPT_SAID {
                self.no_chatgpt = true;
            }

            if said == NO_CLAUDE_AGENT_SAID {
                self.no_claude_agent = true;
            }

            if said == BRIEF_NOT_HANDED_SAID {
                self.brief_dropped = true;
            }

            if let Some(resets_at) = usage_limit_said(said) {
                // A time it was told is not forgotten for a line that has none.
                self.codex_limited = Some(self.codex_limited.flatten().or(resets_at));
            }
        }

        if text.chars().count() > MAX_LINE {
            text = text.chars().take(MAX_LINE).collect();
        }

        self.waiting.push(text);

        if self.waiting.len() > MAX_WAITING_LINES {
            let skipped = self.waiting.len() - MAX_WAITING_LINES / 2;

            self.waiting.drain(..skipped);
            self.waiting.insert(0, format!("[runner] {skipped} lines were left out: the suite prints faster than the log is sent"));
        }
    }
}

/// `--workers 2 "a b"` → [`--workers`, `2`, `a b`]: words as a shell would split them, with
/// quotes, and nothing a shell would run.
pub fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut characters = text.chars();

    while let Some(character) = characters.next() {
        match (character, quote) {
            ('\\', None | Some('"')) => {
                word.extend(characters.next());
                started = true;
            }
            ('\'' | '"', None) => {
                quote = Some(character);
                started = true;
            }
            (closing, Some(open)) if closing == open => quote = None,
            (space, None) if space.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (other, _) => {
                word.push(other);
                started = true;
            }
        }
    }

    if started {
        words.push(word);
    }

    words
}

/// Where the suite writes: `--output` among the run's arguments, else the framework's default.
fn output_folder(run_arguments: &[String]) -> String {
    let named = run_arguments.iter().enumerate().find_map(|(index, argument)| match argument.strip_prefix("--output") {
        Some("") => run_arguments.get(index + 1).cloned(),
        Some(rest) => rest.strip_prefix('=').map(String::from),
        None => None,
    });

    named.filter(|folder| !folder.is_empty()).unwrap_or_else(|| DEFAULT_OUTPUT.to_string())
}

/// The files a report names: every artifact record that has a path (one whose file never
/// appeared has none, and a recording kept by a hosted service has an address instead).
/// The paths are the report's own, relative to `<output>/results`.
pub fn named_artifacts(report: &Value) -> Vec<(String, String)> {
    fn walk(value: &Value, found: &mut Vec<(String, String)>) {
        match value {
            Value::Object(fields) => {
                if let (Some(path), Some(media_type)) = (fields.get("path").and_then(Value::as_str), fields.get("mediaType").and_then(Value::as_str))
                {
                    if !found.iter().any(|(known, _)| known == path) {
                        found.push((path.to_string(), media_type.to_string()));
                    }
                }

                fields.values().for_each(|field| walk(field, found));
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, found)),
            _ => {}
        }
    }

    let mut found = Vec::new();

    walk(report, &mut found);
    found
}

fn media_type_of(path: &str) -> &'static str {
    match Path::new(path).extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_lowercase().as_str() {
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "md" => "text/markdown",
        "txt" | "log" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// The trace pages of a run: `results/<test>/trace.md`. The report does not name them (the
/// framework hands them to its reporters beside the report), so they are found on disk and
/// sent under the same kind of path its artifacts have.
fn trace_pages(results: &Path) -> Vec<String> {
    let mut pages: Vec<String> = std::fs::read_dir(results)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().join(TRACE_PAGE).is_file())
                .map(|entry| format!("{}/{TRACE_PAGE}", entry.file_name().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();

    pages.sort();
    pages
}

/// Opens a file a report names, when it really is a file below `results`: a link that leads
/// out of the job's folder is not followed into the runner's own files.
fn open_artifact(results: &Path, path: &str) -> Option<(std::fs::File, u64)> {
    if !is_inside_path(path) {
        return None;
    }

    let root = std::fs::canonicalize(results).ok()?;
    let place = std::fs::canonicalize(root.join(path)).ok()?;
    let meta = std::fs::metadata(&place).ok()?;

    (place.starts_with(&root) && meta.is_file()).then(|| std::fs::File::open(&place).ok()).flatten().map(|file| (file, meta.len()))
}

#[cfg(unix)]
fn give_to(folder: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let name = std::ffi::CString::new(folder.as_os_str().as_bytes())?;

    // SAFETY: `name` is a NUL-terminated path that lives through the call; a link is given
    // away itself, never what it points at.
    if unsafe { libc::lchown(name.as_ptr(), uid, gid) } != 0 {
        return Err(std::io::Error::last_os_error());
    }

    if std::fs::symlink_metadata(folder)?.is_dir() {
        for entry in std::fs::read_dir(folder)? {
            give_to(&entry?.path(), uid, gid)?;
        }
    }

    Ok(())
}

/// Looks at what this process is the parent of and takes away the dead ones a job left: as
/// the first process of a container the runner inherits every orphan, and nobody else would.
/// Only processes of the job's own groups, or of the job's own user, are touched, so no
/// child the runner itself is waiting for is taken from it.
#[cfg(target_os = "linux")]
fn reap_leftovers(groups: &[u32], user: &JobUser) {
    use std::os::unix::fs::MetadataExt;

    let me = std::process::id();

    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<i32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        // "pid (name) state ppid pgrp …": the name can hold anything, so read after its end.
        let Some(fields) = stat.rsplit_once(')').map(|(_, rest)| rest.split_whitespace().collect::<Vec<_>>()) else { continue };
        let [state, parent, group, ..] = fields[..] else { continue };
        let of_job = match user {
            JobUser::Other { uid, .. } => entry.metadata().is_ok_and(|meta| meta.uid() == *uid),
            _ => group.parse::<u32>().is_ok_and(|group| groups.contains(&group)),
        };

        if state == "Z" && parent.parse::<u32>() == Ok(me) && of_job {
            // SAFETY: waits, without blocking, for one process this process is the parent of.
            unsafe {
                libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn reap_leftovers(_groups: &[u32], _user: &JobUser) {}

/// What a claim hands with a job beside its settings: the organization's model, the tests a
/// `scenarios` job verifies, and team-hub's own suite; and what the runner adds of its own for an
/// exploration on its requester's Codex sign-in (TEAM-134).
#[derive(Clone, Copy)]
struct Handed<'a> {
    model: Option<&'a JobModel>,
    codex_login: Option<&'a CodexLoginModel>,
    claude_login: Option<&'a ClaudeLoginModel>,
    scenarios: Option<&'a JobScenarios>,
    scaffold: Option<&'a JobScaffold>,
    test_files: &'a [JobTestFile],
    brief: Option<&'a str>,
    artifact_limits: ArtifactLimits,
}

/// The suite a job works in, below the job's folder: the repository's own (`src/<dir>`), or
/// team-hub's (`OWN_SUITE`) where the repository has none or there is no repository.
struct Place {
    below: PathBuf,
    /// Its config file, in its folder.
    config: String,
    /// Its folder from the repository's root: the repository's suite's, or the one team-hub's own
    /// suite goes into with the tests made from an exploration.
    dir: String,
    own: bool,
}

impl Place {
    /// How the log names it.
    fn named(&self) -> String {
        match self.own {
            true => "team-hub's own suite".to_string(),
            false => shown(&self.dir).to_string(),
        }
    }

    /// What the log puts before a path inside it.
    fn shown(&self) -> String {
        match self.own {
            true => "team-hub's own suite".to_string(),
            false => self.dir.clone(),
        }
    }
}

pub struct JobRunner {
    core: Arc<Core>,
    options: JobOptions,
}

/// How long a just-claimed job waits for its lock while another process's start-up cleanup holds
/// it for a moment (`clear_left_jobs`) before the job is taken to run elsewhere.
const JOB_LOCK_WAIT: Duration = Duration::from_secs(3);

/// The lock of one job's folder (`<root>/job-locks/<id>.lock`), held by the process that carries
/// the job out from its claim until its folder is removed (TEAM-154). Another TeamHub process on
/// the same data folder (the app, `hub-dev-server`, `hub tests run`, `hub-runner`) then leaves the
/// folder alone when it starts. The system lets go of it when the process dies, so a folder a
/// crash left is removed by the next start. The lock is in a folder of the runner's own, not in
/// the job's folder: removing that folder must not remove the lock, and a job's own user must
/// not be able to touch it.
#[derive(Debug)]
pub struct JobLock {
    file: std::fs::File,
    path: PathBuf,
}

/// The outcome of one attempt at a job's lock.
#[derive(Debug)]
pub enum JobLockAttempt {
    Taken(JobLock),
    /// Another process holds it: that job is running there.
    Held,
}

impl JobLock {
    /// The lock of job `name` in `locks`, if no other process holds it. The file is opened, then
    /// locked; if it was meanwhile removed (by a process that cleared the job, `release`) and made
    /// again, the lock taken is on a file nobody else can find, so it is taken again.
    pub fn take(locks: &Path, name: &str) -> std::io::Result<JobLockAttempt> {
        let path = locks.join(format!("{name}.lock"));

        for _ in 0..5 {
            let file = runner_only_file(&path)?;

            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Ok(JobLockAttempt::Held),
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }

            if same_file(&file, &path) {
                return Ok(JobLockAttempt::Taken(Self { file, path }));
            }
        }

        Err(std::io::Error::other(format!("{} kept being replaced while it was locked", path.display())))
    }

    /// Removes the lock's file while still holding it, then lets go: a process that opens it after
    /// this finds a new file (`take` checks for that). On Windows the file stays: std opens files
    /// there with delete sharing, so a removed lock file could still be held by a process that
    /// opened it before, and `take` has no inode to tell the two files apart. One empty file per
    /// job is left there instead.
    pub fn release(self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);

        drop(self.file);
    }
}

/// Whether `file` is still the file at `path`.
#[cfg(unix)]
fn same_file(file: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    match (file.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(open), Ok(named)) => (open.dev(), open.ino()) == (named.dev(), named.ino()),
        _ => false,
    }
}

/// Lock files are never removed on Windows (`JobLock::release`), so the one at `path` is the one locked.
#[cfg(not(unix))]
fn same_file(_file: &std::fs::File, path: &Path) -> bool {
    path.is_file()
}

/// Removes the job folders an earlier run left, for jobs no TeamHub process is carrying out now:
/// each only while holding its lock, and its lock file with it. A folder whose lock another
/// process holds is that process's running job and stays. Lock files with no folder go too, unless
/// held (a job just claimed takes its lock before it makes its folder).
pub fn clear_left_jobs(folders: &Folders) {
    let _ = std::fs::create_dir_all(&folders.job_locks);
    crate::config::private_to_owner(&folders.job_locks);

    for entry in std::fs::read_dir(&folders.jobs).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();

        match JobLock::take(&folders.job_locks, &name) {
            Ok(JobLockAttempt::Taken(lock)) => {
                let _ = std::fs::remove_dir_all(entry.path());

                lock.release();
            }
            Ok(JobLockAttempt::Held) => say(&format!("A job of another TeamHub process is running in jobs/{name}; left alone.")),
            Err(error) => say(&format!("jobs/{name} was left alone: its lock could not be taken: {error}")),
        }
    }

    for entry in std::fs::read_dir(&folders.job_locks).into_iter().flatten().flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file_name.strip_suffix(".lock") else { continue };

        if folders.jobs.join(name).exists() {
            continue;
        }

        if let Ok(JobLockAttempt::Taken(lock)) = JobLock::take(&folders.job_locks, name) {
            lock.release();
        }
    }
}

impl JobRunner {
    /// Folders of jobs an earlier run left are removed, but never one another TeamHub process on
    /// the same data folder is running a job in (`clear_left_jobs`).
    pub fn new(core: Arc<Core>, options: JobOptions) -> Self {
        let _ = std::fs::create_dir_all(&options.folders.jobs);
        let _ = std::fs::create_dir_all(&options.folders.browsers);

        clear_left_jobs(&options.folders);

        // Videos a job was recording when the app ended (TEAM-155).
        if let Some(root) = core.desktop_recording_root() {
            video_stash::keep_left_staging(&root, &options.folders.job_locks).iter().for_each(|line| say(line));
        }

        Self { core, options }
    }

    /// The lock of a job just claimed. A process starting meanwhile may hold it for a moment while
    /// it clears a folder left with the same name; one that holds it longer is running that job.
    async fn job_lock(&self, id: i64) -> Result<JobLock, String> {
        let (locks, name) = (self.options.folders.job_locks.clone(), id.to_string());
        let _ = std::fs::create_dir_all(&locks);
        crate::config::private_to_owner(&locks);
        let started = Instant::now();

        loop {
            match JobLock::take(&locks, &name) {
                Ok(JobLockAttempt::Taken(lock)) => return Ok(lock),
                Ok(JobLockAttempt::Held) if started.elapsed() < JOB_LOCK_WAIT => tokio::time::sleep(Duration::from_millis(100)).await,
                Ok(JobLockAttempt::Held) => return Err(format!("Job {id} is already running on this computer in another TeamHub process.")),
                Err(error) => return Err(format!("Job {id} could not be locked on this computer: {error}.")),
            }
        }
    }

    async fn api<T: Send + 'static>(&self, call: impl FnOnce(&HubClient) -> CoreResult<T> + Send + 'static) -> CoreResult<T> {
        let core = Arc::clone(&self.core);

        tokio::task::spawn_blocking(move || call(core.client()?.as_ref())).await?
    }

    /// Whether a call was refused because the server does not accept the runner's own credential
    /// any more: then nothing more of this work is told to it, and the runner's status says why.
    async fn is_signed_out(&self, error: &CoreError) -> bool {
        let core = Arc::clone(&self.core);

        error.is_unauthorized() && tokio::task::spawn_blocking(move || core.credential_is_refused()).await.unwrap_or(false)
    }

    /// Carries out queued jobs, one at a time, until `stop` is set.
    pub async fn run(&self, mut stop: watch::Receiver<bool>) {
        let wake = self.core.jobs_wake();
        let mut last_problem = String::new();

        while !*stop.borrow() {
            let outcome = if self.core.takes_test_jobs() { self.run_next(&mut stop).await } else { Ok(false) };
            let pause = match outcome {
                Ok(true) => continue,
                Ok(false) => self.options.idle_every,
                Err(error) if self.is_signed_out(&error).await => self.options.idle_every,
                // A server without test jobs (an older one, or the module is off) is asked rarely.
                Err(error) => {
                    let problem = if error.is_not_found() { "This server has no test jobs API.".to_string() } else { format!("Test jobs: {error}") };

                    if problem != last_problem {
                        say(&problem);
                        last_problem = problem;
                    }

                    // So is one that refuses this runner (a shared runner without an administrator's token).
                    if error.is_not_found() || matches!(error, CoreError::Api { status: 403, .. }) {
                        Duration::from_secs(60).max(self.options.idle_every)
                    } else {
                        self.options.idle_every
                    }
                }
            };

            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(pause) => {}
                _ = stop.changed() => {}
            }
        }
    }

    /// Takes the oldest queued job, if there is one, and carries it out to its end. Says
    /// whether there was one.
    pub async fn run_next(&self, stop: &mut watch::Receiver<bool>) -> CoreResult<bool> {
        let identity = self.core.job_identity()?;
        let claimed = self.api(move |client| client.claim_job(&identity)).await?;
        let Some(ClaimedJob { job, settings, credentials, model, scenarios, scaffold, test_files, brief, artifact_limits }) = claimed else { return Ok(false) };
        // Taken before anything touches the job's folder, and let go once it is removed.
        let lock = self.job_lock(job.id).await;
        // Held for this job only, and dropped with it.
        let work = credentials.map(|keys| keys.git());
        let folder = self.options.folders.jobs.join(job.id.to_string());
        let (timeout_minutes, explore_minutes) = job_minutes(&job, settings.timeout_minutes);
        // An exploration on its requester's Codex sign-in takes it now, or fails before anything runs.
        let codex_login = (lock.is_ok() && job.on_codex_login()).then(|| self.codex_login_model(&job, timeout_minutes));
        // One on their Claude subscription starts the desktop app's Claude helper for it (TEAM-157).
        let claude_login = match lock.is_ok() && job.on_claude_login() {
            true => Some(self.claude_login_model(&job).await),
            false => None,
        };
        let mut session = Session {
            id: job.id,
            step: "cloning",
            env: BTreeMap::new(),
            masked: settings.secrets.values().chain(model.iter().map(|model| &model.api_key)).filter(|value| value.len() >= 4).cloned().collect(),
            timeout_minutes,
            explore_minutes,
            deadline: Instant::now() + self.options.minute * timeout_minutes as u32,
            waiting: Vec::new(),
            groups: Vec::new(),
            watching: false,
            said: None,
            unknown_command: false,
            unknown_budget: false,
            no_chatgpt: false,
            suite_model: false,
            repo_suite: false,
            brief_dropped: false,
            stash: None,
            codex_limited: None,
            no_claude_agent: false,
        };

        // The sign-in, whole and its access token alone, is kept from the log: the whole first, which
        // holds the token.
        if let Some(Ok(login)) = &codex_login {
            session.masked.splice(0..0, [login.credentials.value.clone(), login.credentials.access.clone()]);
        }

        // So is the Claude helper's address with its token, and the token alone.
        if let Some(Ok(login)) = &claude_login {
            session.masked.splice(0..0, [login.bridge.variable(), login.bridge.token.clone()]);
        }

        say(&match job.has_repository() {
            true => format!("Test job {} for {}: {} at {}", job.id, job.project_key, job.repo, job.reference),
            false => format!("Test job {} for {}: the app alone, no repository", job.id, job.project_key),
        });

        let outcome = match (&lock, &codex_login, &claude_login) {
            // Its folder is another process's: nothing is done in it.
            (Err(reason), _, _) | (_, Some(Err(reason)), _) | (_, _, Some(Err(reason))) => Err(Failure::because(reason.clone())),
            _ => {
                let codex_login = codex_login.as_ref().and_then(|login| login.as_ref().ok());
                let handed = Handed {
                    model: model.as_ref(),
                    codex_login,
                    claude_login: claude_login.as_ref().and_then(|login| login.as_ref().ok()),
                    scenarios: scenarios.as_ref(),
                    scaffold: scaffold.as_ref(),
                    test_files: &test_files,
                    brief: brief.as_deref(),
                    artifact_limits,
                };

                self.carry_out(&job, &settings, work, handed, &folder, &mut session, stop).await
            }
        };
        let error = outcome.as_ref().err().map(Failure::text);

        if let Some(error) = &error {
            session.push(&format!("[runner] {error}"));
        }

        // An exploration on its requester's Codex sign-in that reached the usage limit pauses the
        // sign-in, whether a report came or not (TEAM-156); the suite's own model reaching a limit of
        // its own does not. One that did its work without it starts the back-off over.
        let codex_sign_in = self.options.codex_sign_in.as_ref().filter(|_| job.on_codex_login() && !session.suite_model);
        let paused = codex_sign_in.and_then(|sign_in| session.codex_limited.map(|resets_at| sign_in.pause_until(resets_at)));

        match (paused, codex_sign_in) {
            (Some(until), _) => {
                session.push(&format!(
                    "[runner] The Codex sign-in reached its usage limit: this computer takes no explorations and no Codex runs on it until {}.",
                    rfc3339(until)
                ));
                self.core.codex_paused();
            }
            (None, Some(sign_in)) if outcome.is_ok() => sign_in.worked(),
            _ => {}
        }

        // A job claimed just as the subscription was paused (a race: the claim named the kind) waits
        // for the pause's end like one that met the limit itself.
        let already_paused = match &claude_login {
            Some(Err(reason)) if reason == crate::claude_login::LIMITED_TO_EXPLORE => self.options.claude_login.as_ref().and_then(|login| login.limited_until()),
            _ => None,
        };
        // Likewise the Claude subscription, as its helper said (TEAM-157): the helper ends with the job.
        let claude_limited = match claude_login {
            Some(Ok(login)) => tokio::task::spawn_blocking(move || login.bridge.finish()).await.ok().flatten(),
            _ => None,
        };
        let claude = self.options.claude_login.as_ref().filter(|_| job.on_claude_login() && !session.suite_model);
        let claude_paused = claude.and_then(|login| claude_limited.map(|resets_at| login.pause_until(resets_at)));

        match (claude_paused, claude) {
            (Some(until), _) => {
                let what = if job.verifies_scenarios() { "explorations or verifications" } else { "explorations" };
                session.push(&format!("[runner] Your Claude subscription reached its usage limit: this computer takes no {what} on it until {}.", rfc3339(until)));
                self.core.claude_paused();
            }
            (None, Some(login)) if outcome.is_ok() => login.worked(),
            _ => {}
        }

        let limit = paused
            .map(|until| (until, USAGE_LIMIT_GIVEN_BACK))
            .or(claude_paused.or(already_paused).map(|until| {
                (until, if job.verifies_scenarios() { CLAUDE_USAGE_LIMIT_GIVEN_BACK_BATCH } else { CLAUDE_USAGE_LIMIT_GIVEN_BACK })
            }));

        self.sweep().await;
        self.send_log(&mut session).await;

        let id = job.id;
        // Given back to the queue when no report came and nobody stopped it: it waits for this computer
        // until the limit resets. A server from before (404), or one that will not take it back,
        // has it finished as before; the pause stops the next one either way.
        let given_back = match (limit, &outcome) {
            (Some((until, reason)), Err(Failure::Because(_))) => {
                let until = rfc3339(until);

                match self.api(move |client| client.release_job(id, reason, Some(&until))).await {
                    Ok(released) => Some((released, reason)),
                    Err(error) => {
                        if !error.is_not_found() {
                            say(&format!("Test job {id} could not be given back to the queue ({error}): it is finished instead."));
                        }

                        None
                    }
                }
            }
            _ => None,
        };

        if let Some((released, reason)) = given_back {
            say(&match released.state.as_str() {
                "queued" => format!("Test job {id} is back in the queue: {reason}."),
                state => format!("Test job {id} was given back and is {state} now."),
            });
        } else {
            let reason = error.clone();
            let finished = self.api(move |client| client.finish_job(id, reason.as_deref())).await;

            let signed_out = match &finished {
                Err(unsent) => self.is_signed_out(unsent).await,
                Ok(_) => false,
            };

            say(&match (&error, finished) {
                _ if signed_out => format!("Test job {id} was stopped and its result was not sent: the server does not accept this runner's credential any more."),
                (None, Ok(_)) => format!("Test job {id} is done; its report is on the server."),
                (Some(error), Ok(_)) => format!("Test job {id} failed: {error}"),
                (_, Err(unsent)) => format!("Test job {id} ended, but the server could not be told: {unsent}"),
            });
        }

        let (groups, user) = (session.groups, self.options.user.clone());
        let _ = tokio::task::spawn_blocking(move || {
            // Only the job's own folder, under its lock; never that of a process running the same job.
            if let Ok(lock) = lock {
                let _ = std::fs::remove_dir_all(&folder);

                lock.release();
            }

            reap_leftovers(&groups, &user);
        })
        .await;

        Ok(true)
    }

    /// The model an exploration on its requester's own Claude subscription explores with (TEAM-157): the
    /// Claude model it asked for, and the desktop app's Claude helper started for it. Err, with why for
    /// the person, when this computer has no subscription (a runner nobody sits at never has one), it is
    /// at its usage limit, or the helper does not start.
    async fn claude_login_model(&self, job: &TestJob) -> Result<ClaudeLoginModel, String> {
        let login = self.options.claude_login.as_ref().ok_or(crate::claude_login::NOT_AVAILABLE_TO_EXPLORE)?;

        if login.limited_until().is_some() {
            return Err(crate::claude_login::LIMITED_TO_EXPLORE.to_string());
        }

        if !login.subscription() {
            return Err(crate::claude_login::NOT_AVAILABLE_TO_EXPLORE.to_string());
        }

        let helper = login.helper().cloned().or_else(|| self.core.claude_explore_helper()).ok_or(crate::claude_login::NOT_AVAILABLE_TO_EXPLORE)?;
        let model = job.model.as_deref().map(str::trim).filter(|model| !model.is_empty()).unwrap_or(crate::claude_login::DEFAULT_MODEL).to_string();
        let started = model.clone();
        let bridge = tokio::task::spawn_blocking(move || ClaudeBridge::start(&helper, &started)).await.map_err(|error| format!("The Claude helper could not be started: {error}"))??;

        Ok(ClaudeLoginModel { model, bridge })
    }

    /// The model an exploration on its requester's own Codex sign-in explores with (TEAM-134): the
    /// Codex model it asked for, and this desktop app's sign-in as e2e takes it, when its access token
    /// lasts past the job's `minutes` from now. Err, with why for the person, when there is none (a
    /// runner nobody sits at never has one) or it runs out before then.
    fn codex_login_model(&self, job: &TestJob, minutes: u64) -> Result<CodexLoginModel, String> {
        let sign_in = self.options.codex_sign_in.as_ref().ok_or(crate::codex_login::NOT_SIGNED_IN_TO_EXPLORE)?;
        let until = chrono::Utc::now().timestamp().saturating_add(i64::try_from(minutes.saturating_mul(60)).unwrap_or(i64::MAX));
        let model = job.model.as_deref().map(str::trim).filter(|model| !model.is_empty()).unwrap_or(DEFAULT_CODEX_MODEL).to_string();

        Ok(CodexLoginModel { model, credentials: sign_in.e2e_credentials(until)? })
    }

    /// Tells the server which step the job is at; refuses to go on when it was cancelled.
    async fn step(&self, session: &mut Session, step: &'static str, starting: bool) -> Result<(), Failure> {
        session.step = step;

        let (id, patch) = (session.id, JobPatch {
            state: starting.then_some("running"),
            step: Some(step),
            commit: None,
            suite_model: session.suite_model,
            repo_suite: session.repo_suite,
            brief_dropped: session.brief_dropped,
        });
        match self.api(move |client| client.patch_job(id, &patch)).await {
            Ok(job) if job.is_called_off() => Err(Failure::Cancelled),
            Ok(_) => Ok(()),
            Err(error) if is_over(&error) || self.is_signed_out(&error).await => Err(Failure::Cancelled),
            Err(error) => Err(Failure::because(format!("The server could not be told about the job: {error}"))),
        }
    }

    async fn send_log(&self, session: &mut Session) {
        if session.waiting.is_empty() {
            return;
        }

        let (id, lines) = (session.id, std::mem::take(&mut session.waiting));
        let kept = lines.clone();

        // Lines the server could not take now are tried again with the next ones; a job
        // that has ended takes none, and they are let go.
        if self.api(move |client| client.job_log(id, &lines)).await.is_err_and(|error| !is_over(&error)) {
            session.waiting = kept;
        }
    }

    /// Whether a person cancelled the job. A server that cannot be asked right now has not said so.
    async fn cancelled(&self, session: &Session) -> bool {
        let (id, patch) = (session.id, JobPatch { step: Some(session.step), suite_model: session.suite_model, repo_suite: session.repo_suite, brief_dropped: session.brief_dropped, ..Default::default() });

        match self.api(move |client| client.patch_job(id, &patch)).await {
            Ok(job) => job.is_called_off(),
            Err(error) => is_over(&error) || self.is_signed_out(&error).await,
        }
    }

    /// The repository at the job's ref, checked out under `folder/src`, and the suites found on it
    /// (docs/e2e-jobs.md → "Finding the suites"). None where it has none and the job can do without
    /// (`may_own`: an exploration or a `scenarios` job handed team-hub's own suite).
    async fn checked_out(&self, job: &TestJob, settings: &JobSettings, work: Option<WorkGit>, may_own: bool, folder: &Path, session: &mut Session) -> Result<Vec<Suite>, Failure> {
        self.step(session, "cloning", true).await?;

        let (core, wanted, place) = (Arc::clone(&self.core), job.clone(), folder.to_path_buf());
        let source = folder.join("src");
        let home = folder.join("home");
        let checked_out = tokio::task::spawn_blocking(move || check_out(&core, &wanted, work.as_ref(), &place)).await;
        let commit = match checked_out {
            Ok(Ok(commit)) => commit,
            Ok(Err(error)) => return Err(Failure::because(format!("{} could not be checked out at {}: {error}", job.repo, job.reference))),
            Err(error) => return Err(Failure::because(format!("The checkout failed: {error}"))),
        };
        std::fs::create_dir_all(&home).map_err(|error| Failure::because(format!("The job's folder could not be made: {error}")))?;
        self.hand_over(folder).map_err(|error| Failure::because(format!("The job's folder could not be given to the job's user: {error}")))?;
        session.push(&format!("[runner] {} at {commit}", job.repo));

        let (id, patch) = (job.id, JobPatch { commit: Some(commit.clone()), ..Default::default() });
        let _ = self.api(move |client| client.patch_job(id, &patch)).await;

        // The suites: the one the job names, or those found on the commit.
        let (root, named, within, lists, may_own) = (source.clone(), job.suite.clone(), settings.directory.clone(), job.lists_tests(), may_own && job.takes_model());
        let picked = tokio::task::spawn_blocking(move || pick_suites(&root, named.as_deref(), &within, lists, &commit, may_own))
            .await
            .map_err(|error| Failure::because(format!("Looking for the suites failed: {error}")))?;
        let (suites, notes) = picked.map_err(Failure::Because)?;

        notes.iter().for_each(|note| session.push(note));

        if !suites.is_empty() {
            session.push(&format!(
                "[runner] e2e {}: {}",
                if suites.len() == 1 { "suite" } else { "suites" },
                suites.iter().map(|suite| format!("{} ({})", shown(&suite.dir), suite.config)).collect::<Vec<_>>().join(", ")
            ));
        }

        Ok(suites)
    }

    /// The suites' dependencies, each folder once: with the project's install command, or one
    /// picked from the lockfile where they go.
    async fn install(&self, settings: &JobSettings, source: &Path, suites: &[Suite], session: &mut Session, stop: &mut watch::Receiver<bool>) -> Result<(), Failure> {
        if settings.install_command.trim().is_empty() {
            return Ok(());
        }

        let mut installed_in: Vec<String> = Vec::new();

        for suite in suites {
            let (place, why) = suites::install_folder(source, &suite.dir);

            if installed_in.contains(&place) {
                continue;
            }

            let command = match settings.install_auto {
                true => {
                    let (command, lockfile) = suites::install_command(source, &place);
                    let from = lockfile.map_or_else(|| "no lockfile".to_string(), |name| format!("from {name}"));

                    session.push(&format!("[runner] Installing in {} ({why}) with {command} ({from})", shown(&place)));
                    command
                }
                false => {
                    session.push(&format!("[runner] Installing in {} ({why})", shown(&place)));
                    settings.install_command.clone()
                }
            };

            let installed = self.exec(session, stop, "sh", &["-c".to_string(), command.clone()], &source.join(&place)).await?;

            if installed != Some(0) {
                return Err(Failure::because(format!("The install command ended with {}: {command}", exit_text(installed))));
            }

            installed_in.push(place);
        }

        Ok(())
    }

    /// The browser the web engine wants, in the browsers' folder kept between jobs.
    async fn install_browser(&self, session: &mut Session, stop: &mut watch::Receiver<bool>, suite: &Path) -> Result<(), Failure> {
        let installed = self.exec(session, stop, "npx", &owned(&["--no", "--", "e2e-web", "install", "chromium"]), suite).await?;

        if installed != Some(0) {
            return Err(Failure::because(format!("The browser could not be installed (npx e2e-web install chromium ended with {}).", exit_text(installed))));
        }

        Ok(())
    }

    /// team-hub's own e2e suite (docs/e2e-jobs.md → "Without a suite in the repository"), where the
    /// repository has none or there is no repository: made in the job's folder beside the checkout
    /// from the `scaffold` the server handed, with the runner's own packages of `SUITE_PACKAGES`
    /// (installed once for the runner and linked as its `node_modules`) and the browser. Nothing of
    /// the repository is installed or run. It brings no model of its own: the organization's, or the
    /// requester's Codex model on their sign-in (TEAM-134), is taken as it is.
    #[allow(clippy::too_many_arguments)]
    async fn own_suite<'a>(
        &self,
        job: &TestJob,
        scaffold: &JobScaffold,
        model: Option<Built<'a>>,
        folder: &Path,
        owner: Option<(u32, u32)>,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(Place, Option<Built<'a>>), Failure> {
        let (dir, files) = checked_scaffold(scaffold).map_err(Failure::Because)?;

        // The tests made from an exploration bring the suite into the repository with them: nothing
        // the repository has may be replaced by it.
        if job.verifies_scenarios() {
            let checkout = folder.join("src").join(dir);

            if let Some(there) = files.iter().find(|file| std::fs::symlink_metadata(checkout.join(&file.path)).is_ok()) {
                return Err(Failure::because(format!(
                    "The repository has no e2e suite, but it has {dir}/{}, where team-hub's own suite would go with the tests: name another folder for it in Project settings → Tests (Directory of the suite).",
                    there.path
                )));
            }
        }

        session.push(match (job.runs_scenario(), job.has_repository()) {
            (true, _) => "[runner] A scenario composed in team-hub runs in team-hub's own e2e suite, which opens the app",
            (false, true) => "[runner] No e2e suite in the repository: team-hub's own suite is made beside the checkout, and nothing of the repository is installed",
            (false, false) => "[runner] The project has no repository: team-hub's own e2e suite opens the app",
        });

        // The app it opens, unless the project's variables name another.
        if let Some(app_url) = job.app_url.as_ref().filter(|url| !url.trim().is_empty()) {
            session.env.entry(APP_URL_VARIABLE.to_string()).or_insert_with(|| app_url.clone());
        }

        let modules = match self.model_packages(session, stop, &SUITE_PACKAGES, "team-hub's own e2e suite").await? {
            Ok(modules) => modules,
            Err(reason) => return Err(Failure::because(format!("team-hub's own e2e suite could not be installed: {reason}"))),
        };
        let below = PathBuf::from(OWN_SUITE);

        make_folders_below(folder, Path::new(""), &below, owner).map_err(|error| Failure::because(format!("The folder of team-hub's own suite could not be made: {error}")))?;

        for file in &files {
            let path = Path::new(&file.path);
            let (parent, name) = (path.parent().unwrap_or(Path::new("")), path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());

            make_folders_below(folder, &below, parent, owner)
                .and_then(|()| write_below(folder, &below.join(parent), &name, file.content.as_bytes(), owner))
                .map_err(|error| Failure::because(format!("{} of team-hub's own suite could not be written: {error}", file.path)))?;
        }

        link_below(folder, &below, "node_modules", &modules, owner).map_err(|error| Failure::because(format!("team-hub's own suite could not be given its packages: {error}")))?;

        // It brings no browser: the one the web engine downloads, whatever the project's variables say.
        self.install_browser(session, stop, &folder.join(&below)).await?;

        let model = match model {
            Some(model) if model.is_known() => Some(model),
            Some(Built::CodexLogin(_) | Built::ClaudeLogin(_)) => None,
            Some(Built::Org(model)) => {
                session.push(&format!("[runner] The organization's model speaks \"{}\", which this runner does not know; update it. team-hub's own suite has no model of its own.", model.wire));
                // The key went with the job, but no model of it runs: it costs the key nothing.
                session.suite_model = true;
                None
            }
            None => {
                session.push("[runner] Model: none (team-hub handed no model key of the organization), and team-hub's own suite has none of its own");
                None
            }
        };

        Ok((Place { below, config: OWN_SUITE_CONFIG.to_string(), dir: dir.to_string(), own: true }, model))
    }

    /// The test files a scenario's upload steps use (TEAM-89, docs/e2e-jobs.md → "Test files"): each
    /// downloaded from team-hub and written to `fixtures/<name>` of team-hub's own suite, the job's
    /// user's like the rest of it, never through a link. A file that does not come, or comes with
    /// another size or SHA-256 than the claim said, fails the job with why.
    async fn fetch_test_files(&self, job: &TestJob, files: &[JobTestFile], folder: &Path, place: &Place, owner: Option<(u32, u32)>, session: &mut Session) -> Result<(), Failure> {
        if files.is_empty() {
            return Ok(());
        }

        if files.len() > MAX_TEST_FILES {
            return Err(Failure::because(format!("The scenario came with {} test files, more than the {MAX_TEST_FILES} a run takes.", files.len())));
        }

        make_folders_below(folder, &place.below, Path::new(FIXTURES), owner).map_err(|error| Failure::because(format!("The folder of the test files could not be made: {error}")))?;
        let below = place.below.join(FIXTURES);

        for file in files {
            let name = checked_test_file_name(&file.name).map_err(Failure::Because)?;

            if file.size > MAX_TEST_FILE_BYTES {
                return Err(Failure::because(format!("The test file {name} takes more than 25 MB, more than a test file may.")));
            }

            let (job_id, file_id, size) = (job.id, file.id, file.size);
            let bytes = self
                .api(move |client| client.test_file(job_id, file_id, size))
                .await
                .map_err(|error| Failure::because(format!("The test file {name} could not be downloaded: {error}")))?;

            if bytes.len() as u64 != file.size || !sha256_hex(&bytes).eq_ignore_ascii_case(&file.sha256) {
                return Err(Failure::because(format!("The test file {name} that came is not the one team-hub keeps: its size or its SHA-256 differs.")));
            }

            write_below(folder, &below, name, &bytes, owner).map_err(|error| Failure::because(format!("The test file {name} could not be written: {error}")))?;
            session.push(&format!("[runner] Test file {FIXTURES}/{name} ({} bytes) is in team-hub's own suite", bytes.len()));
        }

        Ok(())
    }

    async fn carry_out(
        &self,
        job: &TestJob,
        settings: &JobSettings,
        work: Option<WorkGit>,
        handed: Handed<'_>,
        folder: &Path,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), Failure> {
        let Handed { model, codex_login, claude_login, scenarios, scaffold, test_files, brief, artifact_limits } = handed;
        // What the suite is to explore with when it brings no model: the requester's Codex model on
        // their sign-in (TEAM-134), or their Claude model on their subscription (TEAM-157), else the
        // organization's.
        let wanted = codex_login
            .map(|login| Built::CodexLogin(&login.model))
            .or(claude_login.map(|login| Built::ClaudeLogin(&login.model)))
            .or(model.map(Built::Org));

        if let JobUser::Missing { name } = &self.options.user {
            return Err(Failure::because(format!(
                "This runner runs as root and has no user \"{name}\" to run a repository's code as. Create that user in its image, or name another with RUNNER_JOB_USER."
            )));
        }

        // A scenario composed in team-hub is a test of team-hub's own suite: nothing to run without it.
        if job.runs_scenario() && !scaffold.is_some_and(|scaffold| scaffold.files.iter().any(|file| file.path == SCENARIO_RUN_FILE)) {
            return Err(Failure::because(format!("team-hub's own suite came without the scenario's test, {SCENARIO_RUN_FILE}. Update team-hub.")));
        }

        let source = folder.join("src");
        let home = folder.join("home");

        // 1. The repository at the commit, in a folder of the job's own; nothing for an exploration
        // of a project that has only an app.
        let suites = match job.has_repository() {
            true => self.checked_out(job, settings, work, scaffold.is_some(), folder, session).await?,
            false => {
                self.step(session, "installing", true).await?;
                std::fs::create_dir_all(&home).map_err(|error| Failure::because(format!("The job's folder could not be made: {error}")))?;
                self.hand_over(folder).map_err(|error| Failure::because(format!("The job's folder could not be given to the job's user: {error}")))?;
                Vec::new()
            }
        };

        // What the suite's processes get: this, and nothing else of the runner's.
        session.env = self.environment(&home, settings);

        let owner = match &self.options.user {
            JobUser::Other { uid, gid, .. } => Some((*uid, *gid)),
            JobUser::Same | JobUser::Missing { .. } => None,
        };

        // 2. The suite and the browser its engine wants: the repository's own suite with its
        // dependencies, or, without one, team-hub's own (docs/e2e-jobs.md → "Without a suite in the
        // repository"), which installs nothing of the repository's.
        let (place, model) = match suites.first() {
            None => {
                let scaffold = scaffold.ok_or_else(|| Failure::because("The job has no repository, and team-hub handed no suite to explore in. Update team-hub."))?;

                if job.has_repository() {
                    self.step(session, "installing", false).await?;
                }

                self.own_suite(job, scaffold, wanted, folder, owner, session, stop).await?
            }
            Some(picked) => {
                // Handed team-hub's own suite, the job runs in the repository's: the server hears it
                // with the step, and knows from then on that the repository has a suite.
                session.repo_suite = scaffold.is_some();
                self.step(session, "installing", false).await?;
                self.install(settings, &source, &suites, session, stop).await?;

                if job.lists_tests() {
                    return self.list_tests(job, &source, &suites, session, stop).await;
                }

                let suite = source.join(&picked.dir);

                if !session.env.contains_key(OWN_BROWSER_VARIABLE) {
                    self.install_browser(session, stop, &suite).await?;
                }

                // An exploration's model is made ready before the job is said to be exploring:
                // adding its packages is part of installing, and the server hears with that step
                // when the suite's own model is used instead.
                let model = match job.takes_model() {
                    true => self.organization_model(session, stop, folder, &picked.dir, wanted, owner).await?,
                    false => None,
                };
                let place = Place { below: Path::new("src").join(&picked.dir), config: picked.config.clone(), dir: picked.dir.clone(), own: false };

                (place, model)
            }
        };
        let suite = folder.join(&place.below);

        // 3. The suite, recording as the job asks; or the exploration, with a config of its own
        // that opens the address it was asked for.
        // What only the command of the job gets in its environment: an exploration's model key, or the
        // requester's Codex sign-in.
        let mut only_for_it: BTreeMap<String, String> = BTreeMap::new();

        if job.verifies_scenarios() {
            return self.verify_scenarios(job, scenarios, folder, &place, model, claude_login, owner, session, stop).await;
        }

        let (command, output, arguments) = if job.runs_scenario() {
            // Always in team-hub's own suite, which holds the scenario's test: its config registers
            // the secrets the steps name, and this one adds the organization's model to it.
            if !place.own {
                return Err(Failure::because("A scenario composed in team-hub runs in team-hub's own suite, and the job came without it. Update team-hub."));
            }

            // The files its upload steps upload, before it is said to be running: a file that does not
            // come fails the job here, with nothing run.
            self.fetch_test_files(job, test_files, folder, &place, owner, session).await?;
            self.step(session, "running", false).await?;

            let model = model.and_then(Built::org);

            if let Some(model) = model {
                only_for_it.insert(MODEL_KEY_VARIABLE.to_string(), model.api_key.clone());
            }

            write_below(folder, &place.below, SCENARIO_RUN_CONFIG, scenario_run_config(&place.config, job.id, model).as_bytes(), owner)
                .map_err(|error| Failure::because(format!("The config of the scenario's run could not be written: {error}")))?;
            session.push(&format!("[runner] Running the scenario {SCENARIO_RUN_FILE} with {SCENARIO_RUN_CONFIG} (team-hub's own suite)"));

            ("e2e run", DEFAULT_OUTPUT.to_string(), scenario_run_arguments())
        } else if job.explores() {
            self.step(session, "exploring", false).await?;

            let app_url = job.app_url.as_deref().filter(|url| !url.trim().is_empty()).ok_or_else(|| Failure::because("The job names no address of an app to explore."))?;
            let arguments = explore_arguments(job).map_err(Failure::Because)?;

            match (model, codex_login) {
                (Some(Built::Org(model)), _) => {
                    only_for_it.insert(MODEL_KEY_VARIABLE.to_string(), model.api_key.clone());
                }
                // The sign-in whenever its model could be built (its packages were added), as the organization's
                // key: the config decides when it loads whether the suite's own model wins, so a suite that
                // brings one still has the sign-in in its environment (docs/e2e-jobs.md).
                (Some(Built::CodexLogin(_)), Some(login)) => {
                    only_for_it.insert(OAUTH_CREDENTIALS_VARIABLE.to_string(), login.credentials.value.clone());
                }
                _ => {}
            }

            // The address and token of the desktop app's Claude helper (TEAM-157), likewise; and the
            // executor that talks to it, beside the config.
            if let (Some(Built::ClaudeLogin(_)), Some(login)) = (model, claude_login) {
                only_for_it.insert(crate::claude_login::BRIDGE_VARIABLE.to_string(), login.bridge.variable());
                write_below(folder, &place.below, CLAUDE_EXECUTOR_FILE, CLAUDE_EXECUTOR.as_bytes(), owner)
                    .map_err(|error| Failure::because(format!("The executor of the exploration could not be written: {error}")))?;
            }

            // Into `suite`, by way of the job's folder.
            let brief = brief.filter(|brief| !brief.trim().is_empty());

            write_below(folder, &place.below, EXPLORE_CONFIG, team_hub_config(&place.config, Purpose::Explore(app_url, brief), job.id, model).as_bytes(), owner)
                .map_err(|error| Failure::because(format!("The config of the exploration could not be written: {error}")))?;
            session.push(&match place.own {
                true => format!("[runner] Exploring {app_url} with {EXPLORE_CONFIG} (team-hub's own suite pointed at it)"),
                false => format!("[runner] Exploring {app_url} with {} (the suite's {} pointed at it)", EXPLORE_CONFIG, place.config),
            });

            ("e2e explore", DEFAULT_OUTPUT.to_string(), arguments)
        } else {
            self.step(session, "running", false).await?;

            let run_arguments = words(&settings.run_args);
            let output = output_folder(&run_arguments);

            if !is_inside_path(&output) {
                return Err(Failure::because(format!("The run arguments send the output to \"{output}\", which is not a folder inside the suite.")));
            }

            let mut arguments = owned(&["--no", "--", "e2e", "run"]);

            arguments.extend(words(job.filter.as_deref().unwrap_or_default()));
            arguments.extend([format!("--video={}", mode(&job.video, "on")), format!("--trace={}", mode(&job.trace, "on"))]);
            arguments.extend(run_arguments);

            ("e2e run", output, arguments)
        };

        // A report that came with the repository must not pass for this run's.
        let report = suite.join(&output).join(REPORT_FILE);
        let _ = std::fs::remove_file(&report);
        let results = suite.join(&output).join("results");

        // On the desktop app, videos are kept safe while they are recorded (TEAM-155).
        session.stash = self.core.desktop_recording_root().map(|root| VideoStash::new(results.clone(), &root, job.id));
        session.watching = job.explores() || job.runs_scenario();
        let ended = self.exec_with(session, stop, "npx", &arguments, &suite, None, &only_for_it).await;
        session.watching = false;
        // The last segment of a recording is saved when the command ends.
        self.keep_videos_safe(session, true).await;

        // Stopped after the config said the suite's own model runs: the server hears that before
        // the job ends, as it would have with the next step.
        if ended.is_err() && session.suite_model {
            let _ = self.cancelled(session).await;
        }

        // An exploration that its requester's sign-in's usage limit cut short before it explored anything
        // (TEAM-157): e2e still writes a report, of no step and no finding. It is not sent, so that the job
        // is given back for when the limit resets, not ended with nothing found.
        let limited = session.codex_limited.is_some() || claude_login.is_some_and(|login| login.bridge.limited().is_some());

        if ended.is_ok() && job.explores() && limited && explored_nothing(&report) {
            session.push("[runner] The usage limit came before the exploration explored anything: its empty report is not sent.");
            self.finish_staged_videos(session, true).await;

            return Err(Failure::because(USAGE_LIMIT_BEFORE_ANY_STEP));
        }

        // 4. The report, then the files it names.
        let uploading = match ended {
            Ok(ended) => self.step(session, "uploading", false).await.map(|()| ended),
            Err(failure) => Err(failure),
        };
        let ended = match uploading {
            Ok(ended) => ended,
            Err(failure) => {
                self.finish_staged_videos(session, true).await;

                return Err(failure);
            }
        };

        let (core, wanted, job_folder) = (Arc::clone(&self.core), job.clone(), folder.to_path_buf());
        let shown = Path::new(&place.shown()).join(&output).join(REPORT_FILE).display().to_string();
        let said = Said {
            error_line: session.said.clone(),
            unknown_command: session.unknown_command,
            unknown_budget: session.unknown_budget,
            no_chatgpt: session.no_chatgpt,
            no_claude_agent: session.no_claude_agent,
        };
        let mut stash = session.stash.take();
        let sent = tokio::task::spawn_blocking(move || {
            let sent = send_results(&core, &wanted, &report, &results, &shown, command, ended, &said, artifact_limits, &job_folder, stash.as_mut());
            // A report named what is kept, and the rest goes; without one, all of it is kept.
            let kept = match (&sent, stash) {
                (Ok(_), Some(stash)) => {
                    stash.discard();
                    Vec::new()
                }
                (Err(_), Some(stash)) => stash.keep_all(),
                (_, None) => Vec::new(),
            };

            (sent, kept)
        })
        .await;
        let sent = sent.map(|(sent, kept)| {
            kept.iter().for_each(|line| session.push(line));
            sent
        });

        match sent {
            Ok(Ok(lines)) => lines.iter().for_each(|line| session.push(line)),
            Ok(Err(reason)) => return Err(Failure::Because(reason)),
            Err(error) => return Err(Failure::because(format!("Sending the results failed: {error}"))),
        }

        Ok(())
    }

    /// A `scenarios` job, once the suite is installed (docs/e2e-jobs.md → "Scenarios from an
    /// exploration"): the tests team-hub made from an exploration are written into the suite's
    /// folder (through no link, as the exploration's config is), `e2e list` must find each of them,
    /// `e2e run` runs them once with the organization's model, and the report goes to the server,
    /// which decides which verified. The files are taken away afterwards.
    #[allow(clippy::too_many_arguments)]
    async fn verify_scenarios(
        &self,
        job: &TestJob,
        scenarios: Option<&JobScenarios>,
        folder: &Path,
        place: &Place,
        model: Option<Built<'_>>,
        claude_login: Option<&ClaudeLoginModel>,
        owner: Option<(u32, u32)>,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), Failure> {
        let files = checked_scenarios(scenarios).map_err(Failure::Because)?;
        let suite_below = place.below.clone();
        let suite = folder.join(&suite_below);
        let mut written: Vec<PathBuf> = vec![PathBuf::from(SCENARIOS_CONFIG)];
        let mut only_for_it: BTreeMap<String, String> = BTreeMap::new();

        if let Some(org) = model.and_then(Built::org) {
            only_for_it.insert(MODEL_KEY_VARIABLE.to_string(), org.api_key.clone());
        }

        // On the requester's Claude subscription (TEAM-163): the address and token of the desktop app's
        // Claude helper, and the executor that talks to it beside the config, as for an exploration.
        let claude = match (model, claude_login) {
            (Some(Built::ClaudeLogin(_)), Some(login)) => Some(login),
            _ => None,
        };

        if let Some(login) = claude {
            only_for_it.insert(crate::claude_login::BRIDGE_VARIABLE.to_string(), login.bridge.variable());
            write_below(folder, &suite_below, CLAUDE_EXECUTOR_FILE, CLAUDE_EXECUTOR.as_bytes(), owner)
                .map_err(|error| Failure::because(format!("The executor of the verification could not be written: {error}")))?;
            written.push(PathBuf::from(CLAUDE_EXECUTOR_FILE));
        }

        let config = match model {
            Some(Built::ClaudeLogin(id)) if claude.is_some() => claude_login_scenarios_config(&place.config, job.id, id, job.app_url.as_deref()),
            _ => scenarios_config(&place.config, job.id, model.and_then(Built::org)),
        };

        write_below(folder, &suite_below, SCENARIOS_CONFIG, config.as_bytes(), owner)
            .map_err(|error| Failure::because(format!("The config of the verification could not be written: {error}")))?;

        for file in &files {
            let path = Path::new(&file.path);
            let (parent, name) = (path.parent().unwrap_or(Path::new("")), path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());
            let below = suite_below.join(parent);

            make_folders_below(folder, &suite_below, parent, owner)
                .and_then(|()| write_below(folder, &below, &name, file.content.as_bytes(), owner))
                .map_err(|error| Failure::because(format!("{} could not be written into the suite: {error}", file.path)))?;
            written.push(path.to_path_buf());
        }

        session.push(&format!("[runner] Verifying {} in {}: {}", if files.len() == 1 { "1 file of tests" } else { "the files of tests" }, place.named(), files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>().join(", ")));

        // The suite's own config must find them, as it will once they are merged.
        let mut listing = Vec::new();
        let listed = self.exec_with(session, stop, "npx", &owned(&["--no", "--", "e2e", "list", "--reporter", "json"]), &suite, Some(&mut listing), &BTreeMap::new()).await?;

        if listed != Some(0) {
            return Err(Failure::because(format!("e2e list ended with {}, so the tests could not be found in the suite.", exit_text(listed))));
        }

        let missing = not_listed(&listing, &files).map_err(Failure::Because)?;

        if !missing.is_empty() {
            return Err(Failure::because(format!(
                "The suite's test files do not include {}: pick a folder its config finds tests in.",
                missing.join(", ")
            )));
        }

        // Only now does the model take a step: the server charges a job that ends from here on
        // without a report as if it had run (`charge_unreported`), and none before.
        self.step(session, "verifying", false).await?;

        let report = suite.join(DEFAULT_OUTPUT).join(REPORT_FILE);
        let _ = std::fs::remove_file(&report);
        // On the desktop app, videos are kept safe while they are recorded (TEAM-155).
        session.stash = self.core.desktop_recording_root().map(|root| VideoStash::new(suite.join(DEFAULT_OUTPUT).join("results"), &root, job.id));
        session.watching = true;
        let ended = self.exec_with(session, stop, "npx", &scenarios_arguments(job, &files), &suite, None, &only_for_it).await;
        session.watching = false;
        self.keep_videos_safe(session, true).await;

        if ended.is_err() && session.suite_model {
            let _ = self.cancelled(session).await;
        }

        // The subscription's usage limit came during the batch (TEAM-163): the tests it cut short failed
        // for it, not for the app, and a report would leave them out for good. None is sent; the job is
        // given back and the same batch is handed again once the limit resets.
        if ended.is_ok() && claude.is_some_and(|login| login.bridge.limited().is_some()) {
            session.push("[runner] The Claude usage limit came during the batch: its report is not sent, and the batch is verified again once the limit resets.");
            self.finish_staged_videos(session, true).await;

            return Err(Failure::because(CLAUDE_LIMIT_DURING_BATCH));
        }

        // The report, then the files go: they are in no commit, and the folder goes with the job.
        let uploading = match ended {
            Ok(ended) => self.step(session, "uploading", false).await.map(|()| ended),
            Err(failure) => Err(failure),
        };
        let ended = match uploading {
            Ok(ended) => ended,
            Err(failure) => {
                self.finish_staged_videos(session, true).await;

                return Err(failure);
            }
        };

        let shown_report = Path::new(&place.shown()).join(DEFAULT_OUTPUT).join(REPORT_FILE).display().to_string();
        let bytes = match std::fs::symlink_metadata(&report) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_REPORT_BYTES => std::fs::read(&report).ok(),
            _ => None,
        };

        // A report came: the server learns from it what the run did, and the staged videos go.
        self.finish_staged_videos(session, bytes.is_none()).await;
        // Two texts, not one with a tail: e2e's own line is shown as it is, never translated.
        let Some(bytes) = bytes else {
            return Err(Failure::because(match session.said.clone() {
                Some(line) => format!("The verification left no report at {shown_report} (e2e run ended with {}): {line}", exit_text(ended)),
                None => format!("The verification left no report at {shown_report} (e2e run ended with {}). Its output is in the log.", exit_text(ended)),
            }));
        };
        // With team-hub's own suite, the folder it goes into in the repository, and that it goes there.
        let (id, dir, own) = (job.id, place.dir.clone(), place.own);

        match self.api(move |client| client.send_scenarios_report(id, &dir, own, bytes)).await {
            Ok((verified, rejected)) => session.push(&format!("[runner] The report is sent (e2e run ended with {}): {verified} verified, {rejected} left out.", exit_text(ended))),
            Err(error) => return Err(Failure::because(format!("The server did not take the report: {error}"))),
        }

        for path in &written {
            let (parent, name) = (path.parent().unwrap_or(Path::new("")), path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());

            if let Err(error) = remove_below(folder, &suite_below.join(parent), &name) {
                session.push(&format!("[runner] {} could not be taken away: {error}", path.display()));
            }
        }

        Ok(())
    }

    /// A list job, once the suites are installed: `e2e list --reporter json` in each, whose
    /// output is sent to the server rather than to the log, each pair marked with its suite. No
    /// browser, no recording, no run arguments: nothing starts but the config, which is loaded
    /// to know the tests.
    async fn list_tests(
        &self,
        job: &TestJob,
        source: &Path,
        suites: &[Suite],
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), Failure> {
        self.step(session, "listing", false).await?;

        let mut pairs: Vec<Value> = Vec::new();
        let mut size = 0usize;

        for suite in suites {
            if suites.len() > 1 {
                session.push(&format!("[runner] Listing the tests of {}", shown(&suite.dir)));
            }

            let mut listing = Vec::new();
            let arguments = owned(&["--no", "--", "e2e", "list", "--reporter", "json"]);
            let ended = self.exec_with(session, stop, "npx", &arguments, &source.join(&suite.dir), Some(&mut listing), &BTreeMap::new()).await?;

            if ended != Some(0) {
                return Err(Failure::because(format!(
                    "e2e list ended with {}. Listing a branch's tests needs e2e 0.23 or newer in the suite.",
                    exit_text(ended)
                )));
            }

            size += listing.len();

            if listing.len() >= MAX_LISTING_BYTES || size >= MAX_LISTING_BYTES {
                return Err(Failure::because(format!(
                    "e2e list printed more than {} MB; the suite is too large to list.",
                    MAX_LISTING_BYTES / 1024 / 1024
                )));
            }

            let listed = serde_json::from_slice::<Value>(&listing).ok().and_then(|mut listed| listed.get_mut("pairs").map(Value::take));
            let Some(Value::Array(listed)) = listed else {
                return Err(Failure::because(
                    "e2e list did not print the JSON it prints with --reporter json. Listing a branch's tests needs e2e 0.23 or newer.",
                ));
            };

            pairs.extend(listed.into_iter().map(|mut pair| {
                if let Value::Object(fields) = &mut pair {
                    fields.insert("suite".to_string(), Value::String(suite.dir.clone()));
                }

                pair
            }));
        }

        self.step(session, "uploading", false).await?;

        let count = pairs.len();
        let found: Vec<Value> = suites.iter().map(|suite| serde_json::json!({ "directory": suite.dir, "config": suite.config })).collect();
        let body = serde_json::to_vec(&serde_json::json!({ "suites": found, "pairs": pairs }))
            .map_err(|error| Failure::because(format!("The tests found could not be written: {error}")))?;
        let id = job.id;

        match self.api(move |client| client.send_test_list(id, body)).await {
            Ok(tests) => session.push(&format!("[runner] {tests} tests found ({count} test and target pairs)")),
            Err(error) => return Err(Failure::because(format!("The tests found could not be sent: {error}"))),
        }

        Ok(())
    }

    /// PATH, a home inside the job's folder, the browsers' folder, `CI=1`, and what the
    /// project's settings list. Nothing is inherited.
    fn environment(&self, home: &Path, settings: &JobSettings) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();

        env.insert("PATH".to_string(), std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string()));
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.insert("CI".to_string(), "1".to_string());
        env.insert(BROWSERS_VARIABLE.to_string(), self.options.folders.browsers.to_string_lossy().into_owned());
        env.extend(settings.env.clone());
        env.extend(settings.secrets.clone());
        env
    }

    /// Gives the job's folder, and the browsers kept between jobs, to the job's user.
    #[cfg(unix)]
    fn hand_over(&self, folder: &Path) -> std::io::Result<()> {
        crate::config::private_to_owner(folder);

        if let JobUser::Other { uid, gid, .. } = &self.options.user {
            give_to(folder, *uid, *gid)?;
            give_to(&self.options.folders.browsers, *uid, *gid)?;
        }

        Ok(())
    }

    #[cfg(not(unix))]
    fn hand_over(&self, _folder: &Path) -> std::io::Result<()> {
        Ok(())
    }

    /// Ends whatever the job's user still runs, wherever it put itself: a process that left
    /// its group would otherwise be there for the next job. Only with a user of the job's own.
    async fn sweep(&self) {
        #[cfg(unix)]
        if let JobUser::Other { uid, gid, .. } = &self.options.user {
            let mut command = tokio::process::Command::new("sh");

            command.args(["-c", "kill -9 -1"]).env_clear().uid(*uid).gid(*gid).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

            if let Ok(mut child) = command.spawn() {
                let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            }
        }
    }

    /// Runs one command of the job and sends what it prints to the job's log as it comes.
    /// Returns its exit code; ends it, with everything it started, when the job is cancelled,
    /// runs past its time, or the runner is told to stop.
    async fn exec(
        &self,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
        program: &str,
        arguments: &[String],
        folder: &Path,
    ) -> Result<Option<i32>, Failure> {
        self.exec_with(session, stop, program, arguments, folder, None, &BTreeMap::new()).await
    }

    /// The organization's `model` for an exploration, when it went with the job and this runner can
    /// build it in the suite of `suite_dir`; or the Codex model of an exploration on its requester's
    /// sign-in (TEAM-134). Otherwise the suite's own model is used, and when the organization's went
    /// with the job (or the sign-in was to be used), the server is told so (`Session::suite_model`).
    async fn organization_model<'a>(
        &self,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
        folder: &Path,
        suite_dir: &str,
        model: Option<Built<'a>>,
        owner: Option<(u32, u32)>,
    ) -> Result<Option<Built<'a>>, Failure> {
        let Some(built) = model else {
            session.push("[runner] Model: the suite's own model (team-hub handed no model key of the organization)");

            return Ok(None);
        };
        // Built in the config from packages the suite may not have: the runner's own, linked into
        // the suite's node_modules for this job (`@ai-sdk/openai` of a Codex model beside e2e, whose
        // `e2e/oauth/chatgpt` imports it).
        let unusable = match built {
            Built::Org(model) if !model.is_known() => format!("The organization's model speaks \"{}\", which this runner does not know; update it.", model.wire),
            Built::Org(model) => match self.add_model_packages(session, stop, folder, suite_dir, &["ai", model.package()], &[], "the organization's model", owner).await? {
                Ok(()) => return Ok(Some(built)),
                Err(reason) => format!("The organization's model could not be added: {reason}"),
            },
            // The executor needs nothing but e2e: it is written beside the config.
            Built::ClaudeLogin(_) => return Ok(Some(built)),
            Built::CodexLogin(_) => {
                match self.add_model_packages(session, stop, folder, suite_dir, &CODEX_LOGIN_PACKAGES, &["@ai-sdk/openai"], "the model of your Codex sign-in", owner).await? {
                    Ok(()) => return Ok(Some(built)),
                    Err(reason) => format!("The model of your Codex sign-in could not be added: {reason}"),
                }
            }
        };

        session.push(&format!("[runner] {unusable} The suite's own model is used."));
        session.suite_model = true;

        Ok(None)
    }

    /// The packages the organization's `model` is built with, in the suite of `suite_dir`: the
    /// runner's own, installed once, linked where the suite and e2e lack them. Why they could not
    /// be added, as the inner error; the job cancelled, out of time or the runner stopping, as the
    /// outer one.
    ///
    /// `wanted` are the packages, those of `from_e2e` among them found from e2e's own folder; `what`
    /// says in the log what they are for.
    #[allow(clippy::too_many_arguments)]
    async fn add_model_packages(
        &self,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
        folder: &Path,
        suite_dir: &str,
        wanted: &[&'static str],
        from_e2e: &'static [&'static str],
        what: &str,
        owner: Option<(u32, u32)>,
    ) -> Result<Result<(), String>, Failure> {
        let packages = match self.model_packages(session, stop, &MODEL_PACKAGES, what).await? {
            Ok(packages) => packages,
            Err(reason) => return Ok(Err(reason)),
        };
        let (place, dir, wanted) = (folder.to_path_buf(), suite_dir.to_string(), wanted.to_vec());
        let linked = match tokio::task::spawn_blocking(move || link_packages(&place, &dir, &packages, &wanted, from_e2e, owner)).await {
            Ok(Ok(linked)) => linked,
            Ok(Err(reason)) => return Ok(Err(reason)),
            Err(error) => return Ok(Err(format!("adding the model's packages failed: {error}."))),
        };

        if !linked.is_empty() {
            session.push(&format!("[runner] Added {} for {what}: the runner's own, not the suite's, for this job only", linked.join(", ")));
        }

        Ok(Ok(()))
    }

    /// The AI SDK packages of `MODEL_PACKAGES` in the runner's folder for them, installed there
    /// once (with npm, its scripts not run) and kept for the jobs after: the `node_modules`
    /// folder that holds them. Where jobs run as another user, a job reads them and cannot change
    /// them: a repository's code must not leave something there for the next job, which has a
    /// key. Where they run as the runner's own user (the desktop app, a runner that is not root),
    /// any job can change them, as it can everything else of the runner's.
    ///
    /// `packages` is `MODEL_PACKAGES`, or `SUITE_PACKAGES` for team-hub's own suite; `what` says
    /// what they are for. Each set has a folder of its own (`packages_folder`).
    async fn model_packages(&self, session: &mut Session, stop: &mut watch::Receiver<bool>, packages: &[(&str, &str)], what: &str) -> Result<Result<PathBuf, String>, Failure> {
        let folder = packages_folder(&self.options.folders.model_packages, packages);
        let modules = folder.join("node_modules");
        let (versions, placed) = (self.options.folders.model_packages.clone(), folder.clone());

        // Off the async workers: it may wait for the lock, and delete an aside.
        match tokio::task::spawn_blocking(move || model_packages_in_place(&versions, &placed)).await {
            Ok(Some(modules)) => return Ok(Ok(modules)),
            Ok(None) => {}
            Err(error) => return Ok(Err(format!("the model's packages could not be looked for: {error}."))),
        }

        let names = packages.iter().map(|(name, version)| format!("{name} {version}")).collect::<Vec<_>>().join(", ");
        session.push(&format!("[runner] Installing {names} for {what}, once for this runner"));
        self.send_log(session).await;

        let installing = self.options.folders.model_packages.join(format!(".installing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&installing);

        if let Err(error) = std::fs::create_dir_all(&installing) {
            return Ok(Err(format!("the folder for the model's packages could not be made: {error}.")));
        }

        let dependencies: serde_json::Map<String, Value> =
            packages.iter().map(|(name, version)| ((*name).to_string(), Value::String((*version).to_string()))).collect();
        let manifest = serde_json::json!({ "name": "team-hub-model-packages", "private": true, "dependencies": dependencies });

        if let Err(error) = std::fs::write(installing.join("package.json"), manifest.to_string()) {
            return Ok(Err(format!("the model's packages could not be listed: {error}.")));
        }

        let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
        let mut command = tokio::process::Command::new(npm);
        command
            .args(["install", "--ignore-scripts", "--no-audit", "--no-fund", "--omit=dev", "--loglevel=error"])
            .current_dir(&installing)
            .stdin(Stdio::null())
            .kill_on_drop(true);

        // npm is killed when it is given up on (`kill_on_drop`), and what it left goes.
        // Why npm did not install them, or why the job stops.
        let ran: Result<std::process::Output, Result<String, Failure>> = match self.within_job(session, stop, MODEL_PACKAGES_TIMEOUT, command.output()).await {
            Ok(Some(Ok(output))) => Ok(output),
            Ok(Some(Err(error))) => Err(Ok(format!("npm could not be started to install the model's packages: {error}."))),
            Ok(None) => Err(Ok(format!("installing the model's packages took longer than {} minutes.", MODEL_PACKAGES_TIMEOUT.as_secs() / 60))),
            Err(failure) => Err(Err(failure)),
        };
        let output = match ran {
            Ok(output) => output,
            Err(why) => {
                let _ = std::fs::remove_dir_all(&installing);

                return why.map(Err);
            }
        };

        if !output.status.success() {
            String::from_utf8_lossy(&output.stderr).lines().rev().take(10).collect::<Vec<_>>().into_iter().rev().for_each(|line| session.push(line));
            let _ = std::fs::remove_dir_all(&installing);

            return Ok(Err(format!("npm could not install the model's packages ({names}); its output is above.")));
        }

        // The lock is waited for, and asides are deleted, off the async workers.
        match tokio::task::spawn_blocking(move || put_model_packages_in_place(&installing, &folder, &names)).await {
            Ok(placed) => Ok(placed.map(|()| modules)),
            Err(error) => Ok(Err(format!("the model's packages could not be put in place: {error}."))),
        }
    }

    /// `work`, or `None` once `limit` has passed; given up on as a command of the job is
    /// (`exec_with`) when the job is cancelled, runs out of time or the runner stops.
    async fn within_job<T>(
        &self,
        session: &Session,
        stop: &mut watch::Receiver<bool>,
        limit: Duration,
        work: impl std::future::Future<Output = T>,
    ) -> Result<Option<T>, Failure> {
        tokio::pin!(work);
        let limit = tokio::time::sleep(limit);
        tokio::pin!(limit);
        let mut look = tokio::time::interval_at(Instant::now() + self.options.look_every, self.options.look_every);

        loop {
            tokio::select! {
                done = &mut work => return Ok(Some(done)),
                () = &mut limit => return Ok(None),
                _ = look.tick() => {
                    if self.cancelled(session).await {
                        return Err(Failure::Cancelled);
                    }
                }
                () = tokio::time::sleep_until(session.deadline) => return Err(over_time(session)),
                _ = stop.changed() => return Err(Failure::RunnerStopped),
            }
        }
    }

    /// Stages the videos recorded so far (`VideoStash::sweep`), when the job has a stash and the
    /// last look is `stash_every` ago, or `now`.
    async fn keep_videos_safe(&self, session: &mut Session, now: bool) {
        let Some(mut stash) = session.stash.take() else { return };

        if !now && !stash.is_due(self.options.stash_every) {
            session.stash = Some(stash);
            return;
        }

        match tokio::task::spawn_blocking(move || (stash.sweep(), stash)).await {
            Ok((lines, stash)) => {
                lines.iter().for_each(|line| session.push(line));
                session.stash = Some(stash);
            }
            Err(error) => session.push(&format!("[runner] Videos are no longer kept safe while the job runs: {error}")),
        }
    }

    /// Ends the job's stash: `keep`, when no report says which videos the job made, keeps every
    /// staged one as a recording; otherwise the staged videos go.
    async fn finish_staged_videos(&self, session: &mut Session, keep: bool) {
        let Some(stash) = session.stash.take() else { return };
        let finished = tokio::task::spawn_blocking(move || match keep {
            true => stash.keep_all(),
            false => {
                stash.discard();
                Vec::new()
            }
        });

        if let Ok(lines) = finished.await {
            lines.iter().for_each(|line| session.push(line));
        }
    }

    /// `exec`, with what the command prints on stdout kept in `captured` (up to
    /// `MAX_LISTING_BYTES`) instead of sent to the log. Its stderr still goes to the log.
    /// `only_for_it` is added to the job's environment for this command alone.
    #[allow(clippy::too_many_arguments)]
    async fn exec_with(
        &self,
        session: &mut Session,
        stop: &mut watch::Receiver<bool>,
        program: &str,
        arguments: &[String],
        folder: &Path,
        captured: Option<&mut Vec<u8>>,
        only_for_it: &BTreeMap<String, String>,
    ) -> Result<Option<i32>, Failure> {
        session.push(&format!("$ {program} {}", arguments.join(" ")));

        let job_folder = self.options.folders.jobs.join(session.id.to_string());
        let (program, arguments) = match &self.options.hidden {
            Some(hidden) => ("bwrap".to_string(), confined(&job_folder, &self.options.folders.browsers, hidden, program, arguments)),
            None => (program.to_string(), arguments.to_vec()),
        };
        let mut command = tokio::process::Command::new(&program);

        command
            .args(&arguments)
            .current_dir(folder)
            .env_clear()
            .envs(&session.env)
            .envs(only_for_it)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        {
            command.process_group(0);

            if let JobUser::Other { uid, gid, .. } = &self.options.user {
                command.uid(*uid).gid(*gid);
                // SAFETY: runs in the child between fork and exec and only makes one system
                // call: from here on no program it starts can gain rights (a setuid binary).
                // Linux has that call; elsewhere the job runs as the other user without it.
                #[cfg(target_os = "linux")]
                unsafe {
                    command.pre_exec(|| match libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) {
                        0 => Ok(()),
                        _ => Err(std::io::Error::last_os_error()),
                    });
                }
            }
        }

        let program = program.as_str();
        let mut child = command.spawn().map_err(|error| {
            // The usual reason beside a missing program: the job's user cannot get to its folder.
            let hint = match (&self.options.user, error.kind()) {
                (JobUser::Other { name, .. }, std::io::ErrorKind::PermissionDenied) => {
                    format!(". User {name} has to be able to pass through every folder above {}", self.options.folders.jobs.display())
                }
                _ => String::new(),
            };

            Failure::because(format!("{program} could not be started: {error}{hint}"))
        })?;
        let group = child.id();
        let (lines, mut printed) = mpsc::unbounded_channel::<String>();

        session.groups.extend(group);

        let kept = match (child.stdout.take(), captured.is_some()) {
            (Some(output), true) => Some(tokio::spawn(keep(output))),
            (Some(output), false) => {
                tokio::spawn(forward(output, lines.clone()));
                None
            }
            (None, _) => None,
        };

        if let Some(output) = child.stderr.take() {
            tokio::spawn(forward(output, lines.clone()));
        }

        drop(lines);

        let mut send = tokio::time::interval_at(Instant::now() + self.options.log_every, self.options.log_every);
        let mut look = tokio::time::interval_at(Instant::now() + self.options.look_every, self.options.look_every);
        let ended: Result<Option<i32>, Failure> = loop {
            tokio::select! {
                status = child.wait() => break Ok(status.ok().and_then(|status| status.code())),
                Some(line) = printed.recv() => session.push(&line),
                _ = send.tick() => self.send_log(session).await,
                _ = look.tick() => {
                    if self.cancelled(session).await {
                        break Err(Failure::Cancelled);
                    }

                    self.keep_videos_safe(session, false).await;
                }
                () = tokio::time::sleep_until(session.deadline) => break Err(over_time(session)),
                _ = stop.changed() => break Err(Failure::RunnerStopped),
            }
        };

        // Whatever the command left running, which may also hold its output open.
        if let Some(group) = group {
            kill_group(group);
        }

        if ended.is_err() {
            let _ = child.wait().await;
        }

        while let Ok(Some(line)) = tokio::time::timeout(Duration::from_millis(300), printed.recv()).await {
            session.push(&line);
        }

        self.send_log(session).await;

        if let (Some(kept), Some(captured)) = (kept, captured) {
            // The command has ended; its output is read to the end, or given up on.
            if let Ok(Ok(bytes)) = tokio::time::timeout(Duration::from_secs(5), kept).await {
                *captured = bytes;
            }
        }

        ended
    }
}

/// A job stopped at the project's limit for one, or at its exploration's own time limit and the
/// margin when that is longer (TEAM-133).
fn over_time(session: &Session) -> Failure {
    Failure::because(match session.explore_minutes {
        Some(minutes) => format!(
            "Stopped after {} minutes, the exploration's time limit of {minutes} minutes plus {EXPLORE_MARGIN_MINUTES} for cloning, installing and uploading.",
            session.timeout_minutes
        ),
        None => format!("Stopped after {} minutes, the project's limit for a job.", session.timeout_minutes),
    })
}

/// The minutes a job may take, from the project's limit (`project_minutes`), and the exploration's
/// own time limit in whole minutes when that sets them instead (TEAM-133): an exploration with a
/// time limit gets it and `EXPLORE_MARGIN_MINUTES` for cloning, installing and uploading, when that
/// is longer than the project's limit.
fn job_minutes(job: &TestJob, project_minutes: u64) -> (u64, Option<u64>) {
    let limit = project_minutes.clamp(1, MAX_TIMEOUT_MINUTES);
    let explore_minutes = match job.kind.as_str() {
        "explore" => job.timeout_ms.filter(|ms| EXPLORE_TIMEOUT_MS.contains(ms)).map(|ms| (ms as u64).div_ceil(60_000)),
        _ => None,
    };

    match explore_minutes {
        Some(minutes) if minutes + EXPLORE_MARGIN_MINUTES > limit => (minutes + EXPLORE_MARGIN_MINUTES, Some(minutes)),
        _ => (limit, None),
    }
}

/// What a listing may print: more is not read.
const MAX_LISTING_BYTES: usize = 16 * 1024 * 1024;

/// Reads a command's stdout whole, up to `MAX_LISTING_BYTES`; the rest is drained unread.
async fn keep(mut output: impl AsyncRead + Unpin) -> Vec<u8> {
    use tokio::io::AsyncReadExt;

    let mut bytes = Vec::new();
    let mut chunk = [0u8; 64 * 1024];

    while let Ok(read) = output.read(&mut chunk).await {
        if read == 0 {
            break;
        }

        if bytes.len() < MAX_LISTING_BYTES {
            bytes.extend_from_slice(&chunk[..read.min(MAX_LISTING_BYTES - bytes.len())]);
        }
    }

    bytes
}

/// The command inside bubblewrap: the whole disk read-only, a `/tmp` of its own, the job's
/// folder and the browsers' folder writable, and the hidden folders empty. The network
/// stays: a suite has to reach the application it tests.
fn confined(job_folder: &Path, browsers: &Path, hidden: &[PathBuf], program: &str, arguments: &[String]) -> Vec<String> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut wrapped = owned(&["--die-with-parent", "--unshare-pid", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);

    for folder in [job_folder, browsers] {
        wrapped.extend(["--bind".to_string(), text(folder), text(folder)]);
    }

    for path in hidden.iter().filter(|path| path.exists() && !job_folder.starts_with(path)) {
        match path.is_dir() {
            true => wrapped.extend(["--tmpfs".to_string(), text(path)]),
            false => wrapped.extend(["--ro-bind".to_string(), "/dev/null".to_string(), text(path)]),
        }
    }

    wrapped.extend(["--".to_string(), program.to_string()]);
    wrapped.extend(arguments.iter().cloned());
    wrapped
}

/// What `npx` runs for an exploration (docs/e2e-jobs.md → "Exploring the app"): `e2e explore`
/// with the goal as one argument (never split as run arguments are), before the options, then
/// the config that opens the job's address, the output folder, and the job's recording modes, then
/// the steps and the time limit the job names, only when it names them (TEAM-133). No run arguments:
/// they are `e2e run`'s. The options are those of `e2e explore` in the e2e package's
/// `docs/reference/cli.mdx`.
pub fn explore_arguments(job: &TestJob) -> Result<Vec<String>, String> {
    let goal = job.goal.as_deref().map(str::trim).filter(|goal| !goal.is_empty()).ok_or("The job names no goal to explore toward.")?;

    if goal.starts_with('-') {
        return Err("The goal of the exploration starts with -, which e2e would take for an option.".to_string());
    }

    let mut arguments = owned(&["--no", "--", "e2e", "explore"]);

    arguments.push(goal.to_string());
    arguments.extend(owned(&["--config", EXPLORE_CONFIG, "--output", DEFAULT_OUTPUT]));

    // Signed in as a session a setup test of the suite saves (`docs/explore.mdx` → "Start signed in").
    if let Some(session) = job.session.as_deref().map(str::trim).filter(|session| !session.is_empty()) {
        let fits = session.len() <= 64
            && session.chars().next().is_some_and(|first| first.is_ascii_alphanumeric())
            && session.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'));

        if !fits {
            return Err(format!("\"{session}\" is not the name of a session: letters, digits, '.', '_' and '-', starting with a letter or a digit."));
        }

        arguments.extend(["--session".to_string(), session.to_string()]);
    }
    // An exploration is one attempt: a retry mode would record nothing.
    arguments.push(format!("--video={}", match mode(&job.video, "on") {
        "on-first-retry" => "on",
        asked => asked,
    }));
    arguments.push(format!("--trace={}", mode(&job.trace, "on")));

    // Its budgets, when it names them: left out, e2e's defaults (8 steps, 600000 ms).
    if let Some(steps) = job.max_steps {
        if !EXPLORE_STEPS.contains(&steps) {
            return Err(format!("{steps} is not a number of steps an exploration can take: 1 to 100."));
        }

        arguments.extend(["--max-steps".to_string(), steps.to_string()]);
    }

    if let Some(ms) = job.timeout_ms {
        if !EXPLORE_TIMEOUT_MS.contains(&ms) {
            return Err(format!("{ms} ms is not a time limit an exploration can have: 180000 to 7200000 ms (3 minutes to 2 hours)."));
        }

        arguments.extend(["--timeout".to_string(), ms.to_string()]);
    }

    Ok(arguments)
}

/// The config an exploration runs with: the suite's own (`suite_config`, the file beside it),
/// with its first target, the one `e2e explore` opens, pointed at `app_url` and starting no app
/// command of its own. So the exploration opens the address the job was asked for, whatever the
/// suite's config says, and the suite keeps its agents, models, secrets and sessions.
///
/// With `model`, the organization's model from team-hub becomes `agents.default.model` unless the
/// suite's own `agents.default` has a model or an executor of its own, which is decided when the
/// config loads: the suite's own wins. It is built with the AI SDK provider package of its wire
/// format (`createAnthropic` for "messages", `createOpenAICompatible` for "chat", and for OpenAI
/// `createOpenAI(...).responses`, its Responses API, since TEAM-115), with the key
/// from `MODEL_KEY_VARIABLE`: the key itself is never in the file. The config says in the log
/// which model it took.
///
/// With `brief`, what team-hub knows from earlier explorations of the project (TEAM-29) is added
/// after the suite's own instructions of its default agent (`agents.default.system`, e2e's
/// `docs/reference/config.mdx`: "How the acting agent should work, appended to the built-in rules.
/// Only the act loop reads it."), which `e2e explore` joins before its own rules
/// (`dist/explore/executor.js`). Never to the goal. A suite whose default agent has an executor of
/// its own keeps it as it is: e2e refuses `system` beside `executor` (`INVALID_CONFIG`). The config
/// says in the log which it was.
pub fn explore_config(suite_config: &str, app_url: &str, job_id: i64, model: Option<&JobModel>, brief: Option<&str>) -> String {
    team_hub_config(suite_config, Purpose::Explore(app_url, brief), job_id, model.map(Built::Org))
}

/// The config of an exploration on its requester's own Codex (ChatGPT) sign-in (TEAM-134), as
/// `explore_config` writes it, with `chatgpt(model)` of e2e (`e2e/oauth/chatgpt`) for a suite that
/// brings no model of its own. The sign-in is not in the file: e2e reads it from
/// `OAUTH_CREDENTIALS_VARIABLE`, and the config registers its access token as one of the run's
/// secrets (`CODEX_ACCESS_SECRET`), also for a suite that brings its own model. A suite whose e2e has no
/// `e2e/oauth/chatgpt` (one from before 0.25) makes the config say so (`NO_CHATGPT_SAID`) and fail.
pub fn codex_login_explore_config(suite_config: &str, app_url: &str, job_id: i64, model: &str, brief: Option<&str>) -> String {
    team_hub_config(suite_config, Purpose::Explore(app_url, brief), job_id, Some(Built::CodexLogin(model)))
}

/// The config of an exploration on its requester's own Claude subscription (TEAM-157): the suite's,
/// pointed at the app, its default agent an executor (`CLAUDE_EXECUTOR_FILE`) whose model the desktop
/// app's Claude helper runs, unless the suite brings its own model or executor. Nothing of the login is
/// in it; the helper's address and token are read from `BRIDGE_VARIABLE`.
pub fn claude_login_explore_config(suite_config: &str, app_url: &str, job_id: i64, model: &str, brief: Option<&str>) -> String {
    team_hub_config(suite_config, Purpose::Explore(app_url, brief), job_id, Some(Built::ClaudeLogin(model)))
}

/// The config the tests made from an exploration are verified with (docs/e2e-jobs.md → "Scenarios
/// from an exploration"): the suite's own, as it is, so they run as they will once merged, with the
/// organization's `model` as for an exploration (`explore_config`) when one went with the job.
pub fn scenarios_config(suite_config: &str, job_id: i64, model: Option<&JobModel>) -> String {
    team_hub_config(suite_config, Purpose::Scenarios, job_id, model.map(Built::Org))
}

/// The config the tests made from an exploration are verified with on the requester's own Claude
/// subscription (TEAM-163): `scenarios_config`, its default agent the executor of
/// `claude_login_explore_config` for a suite that brings no model or executor. The executor keeps the
/// model on the origin of the app the tests run against: the suite's first target's, which the config
/// leaves as it is, else the job's `app_url` (the address the exploration explored).
pub fn claude_login_scenarios_config(suite_config: &str, job_id: i64, model: &str, app_url: Option<&str>) -> String {
    team_hub_config(suite_config, Purpose::ClaudeScenarios(app_url.map(str::trim).filter(|url| !url.is_empty())), job_id, Some(Built::ClaudeLogin(model)))
}

/// The config a scenario composed in team-hub runs with (docs/e2e-jobs.md → "Running a scenario"):
/// team-hub's own suite's, as it is (it opens the app from `APP_URL` and registers the secrets the
/// scenario's steps name), with the organization's `model` as for an exploration (`explore_config`).
pub fn scenario_run_config(suite_config: &str, job_id: i64, model: Option<&JobModel>) -> String {
    team_hub_config(suite_config, Purpose::ScenarioRun, job_id, model.map(Built::Org))
}

/// What a config of the runner's is for.
#[derive(Clone, Copy)]
enum Purpose<'a> {
    /// An exploration, its first target opening this address, its agent told what is known (`brief`).
    Explore(&'a str, Option<&'a str>),
    /// The verification of the tests made from an exploration.
    Scenarios,
    /// The same on the requester's Claude subscription, with the address of the app the executor keeps
    /// the model on, when the job names one (TEAM-163).
    ClaudeScenarios(Option<&'a str>),
    /// A scenario composed in team-hub.
    ScenarioRun,
}

/// `explore_config`, `scenarios_config` and `scenario_run_config`. With the organization's model,
/// its key is registered as one of the run's secrets (`MODEL_KEY_VARIABLE`), merged into the suite's
/// own: e2e redacts the key variables of the providers it knows, but not this one, which a key passed
/// in code is (`docs/reference/security.mdx` → "Provider keys"), so a key that showed on a page or in
/// a tool result would otherwise reach the report and the trace as it is.
fn team_hub_config(suite_config: &str, purpose: Purpose<'_>, job_id: i64, model: Option<Built<'_>>) -> String {
    let text = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    let base = text(&format!("./{suite_config}"));
    let app_url = match purpose {
        Purpose::Explore(app_url, _) => Some(app_url),
        Purpose::Scenarios | Purpose::ClaudeScenarios(_) | Purpose::ScenarioRun => None,
    };
    let mut config = match purpose {
        Purpose::Explore(app_url, None) => format!(
            "// Written by the team-hub runner for exploration job {job_id}: the suite's own config, with its first\n\
             // target opening the address the exploration was asked for instead of starting the app itself.\n\
             import config from {base};\n\
             \n\
             const url = {};\n\
             const [first, ...others] = config.targets;\n",
            text(app_url)
        ),
        Purpose::Explore(app_url, Some(brief)) => format!(
            "// Written by the team-hub runner for exploration job {job_id}: the suite's own config, with its first\n\
             // target opening the address the exploration was asked for instead of starting the app itself.\n\
             import suite from {base};\n\
             \n\
             // What team-hub knows from earlier explorations of the project (TEAM-29), for the acting agent alone:\n\
             // after the suite's own instructions of its default agent, which only the act loop reads. A suite whose\n\
             // agent has an executor of its own keeps it as it is: e2e refuses instructions beside an executor.\n\
             const brief = {};\n\
             const suiteAgent = suite.agents?.default;\n\
             const briefed = suiteAgent?.executor === undefined;\n\
             const config = briefed\n\
             \x20 ? {{\n\
             \x20     ...suite,\n\
             \x20     agents: {{\n\
             \x20       ...suite.agents,\n\
             \x20       default: {{ ...suiteAgent, system: [suiteAgent?.system, brief].filter((part) => typeof part === \"string\" && part.trim() !== \"\").join(\"\\n\\n\") }},\n\
             \x20     }},\n\
             \x20   }}\n\
             \x20 : suite;\n\
             \n\
             // Once, though every process of the run loads the config.\n\
             if (process.env.TEAM_HUB_BRIEF_SAID === undefined) {{\n\
             \x20 process.env.TEAM_HUB_BRIEF_SAID = \"1\";\n\
             \x20 console.log(briefed ? {} : {});\n\
             }}\n\
             \n\
             const url = {};\n\
             const [first, ...others] = config.targets;\n",
            text(brief),
            text(BRIEF_HANDED_SAID),
            text(BRIEF_NOT_HANDED_SAID),
            text(app_url)
        ),
        Purpose::Scenarios => format!(
            "// Written by the team-hub runner for test job {job_id}, which verifies tests made from an exploration:\n\
             // the suite's own config, with the organization's model where the suite brings none.\n\
             import config from {base};\n"
        ),
        // `url` is the app's address the Claude executor keeps the model on: nothing is opened from it.
        Purpose::ClaudeScenarios(url) => format!(
            "// Written by the team-hub runner for test job {job_id}, which verifies tests made from an exploration:\n\
             // the suite's own config, with the model of the requester's Claude subscription where the suite brings none.\n\
             import config from {base};\n\
             \n\
             const url = {};\n",
            url.map(|url| format!("config.targets?.[0]?.app?.url ?? {}", text(url))).unwrap_or_else(|| "config.targets?.[0]?.app?.url".to_string())
        ),
        Purpose::ScenarioRun => format!(
            "// Written by the team-hub runner for test job {job_id}, which runs a scenario composed in team-hub:\n\
             // team-hub's own suite's config, with the organization's model.\n\
             import config from {base};\n"
        ),
    };
    // The address the exploration opens, for its first target; nothing for the tests made from one.
    let targets = match app_url {
        Some(_) => "\x20 targets: [{ ...first, app: { ...first.app, url, command: undefined, readyUrl: undefined } }, ...others],\n",
        None => "",
    };

    let Some(model) = model.filter(|model| model.is_known()) else {
        config.push_str(&format!(
            "\n\
             export default {{\n\
             \x20 ...config,\n\
             {targets}\
             }};\n"
        ));

        return config;
    };

    let model = match model {
        Built::Org(model) => model,
        Built::CodexLogin(id) => {
            config.push_str(&codex_login_model(id, &targets));

            return config;
        }
        Built::ClaudeLogin(id) => {
            config.push_str(&claude_login_model(id, &targets));

            return config;
        }
    };
    let id = text(&model.model);
    let built = match model.wire.as_str() {
        "messages" => format!(
            "\x20 const {{ createAnthropic }} = await import(\"@ai-sdk/anthropic\");\n\
             \n\
             \x20 return createAnthropic({{ apiKey: process.env.{MODEL_KEY_VARIABLE}, baseURL: {} }})({id});\n",
            text(&format!("{}/v1", model.api_url.trim_end_matches('/')))
        ),
        // OpenAI's Responses API (`/v1/responses`): Chat Completions refuses function tools beside a
        // reasoning effort. No name, so that e2e's own hints for "openai*.responses" still apply, and
        // nothing rewrites the request.
        _ if model.uses_responses() => format!(
            "\x20 const {{ createOpenAI }} = await import(\"@ai-sdk/openai\");\n\
             \x20 const provider = createOpenAI({{ apiKey: process.env.{MODEL_KEY_VARIABLE}, baseURL: {} }});\n\
             \n\
             \x20 return provider.responses({id});\n",
            text(model.api_url.trim_end_matches('/'))
        ),
        _ => {
            let system_role = model.system_role.as_deref().filter(|role| *role != "system");
            let max_tokens_field = model.max_tokens_field.as_deref().filter(|field| *field != "max_tokens");
            // The request as the provider wants it, where it differs from a plain Chat Completions one.
            let transform = match (system_role, max_tokens_field) {
                (None, None) => String::new(),
                (role, field) => format!(
                    ",\n\
                     \x20   transformRequestBody: (body) => {{\n\
                     \x20     const {{ max_tokens, messages, ...rest }} = body;\n\
                     \n\
                     \x20     return {{\n\
                     \x20       ...rest,\n\
                     \x20       ...(max_tokens === undefined ? {{}} : {{ [{}]: max_tokens }}),\n\
                     \x20       ...(messages === undefined ? {{}} : {{ messages: messages.map((message) => (message.role === \"system\" ? {{ ...message, role: {} }} : message)) }}),\n\
                     \x20     }};\n\
                     \x20   }}",
                    text(field.unwrap_or("max_tokens")),
                    text(role.unwrap_or("system"))
                ),
            };

            format!(
                "\x20 const {{ createOpenAICompatible }} = await import(\"@ai-sdk/openai-compatible\");\n\
                 \x20 const provider = createOpenAICompatible({{\n\
                 \x20   name: {},\n\
                 \x20   apiKey: process.env.{MODEL_KEY_VARIABLE},\n\
                 \x20   baseURL: {}{transform},\n\
                 \x20 }});\n\
                 \n\
                 \x20 return provider.chatModel({id});\n",
                text(&model.provider),
                text(model.api_url.trim_end_matches('/'))
            )
        }
    };
    let said = text(&format!("[runner] Model: {} (the organization's key)", model.shown()));
    let own = text(SUITE_MODEL_SAID);
    // OpenAI keeps no copy of the conversation; options the suite's agent sets for it win.
    let options = match model.uses_responses() {
        true => ", providerOptions: { ...own?.providerOptions, openai: { store: false, ...own?.providerOptions?.openai } }",
        false => "",
    };

    config.push_str(&format!(
        "\n\
         // The organization's model from team-hub, for a suite that brings none: its own model or executor wins.\n\
         const own = config.agents?.default;\n\
         const suiteHasModel = own?.model !== undefined || own?.executor !== undefined;\n\
         \n\
         async function organizationModel() {{\n\
         {built}\
         }}\n\
         \n\
         const agents = suiteHasModel ? config.agents : {{ ...config.agents, default: {{ ...own, model: await organizationModel(){options} }} }};\n\
         \n\
         // The organization's key is one of the run's secrets, beside the suite's own, so that e2e redacts it\n\
         // wherever it shows; a value shorter than e2e takes for a secret is left out rather than refused.\n\
         const key = process.env.{MODEL_KEY_VARIABLE};\n\
         const secrets = key !== undefined && [...key].length >= 6 ? {{ ...config.secrets, {MODEL_KEY_VARIABLE}: key }} : config.secrets;\n\
         \n\
         // Once, though every process of the run loads the config.\n\
         if (process.env.TEAM_HUB_MODEL_SAID === undefined) {{\n\
         \x20 process.env.TEAM_HUB_MODEL_SAID = \"1\";\n\
         \x20 console.log(suiteHasModel ? {own} : {said});\n\
         }}\n\
         \n\
         export default {{\n\
         \x20 ...config,\n\
         \x20 agents,\n\
         \x20 ...(secrets === undefined ? {{}} : {{ secrets }}),\n\
         {targets}\
         }};\n"
    ));

    config
}

/// What the config of an exploration on a Codex sign-in wraps `chatgpt()`'s model in (TEAM-156): when a
/// request is answered 429 for the sign-in's usage limit, it prints `USAGE_LIMIT_SAID` once, with when
/// the limit resets (from the answer's body, else its `x-codex-…-reset-after-seconds` headers) or
/// "unknown", and the error goes on as it was. The body's fields are read loosely: `resets_at` (seconds
/// since the epoch, or milliseconds), `resets_in_seconds`, at its top or under `error`. The two methods
/// are replaced on the model itself, neither a copy nor a `Proxy` of it: the methods on its prototype,
/// its private fields and the symbols `chatgpt()` sets all still work (a `Proxy` would be `this` to
/// every other method, which then could not read a private field).
const USAGE_LIMIT_WATCH: &str = r#"
// When the sign-in answers that its usage limit is reached, the log is told once when it resets, and the error
// goes on as it was: the runner then gives the job back and takes nothing on the sign-in until then.
let usageLimitSaid = false;

function usageLimitReset(error) {
  const now = Date.now() / 1000;
  const seen = new Set();
  const errors = [error];

  while (errors.length > 0) {
    const current = errors.shift();

    if (current === null || typeof current !== "object" || seen.has(current)) {
      continue;
    }

    seen.add(current);
    errors.push(current.lastError, current.cause, ...(Array.isArray(current.errors) ? current.errors : []));

    const body = typeof current.responseBody === "string" ? current.responseBody : "";

    if (current.statusCode !== 429 || !/usage.?limit/i.test(body + " " + String(current.message))) {
      continue;
    }

    let parsed;

    try {
      parsed = JSON.parse(body);
    } catch {
      parsed = undefined;
    }

    const said = (parsed !== null && typeof parsed === "object" ? parsed.error ?? parsed : undefined) ?? {};
    const ahead = (times) => times.filter((time) => Number.isFinite(time) && time > now);
    const resetsAt = Number(said.resets_at);
    const told = ahead([resetsAt > 1e12 ? resetsAt / 1000 : resetsAt, now + Number(said.resets_in_seconds)]);
    const headers = Object.entries(current.responseHeaders ?? {}).filter(([name]) => /^x-codex-.*reset-after-seconds$/i.test(name));
    const times = told.length > 0 ? told : ahead(headers.map(([, seconds]) => now + Number(seconds)));

    return times.length > 0 ? String(Math.round(Math.min(...times))) : "unknown";
  }

  return undefined;
}

function watchedForUsageLimit(model) {
  for (const name of ["doGenerate", "doStream"]) {
    const call = model?.[name];

    if (typeof call !== "function") {
      continue;
    }

    async function watched(...args) {
      try {
        return await call.apply(this, args);
      } catch (error) {
        const reset = usageLimitReset(error);

        if (reset !== undefined && !usageLimitSaid) {
          usageLimitSaid = true;
          console.log(USAGE_LIMIT_SAID + reset);
        }

        throw error;
      }
    }

    try {
      Object.defineProperty(model, name, { configurable: true, writable: true, value: watched });
    } catch {
      // A model that cannot be changed is used as it is.
    }
  }

  return model;
}
"#;

/// The end of `codex_login_explore_config`: `chatgpt(model)` of e2e for a suite that brings no model
/// (its own model or executor wins, as over the organization's), and what the log is told of it.
/// Nothing of the sign-in is written: `chatgpt()` reads it from `OAUTH_CREDENTIALS_VARIABLE` and keeps
/// no copy on the server (`store: false`). Its access token is registered as one of the run's secrets
/// (`CODEX_ACCESS_SECRET`), whichever model runs: `chatgpt()` registers it only at its first request,
/// so without that a suite with a model of its own, or what runs before the first request, would
/// leave it unredacted in the report and its files.
fn codex_login_model(model: &str, targets: &str) -> String {
    let text = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    let said = text(&format!("[runner] Model: chatgpt / {model} (your Codex sign-in)"));
    let watch = USAGE_LIMIT_WATCH.replace("USAGE_LIMIT_SAID", &text(USAGE_LIMIT_SAID));

    format!(
        "\n\
         // The model of the requester's own Codex (ChatGPT) sign-in, for a suite that brings none: its own model or\n\
         // executor wins. e2e reads the sign-in from {OAUTH_CREDENTIALS_VARIABLE}; an e2e from before 0.25 has no chatgpt().\n\
         const own = config.agents?.default;\n\
         const suiteHasModel = own?.model !== undefined || own?.executor !== undefined;\n\
         \n\
         async function codexModel() {{\n\
         \x20 let chatgpt;\n\
         \n\
         \x20 try {{\n\
         \x20   ({{ chatgpt }} = await import(\"e2e/oauth/chatgpt\"));\n\
         \x20 }} catch (error) {{\n\
         \x20   // Node's error for a subpath an exports map leaves out, or, for an e2e without one, for a file not\n\
         \x20   // there; Bun's names the package e2e, which loaded this config, so is there. Not one about a\n\
         \x20   // package e2e/oauth/chatgpt itself imports (that names the package, or a path with e2e/dist/oauth).\n\
         \x20   const message = String(error?.message);\n\
         \x20   const missing = error?.code === \"ERR_MODULE_NOT_FOUND\" && (/[\\\\/]e2e[\\\\/]oauth[\\\\/]chatgpt\\b/.test(message) || message.includes(\"Cannot find package 'e2e' \"));\n\
         \n\
         \x20   if (error?.code === \"ERR_PACKAGE_PATH_NOT_EXPORTED\" || message.includes(\"'e2e/oauth/chatgpt'\") || missing) {{\n\
         \x20     console.log({});\n\
         \x20   }}\n\
         \n\
         \x20   throw error;\n\
         \x20 }}\n\
         \n\
         \x20 return watchedForUsageLimit(await chatgpt({}));\n\
         }}\n\
         {watch}\n\
         const agents = suiteHasModel ? config.agents : {{ ...config.agents, default: {{ ...own, model: await codexModel() }} }};\n\
         \n\
         // The sign-in's access token is one of the run's secrets, beside the suite's own, so that e2e redacts it\n\
         // from the start, also when the suite's own model runs: chatgpt() registers it only at its first request.\n\
         let access;\n\
         \n\
         try {{\n\
         \x20 access = JSON.parse(process.env.{OAUTH_CREDENTIALS_VARIABLE} ?? \"\")?.openai?.access;\n\
         }} catch {{\n\
         \x20 access = undefined;\n\
         }}\n\
         \n\
         const secrets = typeof access === \"string\" && [...access].length >= 6 ? {{ ...config.secrets, {CODEX_ACCESS_SECRET}: access }} : config.secrets;\n\
         \n\
         // Once, though every process of the run loads the config.\n\
         if (process.env.TEAM_HUB_MODEL_SAID === undefined) {{\n\
         \x20 process.env.TEAM_HUB_MODEL_SAID = \"1\";\n\
         \x20 console.log(suiteHasModel ? {} : {said});\n\
         }}\n\
         \n\
         export default {{\n\
         \x20 ...config,\n\
         \x20 agents,\n\
         \x20 ...(secrets === undefined ? {{}} : {{ secrets }}),\n\
         {targets}\
         }};\n",
        text(NO_CHATGPT_SAID),
        text(model),
        text(SUITE_MODEL_SAID),
    )
}

/// The end of `claude_login_explore_config`: for a suite that brings no model and no executor, its
/// default agent becomes the runner's Claude executor, imported from beside the config, with the agent's
/// instructions (the suite's, with team-hub's brief) and tools given to the executor, since e2e refuses
/// both beside one. `e2e/agent` is imported here and handed over: a suite whose e2e cannot explore with
/// a custom executor (before 0.26) says so before the config fails to load. The helper's token is one of
/// the run's secrets, so that e2e redacts it.
fn claude_login_model(model: &str, targets: &str) -> String {
    let text = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    let said = text(&format!("[runner] Model: claude / {model} (your Claude subscription)"));
    let bridge = crate::claude_login::BRIDGE_VARIABLE;

    format!(
        "\n\
         // The model of the requester's own Claude subscription, for a suite that brings none: its own model or\n\
         // executor wins. The desktop app runs it; this job reaches it at the address in {bridge}.\n\
         const own = config.agents?.default;\n\
         const suiteHasModel = own?.model !== undefined || own?.executor !== undefined;\n\
         const bridge = process.env.{bridge} ?? \"\";\n\
         \n\
         // The suite's e2e version, when it can be read: explore runs a custom executor from 0.26 on.\n\
         async function e2eVersion() {{\n\
         \x20 try {{\n\
         \x20   const {{ createRequire }} = await import(\"node:module\");\n\
         \x20   const {{ readFileSync }} = await import(\"node:fs\");\n\
         \x20   const {{ dirname, join }} = await import(\"node:path\");\n\
         \x20   let folder = dirname(createRequire(import.meta.url).resolve(\"e2e\"));\n\
         \n\
         \x20   for (let up = 0; up < 4; up += 1, folder = dirname(folder)) {{\n\
         \x20     try {{\n\
         \x20       const found = JSON.parse(readFileSync(join(folder, \"package.json\"), \"utf8\"));\n\
         \n\
         \x20       if (found.name === \"e2e\") return String(found.version);\n\
         \x20     }} catch {{\n\
         \x20       // Not this folder.\n\
         \x20     }}\n\
         \x20   }}\n\
         \x20 }} catch {{\n\
         \x20   // Not to be read: the functions decide.\n\
         \x20 }}\n\
         \n\
         \x20 return undefined;\n\
         }}\n\
         \n\
         async function claudeAgent() {{\n\
         \x20 let agent;\n\
         \n\
         \x20 try {{\n\
         \x20   agent = await import(\"e2e/agent\");\n\
         \x20 }} catch {{\n\
         \x20   agent = undefined;\n\
         \x20 }}\n\
         \n\
         \x20 const [major, minor] = ((await e2eVersion()) ?? \"0.26\").split(\".\").map(Number);\n\
         \x20 const tooOld = major === 0 && minor < 26;\n\
         \x20 const missing = [\"createGrammarTools\", \"createVerdictTool\", \"createProjectTools\"].some((name) => typeof agent?.[name] !== \"function\");\n\
         \n\
         \x20 if (tooOld || missing) {{\n\
         \x20   console.log({});\n\
         \x20   throw new Error({});\n\
         \x20 }}\n\
         \n\
         \x20 const {{ createClaudeExecutor }} = await import(\"./{CLAUDE_EXECUTOR_FILE}\");\n\
         \x20 const {{ system, tools, ...rest }} = own ?? {{}};\n\
         \n\
         \x20 return {{ ...rest, executor: createClaudeExecutor({{ agent, bridge, appUrl: url, model: {}, system, tools }}) }};\n\
         }}\n\
         \n\
         const agents = suiteHasModel ? config.agents : {{ ...config.agents, default: await claudeAgent() }};\n\
         \n\
         // The helper's token is one of the run's secrets, beside the suite's own, so that e2e redacts it.\n\
         const token = bridge.slice(bridge.lastIndexOf(\"|\") + 1);\n\
         const secrets = [...token].length >= 6 ? {{ ...config.secrets, {CLAUDE_TOKEN_SECRET}: token }} : config.secrets;\n\
         \n\
         // Once, though every process of the run loads the config.\n\
         if (process.env.TEAM_HUB_MODEL_SAID === undefined) {{\n\
         \x20 process.env.TEAM_HUB_MODEL_SAID = \"1\";\n\
         \x20 console.log(suiteHasModel ? {} : {said});\n\
         }}\n\
         \n\
         export default {{\n\
         \x20 ...config,\n\
         \x20 agents,\n\
         \x20 ...(secrets === undefined ? {{}} : {{ secrets }}),\n\
         {targets}\
         }};\n",
        text(NO_CLAUDE_AGENT_SAID),
        text(NO_CLAUDE_AGENT),
        text(model),
        text(SUITE_MODEL_SAID),
    )
}

/// The folder of `MODEL_PACKAGES` in the runner's folder for them, named after their versions, so
/// that other pins install beside the old ones instead of over them.
pub fn model_packages_folder(cache: &Path) -> PathBuf {
    packages_folder(cache, &MODEL_PACKAGES)
}

/// The folder of a set of `packages` in the runner's folder for them, named after their versions
/// (`model_packages_folder` for `MODEL_PACKAGES`), one folder whatever their scopes.
pub fn packages_folder(cache: &Path, packages: &[(&str, &str)]) -> PathBuf {
    cache.join(packages.iter().map(|(name, version)| format!("{}-{version}", name.trim_start_matches("@ai-sdk/").trim_start_matches('@').replace('/', "-"))).collect::<Vec<_>>().join("_"))
}

/// The model's packages, installed in `installing`, put in place as `folder` for the jobs after
/// (`model_packages`): readable by everyone and writable by the runner alone, as is the folder of
/// all versions above, marked complete (`names`), and moved there in one rename.
///
/// Two runner processes can share one data folder (the daemon and `hub tests run --here`) and
/// install at once, so each puts its install in place holding `.lock` in the folder of all
/// versions, which only the runner can open. When the other one has put a complete folder in
/// place meanwhile, that one stays, as jobs may already be linked into it, and this install goes.
/// An incomplete folder left before is moved aside (`move_aside`) and only then deleted, so
/// `folder` is never deleted in place; asides that a process killed while deleting left are
/// deleted here too, whichever folder stays.
pub fn put_model_packages_in_place(installing: &Path, folder: &Path, names: &str) -> Result<(), String> {
    let versions = folder.parent().unwrap_or(Path::new("."));
    readable_by_all_folder(versions);

    std::fs::write(installing.join(".complete"), names).map_err(|error| format!("the model's packages could not be marked as installed: {error}."))?;
    readable_by_all(installing);

    // Released when it is dropped, at the end.
    let lock = runner_only_file(&versions.join(".lock")).and_then(|lock| lock.lock().map(|()| lock));
    let placed = match lock {
        Err(error) => Err(format!("the model's packages could not be put in place: {error}.")),
        Ok(_lock) if folder.join(".complete").is_file() => {
            remove_asides(versions);

            Ok(())
        }
        Ok(_lock) => {
            move_aside(folder, versions);
            let placed = std::fs::rename(installing, folder).map_err(|error| format!("the model's packages could not be put in place: {error}."));
            remove_asides(versions);

            placed
        }
    };
    // What of this install was not put in place goes.
    let _ = std::fs::remove_dir_all(installing);

    placed
}

/// Whether `versions` holds an aside (`.removing-*`, `move_aside`).
fn has_asides(versions: &Path) -> bool {
    std::fs::read_dir(versions).into_iter().flatten().flatten().any(|entry| entry.file_name().to_string_lossy().starts_with(".removing-"))
}

/// Deletes the asides in `versions`; only while holding its `.lock`, under which every process
/// moves a folder aside and deletes it: one found then was left by a process killed meanwhile.
fn remove_asides(versions: &Path) {
    for entry in std::fs::read_dir(versions).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(".removing-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The `node_modules` folder of the model's packages when `folder`, in `versions`, is complete
/// (`model_packages` then installs nothing), after deleting what a process killed while deleting
/// its aside left (`remove_left_asides`); none when they are to be installed.
pub fn model_packages_in_place(versions: &Path, folder: &Path) -> Option<PathBuf> {
    if !folder.join(".complete").is_file() {
        return None;
    }

    if has_asides(versions) {
        remove_left_asides(versions);
    }

    Some(folder.join("node_modules"))
}

/// `remove_asides` for a folder already in place (`model_packages` returns early on `.complete`):
/// an aside a process left when it was killed after its rename would otherwise stay for good.
fn remove_left_asides(versions: &Path) {
    // Released when it is dropped, at the end.
    match runner_only_file(&versions.join(".lock")).and_then(|lock| lock.lock().map(|()| lock)) {
        Ok(_lock) => remove_asides(versions),
        Err(error) => tracing::warn!("the asides of the model's packages could not be deleted: {error}"),
    }
}

/// Moves `folder`, where it is, aside in `versions` (`.removing-<pid>`, emptied first), for it to
/// be deleted there.
fn move_aside(folder: &Path, versions: &Path) -> PathBuf {
    let aside = versions.join(format!(".removing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&aside);
    let _ = std::fs::rename(folder, &aside);

    aside
}

/// Opens `path`, made if it is not there, readable and writable by its owner alone: a job of
/// another user must not be able to hold a lock on it.
fn runner_only_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.mode(0o600);
    }

    options.open(path)
}

/// Lets everyone list `folder` and pass through it, and nobody but its owner write to it.
fn readable_by_all_folder(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755));
    }

    #[cfg(not(unix))]
    let _ = folder;
}

/// Lets everyone read what is in `folder` and pass through its folders: the job's user reads the
/// model's packages, which are the runner's.
fn readable_by_all(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fn walk(path: &Path) {
            let Ok(meta) = std::fs::symlink_metadata(path) else { return };

            if meta.file_type().is_symlink() {
                return;
            }

            let mode = meta.permissions().mode();
            let wanted = if meta.is_dir() { mode | 0o555 } else { mode | 0o444 | if mode & 0o100 != 0 { 0o111 } else { 0 } };
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(wanted & 0o7755));

            if meta.is_dir() {
                std::fs::read_dir(path).into_iter().flatten().flatten().for_each(|entry| walk(&entry.path()));
            }
        }

        walk(folder);
    }

    #[cfg(not(unix))]
    let _ = folder;
}

/// `link_packages` with nothing found from e2e's own folder.
#[cfg(test)]
fn link_model_packages(folder: &Path, suite_dir: &str, packages: &Path, wanted: &[&str], owner: Option<(u32, u32)>) -> Result<Vec<String>, String> {
    link_packages(folder, suite_dir, packages, wanted, &[], owner)
}

/// Makes `wanted` packages (of `MODEL_PACKAGES`) resolvable where they are imported, in the job's
/// checkout, by a link to each in the runner's `packages` folder where nothing of that name is
/// found. Node resolves a package from the real path of the file that imports it (links followed)
/// upward through every `node_modules` (ESM takes no `NODE_PATH`). The provider's package is
/// imported by the config, in the suite's folder: it goes in the `node_modules` of the nearest
/// folder from the suite up that has e2e. `ai` is imported by e2e's core (`@e2e-dev/core`, else
/// `e2e` itself), which pnpm and bun's isolated linker keep in a store of their own
/// (`node_modules/.pnpm/…`, `node_modules/.bun/…`) that the suite's folders are not above: it goes
/// in the `node_modules` that holds core's real folder, which with npm's hoisted layout is the
/// same one. A link that leads out of the checkout is an error. What the suite has of them is its
/// own and is left alone; nothing else in the checkout changes, and the links go with the job's
/// folder. The names linked.
///
/// The packages of `from_e2e` are found from e2e's own folder, as `ai` is from its core's: what e2e
/// itself imports (`@ai-sdk/openai`, which `e2e/oauth/chatgpt` does, TEAM-134). Where e2e is in the
/// suite's own node_modules (npm), that is the same folder.
fn link_packages(folder: &Path, suite_dir: &str, packages: &Path, wanted: &[&str], from_e2e: &[&str], owner: Option<(u32, u32)>) -> Result<Vec<String>, String> {
    let source = folder.join("src");
    let checkout = source.canonicalize().map_err(|error| format!("the checkout could not be read: {error}."))?;
    let mut upward: Vec<PathBuf> = Vec::new();
    let mut dir = Path::new(suite_dir.trim_matches('/')).to_path_buf();

    loop {
        upward.push(dir.clone());

        if !dir.pop() {
            break;
        }
    }

    let has = |dir: &Path, name: &str| std::fs::symlink_metadata(source.join(dir).join("node_modules").join(name)).is_ok();
    let Some(root) = upward.iter().position(|dir| has(dir, "e2e")) else {
        return Err("the suite has no e2e in a node_modules folder.".to_string());
    };
    let shown = |path: &Path| path.strip_prefix(&checkout).or_else(|_| path.strip_prefix(&source)).unwrap_or(path).display().to_string();
    // Where e2e and its core really are, inside the checkout.
    let real = |path: &Path| match path.canonicalize() {
        Ok(real) if real.starts_with(&checkout) => Ok(real),
        Ok(_) => Err(format!("{} leads out of the checkout.", shown(path))),
        Err(error) => Err(format!("{} could not be followed: {error}.", shown(path))),
    };
    let e2e = real(&source.join(&upward[root]).join("node_modules/e2e"))?;
    let core = match resolve_from(&checkout, &e2e, "@e2e-dev/core") {
        Some(core) => real(&core)?,
        None => e2e.clone(),
    };
    let mut linked = Vec::new();

    for name in wanted {
        let from = match *name {
            "ai" => Some((&core, "e2e's core")),
            _ if from_e2e.contains(name) => Some((&e2e, "e2e")),
            _ => None,
        };
        let below = if let Some((from, what)) = from {
            if resolve_from(&checkout, from, name).is_some() {
                continue;
            }

            let holder = from.ancestors().find(|dir| dir.file_name() == Some(std::ffi::OsStr::new("node_modules")));
            let holder = holder.ok_or_else(|| format!("{what}, {}, is in no node_modules folder.", shown(from)))?;

            Path::new("src").join(holder.strip_prefix(&checkout).unwrap_or(holder))
        } else {
            if upward[..=root].iter().any(|dir| has(dir, name)) {
                continue;
            }

            Path::new("src").join(&upward[root]).join("node_modules")
        };

        link_below(folder, &below, name, &packages.join(name), owner).map_err(|error| format!("{name} could not be added to {}: {error}.", below.display()))?;
        linked.push((*name).to_string());
    }

    Ok(linked)
}

/// Where Node finds package `name` for a file of the package whose real folder is `from`: in the
/// `node_modules` of each folder from there up (but those that are one), as far as the
/// `checkout` goes. A link there counts only when it leads somewhere.
fn resolve_from(checkout: &Path, from: &Path, name: &str) -> Option<PathBuf> {
    from.ancestors()
        .take_while(|dir| dir.starts_with(checkout))
        .filter(|dir| dir.file_name() != Some(std::ffi::OsStr::new("node_modules")))
        .map(|dir| dir.join("node_modules").join(name))
        .find(|path| path.exists())
}

/// Opens `name` in the folder `dir`, as itself: a link there is an error.
#[cfg(unix)]
fn open_at(dir: &std::os::fd::OwnedFd, name: &std::ffi::OsStr, flags: libc::c_int) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    let name = std::ffi::CString::new(name.as_bytes())?;
    // SAFETY: `dir` is an open folder and `name` a NUL-terminated name that live through the call.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o644 as libc::c_uint) };

    match fd {
        -1 => Err(std::io::Error::last_os_error()),
        // SAFETY: a descriptor `openat` just returned, owned by nothing else.
        fd => Ok(unsafe { OwnedFd::from_raw_fd(fd) }),
    }
}

/// The folder `below` the job's `folder`, opened folder by folder, each as itself.
#[cfg(unix)]
fn open_below(folder: &Path, below: &Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::path::Component;

    let mut dir = std::os::fd::OwnedFd::from(std::fs::File::open(folder)?);

    for part in below.components() {
        match part {
            Component::Normal(part) => dir = open_at(&dir, part, libc::O_RDONLY | libc::O_DIRECTORY)?,
            Component::CurDir => {}
            _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not a folder inside the job's", below.display()))),
        }
    }

    Ok(dir)
}

/// Writes a file of the runner's, `name`, into the folder `below` the job's `folder`, and gives it
/// to `owner` (the job's user, when that is another). Never through a link: everything below
/// `folder` is the job's user's, and the repository or its install command may have put a link
/// in place of any folder on the way, or of the file, to where the runner may write and the job
/// may not. So each folder is opened as itself, from the one before it, and a link there is an
/// error; what is at `name` goes (a folder of that name stays, and is an error), and the file is
/// made anew there and given away as it is open.
#[cfg(unix)]
fn write_below(folder: &Path, below: &Path, name: &str, bytes: &[u8], owner: Option<(u32, u32)>) -> std::io::Result<()> {
    use std::ffi::{CString, OsStr};
    use std::io::Write;
    use std::os::fd::AsRawFd;

    let dir = open_below(folder, below)?;
    let file_name = CString::new(name)?;

    // SAFETY: as for `openat`; a link at the name is taken away itself, never what it points at.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), file_name.as_ptr(), 0) } != 0 {
        let error = std::io::Error::last_os_error();

        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error);
        }
    }

    let file = open_at(&dir, OsStr::new(name), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;

    if let Some((uid, gid)) = owner {
        // SAFETY: `file` is the file just made, open through the call.
        if unsafe { libc::fchown(file.as_raw_fd(), uid, gid) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }

    std::fs::File::from(file).write_all(bytes)
}

/// Makes the folders of `path` (relative) below `below` in the job's `folder` that are not there,
/// each as itself from the one before it, as `write_below` opens them: a link on the way is an
/// error. What is made is given to `owner`.
#[cfg(unix)]
fn make_folders_below(folder: &Path, below: &Path, path: &Path, owner: Option<(u32, u32)>) -> std::io::Result<()> {
    use std::ffi::{CString, OsStr};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;

    let mut dir = open_below(folder, below)?;

    for part in path.components() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not a folder inside the suite", path.display()))),
        };
        let made = CString::new(name.as_bytes())?;

        // SAFETY: as for `openat`.
        if unsafe { libc::mkdirat(dir.as_raw_fd(), made.as_ptr(), 0o755) } == 0 {
            if let Some((uid, gid)) = owner {
                // SAFETY: `dir` is open and `made` NUL-terminated; a link is changed itself, never what it points at.
                if unsafe { libc::fchownat(dir.as_raw_fd(), made.as_ptr(), uid, gid, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
        } else {
            let error = std::io::Error::last_os_error();

            if error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }

        dir = open_at(&dir, OsStr::new(name), libc::O_RDONLY | libc::O_DIRECTORY)?;
    }

    Ok(())
}

/// Takes the file `name` away from the folder `below` the job's `folder`, through no link on the
/// way: a link at the name is taken away itself, never what it points at. One that is not there
/// is no error.
#[cfg(unix)]
fn remove_below(folder: &Path, below: &Path, name: &str) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::fd::AsRawFd;

    let dir = open_below(folder, below)?;
    let file_name = CString::new(name)?;

    // SAFETY: as for `openat`.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), file_name.as_ptr(), 0) } != 0 {
        let error = std::io::Error::last_os_error();

        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error);
        }
    }

    Ok(())
}

/// Puts a link to `target` at `name` (`ai`, or a scoped `@ai-sdk/anthropic`) in the folder `below`
/// the job's `folder`, which the job's user owns: with the same care as `write_below`, so that a
/// link the repository or its install put on the way cannot send the runner elsewhere. A scope's
/// folder that is not there is made; whatever is at the name goes first (never what it points
/// at). What is made is given to `owner`.
#[cfg(unix)]
fn link_below(folder: &Path, below: &Path, name: &str, target: &Path, owner: Option<(u32, u32)>) -> std::io::Result<()> {
    use std::ffi::{CString, OsStr};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;

    let mut dir = open_below(folder, below)?;
    let parts: Vec<&str> = name.split('/').collect();
    let (last, scopes) = parts.split_last().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no name"))?;
    let given = |dir: &std::os::fd::OwnedFd, name: &CString| -> std::io::Result<()> {
        if let Some((uid, gid)) = owner {
            // SAFETY: `dir` is open and `name` NUL-terminated; a link is changed itself, never what it points at.
            if unsafe { libc::fchownat(dir.as_raw_fd(), name.as_ptr(), uid, gid, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }

        Ok(())
    };

    for scope in scopes {
        let scope_name = CString::new(*scope)?;

        // SAFETY: as for `openat`.
        if unsafe { libc::mkdirat(dir.as_raw_fd(), scope_name.as_ptr(), 0o755) } == 0 {
            given(&dir, &scope_name)?;
        } else {
            let error = std::io::Error::last_os_error();

            if error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }

        dir = open_at(&dir, OsStr::new(scope), libc::O_RDONLY | libc::O_DIRECTORY)?;
    }

    let link_name = CString::new(*last)?;
    let target = CString::new(target.as_os_str().as_bytes())?;

    // SAFETY: as for `openat`; a link at the name is taken away itself.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), link_name.as_ptr(), 0) } != 0 {
        let error = std::io::Error::last_os_error();

        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error);
        }
    }

    // SAFETY: `target` and `link_name` are NUL-terminated and `dir` is open through the call.
    if unsafe { libc::symlinkat(target.as_ptr(), dir.as_raw_fd(), link_name.as_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }

    given(&dir, &link_name)
}

/// Without unix there are no links a runner makes for a job.
#[cfg(not(unix))]
fn link_below(_folder: &Path, _below: &Path, _name: &str, _target: &Path, _owner: Option<(u32, u32)>) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "a runner adds the model's packages on Linux and macOS only; add ai and the provider's package to the suite"))
}

/// Where a job runs as the runner's own user, which is all there is without unix.
#[cfg(not(unix))]
fn make_folders_below(folder: &Path, below: &Path, path: &Path, _owner: Option<(u32, u32)>) -> std::io::Result<()> {
    std::fs::create_dir_all(folder.join(below).join(path))
}

#[cfg(not(unix))]
fn remove_below(folder: &Path, below: &Path, name: &str) -> std::io::Result<()> {
    match std::fs::remove_file(folder.join(below).join(name)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Where a job runs as the runner's own user, which is all there is without unix.
#[cfg(not(unix))]
fn write_below(folder: &Path, below: &Path, name: &str, bytes: &[u8], _owner: Option<(u32, u32)>) -> std::io::Result<()> {
    use std::io::Write;

    let path = folder.join(below).join(name);

    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&path)?,
        Ok(_) => std::fs::remove_file(&path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    std::fs::OpenOptions::new().write(true).create_new(true).open(path)?.write_all(bytes)
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_string()).collect()
}

fn exit_text(code: Option<i32>) -> String {
    code.map_or_else(|| "a signal".to_string(), |code| format!("exit code {code}"))
}

/// A recording mode as the job gives it; a job from a server that names none records.
fn mode<'a>(asked: &'a str, default: &'a str) -> &'a str {
    if asked.trim().is_empty() {
        default
    } else {
        asked.trim()
    }
}

/// Reads a command's output line by line. Bytes that are not text are replaced, not fatal.
async fn forward(output: impl AsyncRead + Unpin, lines: mpsc::UnboundedSender<String>) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::new();

    while reader.read_until(b'\n', &mut line).await.is_ok_and(|read| read > 0) {
        let text = String::from_utf8_lossy(&line);

        // A progress line redrawn with carriage returns is shown as it ended.
        if lines.send(text.trim_end_matches(['\n', '\r']).rsplit('\r').next().unwrap_or_default().to_string()).is_err() {
            break;
        }

        line.clear();
    }
}

/// Clones or fetches the job's repository and checks its ref out under `folder/src`. The
/// commit that was checked out.
fn check_out(core: &Core, job: &TestJob, work: Option<&WorkGit>, folder: &Path) -> CoreResult<String> {
    let clone = core.clone_for_job(&job.project_key, &job.repo, work)?;
    let commit = git::resolve_commit(&clone, &job.reference)?;
    let asked_by_name = !commit.starts_with(job.reference.trim());

    let _ = std::fs::remove_dir_all(folder);
    git::checkout_copy(&clone, &commit, &folder.join("src"), asked_by_name.then_some(job.reference.trim()))?;

    Ok(commit)
}

/// The suites a job works on, and the log's notes on how they were found: the suite the job
/// names, or the ones found on the commit (`directory` narrowing the search). A run needs one; a
/// job that can do without one (`may_own`) gets none where the commit has none.
fn pick_suites(root: &Path, named: Option<&str>, within: &str, lists: bool, commit: &str, may_own: bool) -> Result<(Vec<Suite>, Vec<String>), String> {
    if let (Some(named), false) = (named, lists) {
        return suites::checked_suite(root, named).map(|suite| (vec![suite], Vec::new()));
    }

    let found = suites::find_suites(root, within);
    let short = &commit[..commit.len().min(12)];

    match found.suites.len() {
        0 if may_own => Ok((Vec::new(), found.notes)),
        0 => Err(format!(
            "No e2e suite at {short}: no e2e.config.ts, .mts, .js or .mjs imports e2e or @e2e-dev/* (node_modules, .git and output folders are not searched)."
        )),
        1 => Ok((found.suites, found.notes)),
        _ if lists => Ok((found.suites, found.notes)),
        count => Err(format!(
            "{short} has {count} e2e suites ({}), and a job runs one. Pick the tests in Run tests (a job per suite), or name the suite's folder in the project's test settings.",
            found.suites.iter().map(|suite| shown(&suite.dir).to_string()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// Whether the report at `path` is of an exploration that explored nothing: no step and no finding.
fn explored_nothing(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    let Ok(report) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return false };
    let explore = &report["run"]["explore"];
    let empty = |field: &str| explore[field].as_array().is_some_and(Vec::is_empty);

    explore.is_object() && empty("steps") && empty("findings")
}

/// What the command of an exploration said that tells why it left no report.
#[derive(Debug, Clone, Default)]
pub struct Said {
    /// The last line naming one of e2e's error codes (`MODEL_UNAVAILABLE: …`).
    pub error_line: Option<String>,
    /// e2e did not know the command.
    pub unknown_command: bool,
    /// e2e did not know `--max-steps` or `--timeout` (TEAM-133).
    pub unknown_budget: bool,
    /// The config said the suite's e2e has no `e2e/oauth/chatgpt` (TEAM-134).
    pub no_chatgpt: bool,
    /// The config said the suite's e2e cannot explore with the Claude executor (TEAM-157).
    pub no_claude_agent: bool,
}

/// Why an exploration left no report, from what its command said: that the suite's e2e has no
/// `e2e/oauth/chatgpt` for an exploration on a Codex sign-in, whatever error line e2e printed of the
/// config it then could not load (TEAM-134); else e2e's own error line when it printed one, that the
/// suite's e2e has no explore command, or none that takes steps or a time limit, when it said so,
/// else the log.
pub fn no_exploration_report(shown: &str, command: &str, ended: Option<i32>, said: &Said) -> String {
    if said.no_chatgpt {
        return NO_CHATGPT.to_string();
    }

    if said.no_claude_agent {
        return NO_CLAUDE_AGENT.to_string();
    }

    match (&said.error_line, said.unknown_command, said.unknown_budget) {
        (Some(line), _, _) => format!("The exploration left no report at {shown} ({command} ended with {}): {line}", exit_text(ended)),
        (None, true, _) => format!(
            "The exploration left no report at {shown} ({command} ended with {}). Its output is in the log; exploring needs an e2e in the suite that has the explore command.",
            exit_text(ended)
        ),
        (None, false, true) => format!(
            "The exploration left no report at {shown} ({command} ended with {}). Its output is in the log; exploring with steps or a time limit needs an e2e in the suite whose explore command takes --max-steps and --timeout.",
            exit_text(ended)
        ),
        (None, false, false) => format!("The exploration left no report at {shown} ({command} ended with {}). Its output is in the log.", exit_text(ended)),
    }
}

/// JS can slice a string between the UTF-16 halves of an emoji. JSON.stringify
/// escapes the orphan, but neither Rust endpoint can represent it as UTF-8.
/// Retry only after replacing isolated surrogates, leaving literal backslashes,
/// valid pairs and all other syntax intact. Send the very bytes we validated.
fn parse_report(mut bytes: Vec<u8>) -> Result<(Value, Vec<u8>, usize), serde_json::Error> {
    let original = match serde_json::from_slice(&bytes) {
        Ok(value) => return Ok((value, bytes, 0)),
        Err(error) => error,
    };
    fn surrogate(bytes: &[u8]) -> Option<u16> {
        let hex = bytes.strip_prefix(br"\u")?.get(..4)?;
        if !matches!(hex[0], b'd' | b'D') {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
    }
    let mut i = 0;
    let mut replaced = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        match surrogate(&bytes[i..]) {
            Some(0xd800..=0xdbff) if matches!(surrogate(&bytes[i + 6..]), Some(0xdc00..=0xdfff)) => i += 12,
            Some(0xd800..=0xdfff) => {
                bytes[i..i + 6].copy_from_slice(br"\ufffd");
                replaced += 1;
                i += 6;
            }
            _ => i += 2,
        }
    }
    if replaced == 0 {
        return Err(original);
    }
    Ok((serde_json::from_slice(&bytes)?, bytes, replaced))
}

/// The one listing of what the results folder holds that a job's log gets, with the first file a
/// report names that is not there.
struct MissingListing<'a> {
    results: &'a Path,
    job_folder: &'a Path,
    given: bool,
}

impl MissingListing<'_> {
    fn once(&mut self) -> Vec<String> {
        match std::mem::replace(&mut self.given, true) {
            false => video_stash::results_listing(self.results, self.job_folder),
            true => Vec::new(),
        }
    }
}

/// Desktop recordings must never enter the upload batch, even when saving fails.
/// Keep a relative locator in the report, never a path containing the user's home. A video staged
/// while it recorded (`VideoStash`) is moved into place rather than copied, and kept when the
/// results folder lost it.
fn local_recordings(
    report: &mut Value,
    named: &mut Vec<(String, String)>,
    results: &Path,
    root: &Path,
    job: i64,
    mut stash: Option<&mut VideoStash>,
    listing: &mut MissingListing<'_>,
) -> Vec<String> {
    fn visit(value: &mut Value, action: &mut impl FnMut(&mut serde_json::Map<String, Value>)) {
        match value {
            Value::Object(fields) => {
                if fields.contains_key("mediaType") || fields.get("kind").and_then(Value::as_str) == Some("video") {
                    action(fields);
                }
                fields.values_mut().for_each(|item| visit(item, action));
            }
            Value::Array(items) => items.iter_mut().for_each(|item| visit(item, action)),
            _ => {}
        }
    }

    let mut paths = BTreeMap::new();
    visit(report, &mut |fields| {
        let Some(path) = fields.get("path").and_then(Value::as_str) else { return };
        let media = fields.get("mediaType").and_then(Value::as_str).unwrap_or_default();
        let kind = fields.get("kind").and_then(Value::as_str);
        if kind == Some("video") || media.to_ascii_lowercase().starts_with("video/") || media_type_of(path).starts_with("video/") {
            paths.insert(path.to_string(), None);
        }
    });
    named.retain(|(path, _)| !paths.contains_key(path));
    let mut messages = Vec::new();
    // Numbers go up across the job's recordings (`video_stash::reserve_recording`).
    let mut number = 0u32;
    for (path, saved) in paths.iter_mut() {
        let staged = stash.as_deref_mut().and_then(|stash| stash.take(path));
        let original = open_artifact(results, path);
        let outcome = match (original, staged) {
            // The link made while it recorded is the file: it is renamed into place, not copied.
            (Some((file, _)), Some(staged)) if video_stash::is_link_of(&staged, &file) => {
                video_stash::place(root, job, &staged, &mut number).map(|relative| (relative, None))
            }
            (Some((file, size)), staged) => {
                if let Some(staged) = staged {
                    let _ = std::fs::remove_file(staged);
                }

                copy_recording(root, job, path, file, size, &mut number).map(|relative| (relative, None))
            }
            (None, Some(staged)) => video_stash::place(root, job, &staged, &mut number).map(|relative| {
                let line = format!("[runner] Recording {path} was no longer in the results folder; kept from the copy made while it recorded: {relative}");

                (relative, Some(line))
            }),
            (None, None) => {
                messages.push(format!("[runner] Recording {path} is missing or outside the results folder. No video was uploaded."));
                messages.extend(listing.once());
                continue;
            }
        };
        match outcome {
            Ok((relative, line)) => {
                messages.push(line.unwrap_or_else(|| format!("[runner] Video saved only on the desktop runner: {relative}")));
                *saved = Some(relative);
            }
            Err(error) => messages.push(format!("[runner] Could not save {path} locally ({error}). No video was uploaded.")),
        }
    }
    visit(report, &mut |fields| {
        if let Some(Some(saved)) = fields.get("path").and_then(Value::as_str).and_then(|path| paths.get(path)) {
            fields.insert("path".into(), Value::String(saved.clone()));
        }
    });
    messages
}

/// Copies the recording at `path`, open as `file`, `size` bytes long, to the next free
/// `recordings/<job>/<n>.<ext>`, which it returns.
fn copy_recording(root: &Path, job: i64, path: &str, mut file: std::fs::File, size: u64, number: &mut u32) -> std::io::Result<String> {
    let extension = match media_type_of(path) {
        "video/webm" => "webm",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        _ => "video",
    };
    let (relative, mut output) = video_stash::reserve_recording(root, job, extension, number)?;
    let result = std::io::copy(&mut file, &mut output).and_then(|written| {
        if written != size {
            return Err(std::io::Error::other("recording size changed during the copy"));
        }
        output.sync_all()
    });
    if let Err(error) = result {
        drop(output);
        let _ = std::fs::remove_file(root.join(&relative));
        return Err(error);
    }
    Ok(relative)
}

/// Sends the report and every file it names that is on disk, then the trace pages. Returns
/// lines for the job's log; an error when there is no report to send.
#[allow(clippy::too_many_arguments)]
fn send_results(
    core: &Core,
    job: &TestJob,
    report: &Path,
    results: &Path,
    shown: &str,
    command: &str,
    ended: Option<i32>,
    said: &Said,
    limits: ArtifactLimits,
    job_folder: &Path,
    stash: Option<&mut VideoStash>,
) -> Result<Vec<String>, String> {
    let no_report = || match (job.explores(), job.runs_scenario(), &said.error_line) {
        (true, _, _) => no_exploration_report(shown, command, ended, said),
        // Two texts, not one with a tail: e2e's own line is shown as it is, never translated.
        (false, true, Some(line)) => format!("The scenario's run left no report at {shown} ({command} ended with {}): {line}", exit_text(ended)),
        (false, true, None) => format!("The scenario's run left no report at {shown} ({command} ended with {}). Its output is in the log.", exit_text(ended)),
        (false, false, _) => format!("The suite left no report at {shown} ({command} ended with {}). Its output is in the log.", exit_text(ended)),
    };
    let meta = std::fs::symlink_metadata(report).map_err(|_| no_report())?;

    if !meta.is_file() || meta.len() > MAX_REPORT_BYTES {
        return Err(no_report());
    }

    let bytes = std::fs::read(report).map_err(|_| no_report())?;
    let (mut parsed, mut bytes, replaced) = parse_report(bytes).map_err(|error| format!("The report at {shown} is not JSON: {error}"))?;
    let mut named = named_artifacts(&parsed);
    let mut lines = Vec::new();
    let mut listing = MissingListing { results, job_folder, given: false };
    let mut kept = Vec::new();
    let desktop_root = core.desktop_recording_root();
    if let Some(root) = &desktop_root {
        lines = local_recordings(&mut parsed, &mut named, results, root, job.id, stash, &mut listing);
        if !lines.is_empty() {
            bytes = serde_json::to_vec(&parsed).map_err(|error| error.to_string())?;
        }
        kept = kept_recordings(&parsed, job.id);
    }
    drop(parsed);
    let client = core.client().map_err(|error| error.to_string())?;
    let run_id = client.send_report(&job.project_key, job.id, bytes).map_err(|error| format!("The server did not take the report: {error}"))?;
    let traces = trace_pages(results).into_iter().map(|path| (path, "text/markdown".to_string()));
    lines.push(format!("[runner] The report is sent ({command} ended with {}).", exit_text(ended)));
    if replaced > 0 {
        lines.push(format!("[runner] Replaced {replaced} unpaired UTF-16 surrogates in the report with U+FFFD."));
    }
    let (mut sent, mut total) = (0, 0u64);
    // A headless runner sends a lighter copy of each WebM recording, under the same path; the
    // desktop app keeps its recordings on the desktop, and sends their copies below.
    let ffmpeg = core.is_headless().then(recording_compression::ffmpeg_from_env);

    for (path, media_type) in named.into_iter().chain(traces) {
        let Some((file, size)) = open_artifact(results, &path) else {
            lines.push(format!("[runner] {path} is named by the report but is not a file in its results folder; left out"));
            lines.extend(listing.once());
            continue;
        };
        // The limits below hold for what is sent: a recording past them may fit once compressed.
        // The copy's file goes once it is sent (`_copy` is dropped at the end of the turn).
        let (file, size, _copy) = match &ffmpeg {
            Some(ffmpeg) if recording_compression::is_webm(&path) => {
                let copy = lighter_copy(ffmpeg, &path, file, size, &mut lines);
                // The original went to ffmpeg; without a copy it is opened again to be sent.
                let chosen = match &copy {
                    Some(copy) => copy.open().ok().map(|file| (file, copy.size)),
                    None => open_artifact(results, &path),
                };
                let Some((file, size)) = chosen else {
                    lines.push(format!("[runner] {path} could not be opened again to be sent; left out"));
                    continue;
                };

                (file, size, copy)
            }
            _ => (file, size, None),
        };

        if let Some(line) = limits.left_out(&path, size, total) {
            lines.push(line);
            continue;
        }

        let media_type = if media_type.is_empty() { media_type_of(&path).to_string() } else { media_type };

        match client.send_artifact(run_id, &path, &media_type, file) {
            Ok(()) => {
                sent += 1;
                total += size;
            }
            Err(error) => lines.push(format!("[runner] {path} could not be sent: {error}")),
        }
    }

    // The desktop app's recordings, after everything else: a lighter copy of each to the server
    // too, under the path the report names (TEAM-161), unless the person turned that off.
    if let Some(root) = desktop_root.filter(|_| !kept.is_empty()) {
        if core.settings().send_recordings {
            let ffmpeg = recording_upload::ffmpeg();

            for relative in &kept {
                let sending = recording_upload::Sending { ffmpeg: &ffmpeg, limits, total };
                let mut send = |path: &str, media_type: &str, file: std::fs::File| client.send_artifact(run_id, path, media_type, file);
                // A line said at once comes before minutes of ffmpeg, so the server keeps hearing from the job.
                let mut say = |line: String, urgent: bool| match urgent {
                    true => {
                        if client.job_log(job.id, std::slice::from_ref(&line)).is_err() {
                            lines.push(line);
                        }
                    }
                    false => lines.push(line),
                };

                let outcome = recording_upload::send_copy(&root, relative, &sending, &mut send, &mut say);

                if let recording_upload::Outcome::Sent(bytes) = outcome {
                    sent += 1;
                    total += bytes;
                }

                recording_upload::note_outcome(&root, job.id, relative, outcome);
            }
        } else {
            lines.push(format!("[runner] {} recordings stay only on this computer: sending them to the server is off in the app's settings.", kept.len()));
        }
    }

    lines.push(format!("[runner] {sent} files sent ({} KB).", total / 1024));

    Ok(lines)
}

/// The recordings of job `job` the report names after `local_recordings`: `recordings/<job>/<n>.<ext>`.
/// The report is the job's, so a path is taken only in exactly that form (no other folder, no
/// `..`): nothing else on this computer can be named to be sent.
fn kept_recordings(report: &Value, job: i64) -> Vec<String> {
    fn visit(value: &Value, prefix: &str, found: &mut std::collections::BTreeSet<String>) {
        match value {
            Value::Object(fields) => {
                let kept = |path: &&str| path.strip_prefix(prefix).is_some_and(recording_upload::is_kept_name);

                if let Some(path) = fields.get("path").and_then(Value::as_str).filter(kept) {
                    found.insert(path.to_string());
                }
                fields.values().for_each(|item| visit(item, prefix, found));
            }
            Value::Array(items) => items.iter().for_each(|item| visit(item, prefix, found)),
            _ => {}
        }
    }

    let mut found = std::collections::BTreeSet::new();
    visit(report, &format!("recordings/{job}/"), &mut found);

    found.into_iter().collect()
}

/// A compressed copy of the recording at `path`, read from `file`, `size` bytes long, with a line
/// for the job's log either way. None when the original is to go as it is.
fn lighter_copy(ffmpeg: &Path, path: &str, file: std::fs::File, size: u64, lines: &mut Vec<String>) -> Option<recording_compression::Compressed> {
    match recording_compression::compress(ffmpeg, file, size) {
        Ok(copy) => {
            lines.push(format!(
                "[runner] {path} compressed from {} MB to {} MB",
                recording_compression::megabytes(size),
                recording_compression::megabytes(copy.size)
            ));
            Some(copy)
        }
        Err(reason) => {
            lines.push(format!("[runner] {path} sent uncompressed: {reason}"));
            None
        }
    }
}

impl From<Failure> for CoreError {
    fn from(failure: Failure) -> Self {
        CoreError::not_possible(failure.text())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_test_file_is_written_under_a_plain_visible_name_and_checked_by_its_sha256() {
        for name in ["faktura.pdf", "faktura 2026 łódź.pdf", "a-b_c.csv"] {
            assert_eq!(checked_test_file_name(name), Ok(name));
        }

        for name in ["", ".env", "..", "../x.pdf", "a/b.pdf", "a\\b.pdf", "x..pdf", "tab\there", &"a".repeat(129)] {
            assert!(checked_test_file_name(name).is_err(), "{name:?}");
        }

        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(serde_json::from_value::<ClaimedJob>(json!({ "job": { "id": 1, "projectKey": "WEB", "state": "claimed", "repo": "", "ref": "" }, "settings": {} })).map(|claimed| claimed.test_files.len()).ok(), Some(0), "a server from before sends none");
    }

    fn exploration(goal: Option<&str>, video: &str) -> TestJob {
        serde_json::from_value(json!({
            "id": 7, "projectKey": "WEB", "repo": "acme/web", "ref": "main", "kind": "explore", "goal": goal,
            "appUrl": "http://127.0.0.1:4173", "video": video, "trace": "",
        }))
        .unwrap()
    }

    #[test]
    fn an_exploration_takes_its_goal_whole_and_records_as_one_attempt() {
        let goal = "Try the \"Pay\" button; don't --submit twice\nthen check $HOME";
        let arguments = explore_arguments(&exploration(Some(goal), "on-first-retry")).unwrap();

        assert_eq!(
            arguments,
            owned(&["--no", "--", "e2e", "explore", goal, "--config", EXPLORE_CONFIG, "--output", ".e2e", "--video=on", "--trace=on"])
        );
        assert_eq!(explore_arguments(&exploration(Some("g"), "retain-on-failure")).unwrap()[9], "--video=retain-on-failure");
        assert!(explore_arguments(&exploration(None, "on")).is_err());
        assert!(explore_arguments(&exploration(Some("  "), "on")).is_err());
        assert!(explore_arguments(&exploration(Some("--max-steps 100"), "on")).unwrap_err().contains("starts with -"));
    }

    #[test]
    fn the_config_of_an_exploration_points_the_suites_first_target_at_the_address() {
        let config = explore_config("e2e.config.mjs", "https://staging.example.com/a?b=\"c\"", 7, None, None);

        assert!(config.starts_with("// Written by the team-hub runner for exploration job 7"), "{config}");
        assert!(config.contains("import config from \"./e2e.config.mjs\";\n"), "{config}");
        // The address is a string of JavaScript, whatever it holds.
        assert!(config.contains(r#"const url = "https://staging.example.com/a?b=\"c\"";"#), "{config}");
        assert!(config.contains("\n  ...config,\n  targets: [{ ...first, app: { ...first.app, url, command: undefined, readyUrl: undefined } }, ...others],\n};\n"), "{config}");
        // Without the organization's model the suite keeps its own agents.
        assert!(!config.contains("agents") && !config.contains(MODEL_KEY_VARIABLE), "{config}");
    }

    fn model(wire: &str) -> JobModel {
        serde_json::from_value(json!({
            "provider": if wire == "messages" { "anthropic" } else { "openai" },
            "providerName": if wire == "messages" { "Anthropic" } else { "OpenAI" },
            "wire": wire,
            "apiUrl": if wire == "messages" { "https://api.anthropic.com/" } else { "https://api.openai.com/v1" },
            "model": if wire == "messages" { "claude-sonnet-5-5" } else { "gpt-6.2-sol" },
            "apiKey": "sk-org-secret-1234",
            "systemRole": if wire == "messages" { Value::Null } else { json!("developer") },
            "maxTokensField": if wire == "messages" { Value::Null } else { json!("max_completion_tokens") },
        }))
        .unwrap()
    }

    #[test]
    fn the_organizations_model_is_built_in_the_config_for_its_wire_unless_the_suite_has_its_own() {
        let anthropic = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&model("messages")), None);

        assert!(anthropic.contains("const { createAnthropic } = await import(\"@ai-sdk/anthropic\");"), "{anthropic}");
        assert!(
            anthropic.contains("return createAnthropic({ apiKey: process.env.TEAM_HUB_MODEL_KEY, baseURL: \"https://api.anthropic.com/v1\" })(\"claude-sonnet-5-5\");"),
            "{anthropic}"
        );
        // The suite's own model or executor wins, decided when the config loads.
        assert!(anthropic.contains("const suiteHasModel = own?.model !== undefined || own?.executor !== undefined;"), "{anthropic}");
        assert!(
            anthropic.contains("const agents = suiteHasModel ? config.agents : { ...config.agents, default: { ...own, model: await organizationModel() } };"),
            "{anthropic}"
        );
        assert!(anthropic.contains("\n  ...config,\n  agents,\n  ...(secrets === undefined ? {} : { secrets }),\n  targets: ["), "{anthropic}");
        assert!(anthropic.contains("\"[runner] Model: the suite's own model\" : \"[runner] Model: Anthropic / claude-sonnet-5-5 (the organization's key)\""), "{anthropic}");
        assert!(!anthropic.contains("openai-compatible") && !anthropic.contains("providerOptions"), "{anthropic}");

        // TEAM-115: OpenAI through its Responses API (`/v1/responses`), which takes function tools beside a
        // reasoning effort where Chat Completions refuses them, though the server still says "chat". Its
        // default name keeps e2e's own hints for "openai*.responses"; nothing rewrites the request.
        let openai = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&model("chat")), None);

        assert!(openai.contains("  const { createOpenAI } = await import(\"@ai-sdk/openai\");\n"), "{openai}");
        assert!(openai.contains("  const provider = createOpenAI({ apiKey: process.env.TEAM_HUB_MODEL_KEY, baseURL: \"https://api.openai.com/v1\" });\n"), "{openai}");
        assert!(openai.contains("return provider.responses(\"gpt-6.2-sol\");"), "{openai}");
        // Nothing of the Chat Completions request is left: no name, no renamed role or cap.
        for chat in ["openai-compatible", "createOpenAICompatible", "chatModel", "name:", "transformRequestBody", "max_completion_tokens", "developer"] {
            assert!(!openai.contains(chat), "{chat}: {openai}");
        }
        // The conversation is not stored at OpenAI; a suite's own options for it win.
        assert!(
            openai.contains(
                "const agents = suiteHasModel ? config.agents : { ...config.agents, default: { ...own, model: await organizationModel(), providerOptions: { ...own?.providerOptions, openai: { store: false, ...own?.providerOptions?.openai } } } };"
            ),
            "{openai}"
        );
        assert!(openai.contains("OpenAI / gpt-6.2-sol (the organization's key)"), "{openai}");

        // Any other "chat" provider stays on Chat Completions; one that takes a plain request gets it unchanged.
        let mut plain = model("chat");
        (plain.system_role, plain.max_tokens_field, plain.provider) = (Some("system".to_string()), Some("max_tokens".to_string()), "openrouter".to_string());
        let plain = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&plain), None);
        assert!(plain.contains("const { createOpenAICompatible } = await import(\"@ai-sdk/openai-compatible\");"), "{plain}");
        assert!(plain.contains("name: \"openrouter\"") && plain.contains("return provider.chatModel(\"gpt-6.2-sol\");"), "{plain}");
        assert!(!plain.contains("transformRequestBody") && !plain.contains("@ai-sdk/openai\"") && !plain.contains("providerOptions"), "{plain}");
        // One whose request differs has it rewritten, by the role and the cap the server names.
        let mut renamed = model("chat");
        renamed.provider = "openrouter".to_string();
        let renamed = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&renamed), None);
        assert!(renamed.contains("{ [\"max_completion_tokens\"]: max_tokens }") && renamed.contains("role: \"developer\""), "{renamed}");

        // Z.AI (TEAM-10) needs no branch of its own: like any chat provider it is written at its own
        // address (the GLM Coding Plan's, here), with the name it is shown by. This pins that.
        let zai: JobModel = serde_json::from_value(json!({
            "provider": "zai", "providerName": "Z.AI", "wire": "chat", "apiUrl": "https://api.z.ai/api/coding/paas/v4", "model": "glm-5.4",
            "apiKey": "zai-org-secret.1234", "systemRole": "system", "maxTokensField": "max_tokens",
        }))
        .unwrap();
        let zai = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&zai), None);
        assert!(zai.contains("    name: \"zai\",\n    apiKey: process.env.TEAM_HUB_MODEL_KEY,\n    baseURL: \"https://api.z.ai/api/coding/paas/v4\",\n  });"), "{zai}");
        assert!(zai.contains("return provider.chatModel(\"glm-5.4\");") && !zai.contains("transformRequestBody"), "{zai}");
        assert!(zai.contains("Z.AI / glm-5.4 (the organization's key)") && !zai.contains("zai-org-secret"), "{zai}");
        assert!(!zai.contains("providerOptions"), "{zai}");

        // The key itself is in no file; a wire this runner does not know adds no model.
        for config in [&anthropic, &openai] {
            assert!(!config.contains("sk-org-secret-1234"), "{config}");
        }
        let mut unknown = model("chat");
        unknown.wire = "responses".to_string();
        assert!(!explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&unknown), None).contains("agents"));
    }

    /// The provider package each model is built with, which the runner links for the job.
    #[test]
    fn openai_is_built_with_its_own_package_and_other_chat_providers_with_the_compatible_one() {
        assert_eq!(model("messages").package(), "@ai-sdk/anthropic");
        assert_eq!(model("chat").package(), "@ai-sdk/openai");

        let mut openrouter = model("chat");
        openrouter.provider = "openrouter".to_string();
        assert_eq!(openrouter.package(), "@ai-sdk/openai-compatible");

        // Every package a model is built with is one the runner installs.
        for package in ["@ai-sdk/anthropic", "@ai-sdk/openai", "@ai-sdk/openai-compatible"] {
            assert!(MODEL_PACKAGES.iter().any(|(name, _)| *name == package), "{package}");
        }
    }

    /// TEAM-29: what team-hub knows from earlier explorations reaches the acting agent as its
    /// instructions, after the suite's own, never the goal; an agent with an executor is left alone.
    #[test]
    fn the_brief_of_earlier_runs_is_added_to_the_instructions_of_the_suites_default_agent() {
        let brief = "What team-hub knows.\n\nKnown findings, already reported:\n- Cart total \"0\" (at /cart)";
        let config = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, None, Some(brief));

        // The suite's config is imported under another name, and `config` is it with the brief.
        assert!(config.contains("import suite from \"./e2e.config.ts\";\n"), "{config}");
        assert!(!config.contains("import config from"), "{config}");
        // The brief is one string of JavaScript, whatever it holds.
        assert!(config.contains(&format!("const brief = {};\n", serde_json::to_string(brief).unwrap())), "{config}");
        assert!(config.contains("const briefed = suiteAgent?.executor === undefined;\n"), "{config}");
        assert!(
            config.contains("default: { ...suiteAgent, system: [suiteAgent?.system, brief].filter((part) => typeof part === \"string\" && part.trim() !== \"\").join(\"\\n\\n\") },"),
            "{config}"
        );
        assert!(config.contains("  : suite;\n"), "{config}");
        assert!(config.contains(&format!("console.log(briefed ? {} : {});", serde_json::to_string(BRIEF_HANDED_SAID).unwrap(), serde_json::to_string(BRIEF_NOT_HANDED_SAID).unwrap())), "{config}");
        // The rest as without it: the first target opens the job's address.
        assert!(config.contains("const [first, ...others] = config.targets;\n"), "{config}");
        assert!(config.ends_with("\n  ...config,\n  targets: [{ ...first, app: { ...first.app, url, command: undefined, readyUrl: undefined } }, ...others],\n};\n"), "{config}");

        // With the organization's model, that is added to the briefed agent.
        let with_model = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&model("messages")), Some(brief));
        assert!(with_model.find("const config = briefed").unwrap() < with_model.find("const own = config.agents?.default;").unwrap(), "{with_model}");

        // Without one (a blank one the runner drops), the config is as before TEAM-29.
        let plain = explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, None, None);
        assert!(plain.contains("import config from \"./e2e.config.ts\";\n") && !plain.contains("brief") && !plain.contains("suiteAgent"), "{plain}");
    }

    #[test]
    fn the_model_key_shows_in_no_debug_output() {
        let claimed: ClaimedJob = serde_json::from_value(json!({
            "job": { "id": 7, "projectKey": "WEB", "repo": "acme/web", "ref": "main", "kind": "explore", "goal": "g" },
            "settings": {},
            "model": { "provider": "anthropic", "wire": "messages", "apiUrl": "https://api.anthropic.com", "model": "claude-sonnet-5-5", "apiKey": "sk-org-secret-1234" },
        }))
        .unwrap();

        assert_eq!(claimed.model.as_ref().unwrap().api_key, "sk-org-secret-1234");
        assert!(!format!("{claimed:?}").contains("sk-org-secret-1234"));
        // A server from before sends no model.
        let older: ClaimedJob = serde_json::from_value(json!({ "job": { "id": 7, "projectKey": "WEB", "repo": "acme/web", "ref": "main" }, "settings": {} })).unwrap();
        assert_eq!(older.model, None);
    }

    #[test]
    fn the_limits_on_a_runs_files_come_with_the_job_or_are_the_fixed_ones() {
        let claimed: ClaimedJob = serde_json::from_value(json!({
            "job": { "id": 7, "projectKey": "WEB", "repo": "acme/web", "ref": "main" },
            "settings": {},
            "artifactLimits": { "maxFileBytes": 10 * 1024 * 1024, "maxRunBytes": 25 * 1024 * 1024 },
        }))
        .unwrap();
        let limits = claimed.artifact_limits;
        assert_eq!(limits, ArtifactLimits { max_file_bytes: 10 * 1024 * 1024, max_run_bytes: 25 * 1024 * 1024 });

        // What the server takes is sent; a file larger than one may take, or one past what the run may
        // hold with what was sent before it, is left out with a line that says which.
        let megabytes = |count: u64| count * 1024 * 1024;
        assert_eq!(limits.left_out("a/shot.png", megabytes(10), 0), None);
        assert!(limits.left_out("a/video.webm", megabytes(11), 0).unwrap().contains("more than one file may take (10 MB)"));
        assert_eq!(limits.left_out("a/second.webm", megabytes(10), megabytes(15)), None);
        assert!(limits.left_out("a/third.webm", megabytes(10), megabytes(20)).unwrap().contains("past what a run may hold (25 MB)"));

        // A server from before hands none: the fixed 200 MB and 2 GB.
        let older: ClaimedJob = serde_json::from_value(json!({ "job": { "id": 7, "projectKey": "WEB", "repo": "acme/web", "ref": "main" }, "settings": {} })).unwrap();
        assert_eq!(older.artifact_limits, ArtifactLimits { max_file_bytes: MAX_ARTIFACT_BYTES, max_run_bytes: MAX_RUN_BYTES });
        assert_eq!(older.artifact_limits.left_out("a/video.webm", megabytes(200), 0), None);
        assert!(older.artifact_limits.left_out("a/video.webm", megabytes(201), 0).is_some());
        assert!(older.artifact_limits.left_out("a/video.webm", megabytes(100), megabytes(1950)).is_some());
    }

    #[test]
    fn an_exploration_starts_signed_in_as_the_session_it_names() {
        let mut job = exploration(Some("Explore the admin settings"), "on");
        job.session = Some("admin".to_string());

        let arguments = explore_arguments(&job).unwrap();
        assert_eq!(&arguments[5..9], &owned(&["--config", EXPLORE_CONFIG, "--output", ".e2e"]));
        assert_eq!(&arguments[9..11], &owned(&["--session", "admin"]));

        for wrong in ["-x", "--config=evil.ts", "a b", "admin;rm"] {
            job.session = Some(wrong.to_string());
            assert!(explore_arguments(&job).is_err(), "{wrong}");
        }
    }

    #[test]
    fn an_exploration_passes_on_the_steps_and_the_time_limit_it_names_and_only_those() {
        let mut job = exploration(Some("Explore the admin settings"), "on");
        let before = explore_arguments(&job).unwrap();
        // Named by a server from TEAM-133 on, in camelCase.
        let named: TestJob = serde_json::from_value(json!({
            "id": 7, "projectKey": "WEB", "kind": "explore", "goal": "g", "maxSteps": 100, "timeoutMs": 7_200_000,
        }))
        .unwrap();
        assert_eq!((named.max_steps, named.timeout_ms), (Some(100), Some(7_200_000)));
        assert_eq!((job.max_steps, job.timeout_ms), (None, None), "a server from before names none");

        job.session = Some("admin".to_string());
        job.max_steps = Some(100);
        job.timeout_ms = Some(7_200_000);
        let arguments = explore_arguments(&job).unwrap();
        assert_eq!(&arguments[9..11], &owned(&["--session", "admin"]));
        assert_eq!(&arguments[11..13], &owned(&["--video=on", "--trace=on"]));
        assert_eq!(&arguments[13..], &owned(&["--max-steps", "100", "--timeout", "7200000"]));

        // One without the other.
        job.session = None;
        job.max_steps = None;
        assert_eq!(explore_arguments(&job).unwrap(), [before.clone(), owned(&["--timeout", "7200000"])].concat());
        job.max_steps = Some(1);
        job.timeout_ms = None;
        assert_eq!(explore_arguments(&job).unwrap(), [before.clone(), owned(&["--max-steps", "1"])].concat());
        // The lowest time limit e2e takes.
        job.max_steps = None;
        job.timeout_ms = Some(180_000);
        assert_eq!(explore_arguments(&job).unwrap(), [before.clone(), owned(&["--timeout", "180000"])].concat());
        job.timeout_ms = None;

        for steps in [0, -1, 101] {
            job.max_steps = Some(steps);
            assert_eq!(explore_arguments(&job).unwrap_err(), format!("{steps} is not a number of steps an exploration can take: 1 to 100."));
        }

        job.max_steps = None;

        for ms in [0, 179_999, 7_200_001] {
            job.timeout_ms = Some(ms);
            assert!(explore_arguments(&job).unwrap_err().starts_with(&format!("{ms} ms is not a time limit an exploration can have")), "{ms}");
        }
    }

    #[test]
    fn an_exploration_whose_time_limit_is_past_the_projects_limit_gets_it_and_a_margin() {
        let mut job = exploration(Some("g"), "on");
        // No time limit of its own: the project's limit, as before.
        assert_eq!(job_minutes(&job, 30), (30, None));
        assert_eq!(job_minutes(&job, 0), (1, None));
        assert_eq!(job_minutes(&job, 1000), (MAX_TIMEOUT_MINUTES, None));

        // Within the project's limit with the margin: the project's limit.
        job.timeout_ms = Some(600_000);
        assert_eq!(job_minutes(&job, 30), (30, None));
        job.timeout_ms = Some(900_000);
        assert_eq!(job_minutes(&job, 30), (30, None));

        // Past it: the exploration's minutes, rounded up, and 15 more.
        job.timeout_ms = Some(900_001);
        assert_eq!(job_minutes(&job, 30), (31, Some(16)));
        job.timeout_ms = Some(7_200_000);
        assert_eq!(job_minutes(&job, 30), (135, Some(120)));
        assert_eq!(job_minutes(&job, 240), (240, None));
        // The lowest time limit e2e takes.
        job.timeout_ms = Some(180_000);
        assert_eq!(job_minutes(&job, 1), (18, Some(3)));

        // Only an exploration's, and only one e2e takes.
        job.timeout_ms = Some(7_200_001);
        assert_eq!(job_minutes(&job, 30), (30, None));
        job.timeout_ms = Some(7_200_000);
        job.kind = "run".to_string();
        assert_eq!(job_minutes(&job, 30), (30, None));
    }

    #[test]
    fn an_exploration_hears_the_codex_usage_limit_from_the_config_or_from_e2es_error_line() {
        assert_eq!(usage_limit_said("[runner] Codex usage limit; resets at 1797672000"), Some(Some(1_797_672_000)));
        assert_eq!(usage_limit_said("   [runner] Codex usage limit; resets at unknown"), Some(None));
        // What e2e says for job 110: the provider's message alone, no time.
        assert_eq!(usage_limit_said("MODEL_PROVIDER_FAILED: model provider failed: The usage limit has been reached"), Some(None));
        assert_eq!(usage_limit_said("MODEL_PROVIDER_FAILED: model provider failed: You've hit your Usage Limit"), Some(None));
        assert_eq!(usage_limit_said("MODEL_PROVIDER_FAILED: model provider failed: HTTP 500"), None);
        assert_eq!(usage_limit_said("The usage limit has been reached"), None, "not e2e's line, nor the config's");

        let mut session = Session {
            id: 1,
            step: "exploring",
            env: BTreeMap::new(),
            masked: Vec::new(),
            deadline: Instant::now(),
            timeout_minutes: 1,
            explore_minutes: None,
            waiting: Vec::new(),
            groups: Vec::new(),
            watching: false,
            said: None,
            unknown_command: false,
            unknown_budget: false,
            no_chatgpt: false,
            suite_model: false,
            repo_suite: false,
            brief_dropped: false,
            stash: None,
            codex_limited: None,
            no_claude_agent: false,
        };

        // Only while the exploration's command runs.
        session.push("[runner] Codex usage limit; resets at 1797672000");
        assert_eq!(session.codex_limited, None);

        session.watching = true;
        session.push("[runner] Codex usage limit; resets at 1797672000");
        // e2e's line after it tells no time, and does not take the one the config told.
        session.push("               MODEL_PROVIDER_FAILED: model provider failed: The usage limit has been reached");
        assert_eq!(session.codex_limited, Some(Some(1_797_672_000)));
        assert!(session.said.as_deref().is_some_and(|said| said.starts_with("MODEL_PROVIDER_FAILED")));

        session.codex_limited = None;
        session.push("MODEL_PROVIDER_FAILED: model provider failed: The usage limit has been reached");
        assert_eq!(session.codex_limited, Some(None));
    }

    #[test]
    fn an_exploration_without_a_report_says_what_e2e_said() {
        let unavailable = "MODEL_UNAVAILABLE: explore runs the built-in agent, which requires a model, and agents.default has none";
        let mut session = Session {
            id: 1,
            step: "exploring",
            env: BTreeMap::new(),
            masked: Vec::new(),
            deadline: Instant::now(),
            timeout_minutes: 1,
            explore_minutes: None,
            waiting: Vec::new(),
            groups: Vec::new(),
            watching: false,
            said: None,
            unknown_command: false,
            unknown_budget: false,
            no_chatgpt: false,
            suite_model: false,
            repo_suite: false,
            brief_dropped: false,
            stash: None,
            codex_limited: None,
            no_claude_agent: false,
        };

        // Only the command of the exploration is listened to.
        session.push("NPM_CONFIG_ERROR: not from e2e");
        assert_eq!(session.said, None);

        session.watching = true;
        session.push(" RUN  e2e v0.26.1");
        session.push(&format!("\u{1b}[31m{unavailable}\u{1b}[39m"));
        session.push("CI: true");
        let said = Said { error_line: session.said.clone(), unknown_command: session.unknown_command, unknown_budget: session.unknown_budget, no_chatgpt: false, no_claude_agent: false };

        assert_eq!(said.error_line.as_deref(), Some(unavailable));
        assert_eq!(
            no_exploration_report("e2e/.e2e/report.json", "e2e explore", Some(1), &said),
            format!("The exploration left no report at e2e/.e2e/report.json (e2e explore ended with exit code 1): {unavailable}")
        );

        // An e2e without the command: the sentence about the explore command stays.
        let mut older = Session { said: None, ..session };
        older.push("error: unknown command 'explore'");
        let said = Said { error_line: older.said.clone(), unknown_command: older.unknown_command, unknown_budget: older.unknown_budget, no_chatgpt: false, no_claude_agent: false };
        assert!(no_exploration_report("e2e/.e2e/report.json", "e2e explore", Some(1), &said).contains("has the explore command"));
        assert!(!no_exploration_report("x", "e2e explore", Some(1), &Said::default()).contains("explore command"));

        // An e2e from before the budgets (TEAM-133): the sentence names the version that takes them.
        let mut before_budgets = Session { said: None, unknown_command: false, ..older };
        before_budgets.push("error: unknown option '--max-steps'");
        let said = Said {
            error_line: before_budgets.said.clone(),
            unknown_command: before_budgets.unknown_command,
            unknown_budget: before_budgets.unknown_budget,
            no_chatgpt: before_budgets.no_chatgpt,
            no_claude_agent: false,
        };
        assert_eq!(
            no_exploration_report("e2e/.e2e/report.json", "e2e explore", Some(1), &said),
            "The exploration left no report at e2e/.e2e/report.json (e2e explore ended with exit code 1). Its output is in the log; exploring with steps or a time limit needs an e2e in the suite whose explore command takes --max-steps and --timeout."
        );
        before_budgets.unknown_budget = false;
        before_budgets.push("error: unknown option '--timeout'");
        assert!(before_budgets.unknown_budget);
        before_budgets.unknown_budget = false;
        before_budgets.push("error: unknown option '--headed'");
        assert!(!before_budgets.unknown_budget, "only the budgets' options are told apart");

        // An e2e from before ChatGPT sign-ins (TEAM-134): what the config said wins over the error
        // line e2e printed of the config it could not load.
        let mut no_chatgpt = Session { said: None, ..before_budgets };
        no_chatgpt.push(NO_CHATGPT_SAID);
        no_chatgpt.push("CONFIG_INVALID: Package subpath './oauth/chatgpt' is not defined by \"exports\" in node_modules/e2e/package.json");
        assert!(no_chatgpt.no_chatgpt && no_chatgpt.said.is_some());
        let said = Said { error_line: no_chatgpt.said.clone(), unknown_command: false, unknown_budget: false, no_chatgpt: no_chatgpt.no_chatgpt, no_claude_agent: false };
        assert_eq!(
            no_exploration_report("e2e/.e2e/report.json", "e2e explore", Some(1), &said),
            "Exploring on a Codex sign-in needs an e2e in the suite that has e2e/oauth/chatgpt (0.25 or newer)."
        );
    }

    #[test]
    fn an_exploration_on_a_codex_sign_in_builds_chatgpt_in_the_config_and_names_nothing_of_the_sign_in() {
        let config = codex_login_explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, "gpt-6.3-astra", None);

        // The suite's own model or executor wins, decided when the config loads, as over the organization's.
        assert!(config.contains("const suiteHasModel = own?.model !== undefined || own?.executor !== undefined;"), "{config}");
        assert!(config.contains("  ({ chatgpt } = await import(\"e2e/oauth/chatgpt\"));\n"), "{config}");
        // Its model is watched for the usage limit (TEAM-156), and goes on as it is.
        assert!(config.contains("  return watchedForUsageLimit(await chatgpt(\"gpt-6.3-astra\"));\n"), "{config}");
        assert!(config.contains("function watchedForUsageLimit(model) {\n  for (const name of [\"doGenerate\", \"doStream\"]) {\n"), "{config}");
        assert!(config.contains("          console.log(\"[runner] Codex usage limit; resets at \" + reset);\n"), "{config}");
        assert!(config.contains("        return await call.apply(this, args);\n") && config.contains("        throw error;\n"), "{config}");
        assert!(config.contains("const agents = suiteHasModel ? config.agents : { ...config.agents, default: { ...own, model: await codexModel() } };"), "{config}");
        assert!(config.contains("\"[runner] Model: the suite's own model\" : \"[runner] Model: chatgpt / gpt-6.3-astra (your Codex sign-in)\""), "{config}");
        // An e2e without `e2e/oauth/chatgpt` says so before the config fails to load.
        assert!(config.contains("error?.code === \"ERR_PACKAGE_PATH_NOT_EXPORTED\""), "{config}");
        assert!(config.contains(&format!("console.log({});", serde_json::to_string(NO_CHATGPT_SAID).unwrap())), "{config}");
        // Its first target opens the address, as every exploration's.
        assert!(
            config.contains("\n  ...config,\n  agents,\n  ...(secrets === undefined ? {} : { secrets }),\n  targets: [{ ...first, app: { ...first.app, url, command: undefined, readyUrl: undefined } }, ...others],\n};\n"),
            "{config}"
        );
        // An e2e without an exports map fails on the file instead (Bun on the package), which says so too;
        // a package that e2e/oauth/chatgpt imports itself is missing from e2e/dist/oauth, which does not.
        assert!(
            config.contains(r#"const missing = error?.code === "ERR_MODULE_NOT_FOUND" && (/[\\/]e2e[\\/]oauth[\\/]chatgpt\b/.test(message) || message.includes("Cannot find package 'e2e' "));"#),
            "{config}"
        );
        // The sign-in's access token is one of the run's secrets whichever model runs (chatgpt() registers
        // it only at its first request), read from the environment, never written into the file.
        assert!(config.contains(&format!("  access = JSON.parse(process.env.{OAUTH_CREDENTIALS_VARIABLE} ?? \"\")?.openai?.access;\n")), "{config}");
        assert!(
            config.contains(&format!("const secrets = typeof access === \"string\" && [...access].length >= 6 ? {{ ...config.secrets, {CODEX_ACCESS_SECRET}: access }} : config.secrets;")),
            "{config}"
        );
        assert!(!config.contains(&format!("{OAUTH_CREDENTIALS_VARIABLE}:")), "{config}");
        // No key of the organization's, no provider options (chatgpt() keeps no copy on the server already).
        for absent in [MODEL_KEY_VARIABLE, "providerOptions", "createOpenAI", "apiKey"] {
            assert!(!config.contains(&format!("process.env.{absent}")) && !config.contains(&format!("{absent}:")), "{absent}: {config}");
        }

        // With the brief of earlier runs, as any exploration's.
        let briefed = codex_login_explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, "gpt-6.2-sol", Some("Known steps: sign in"));
        assert!(briefed.contains("const brief = \"Known steps: sign in\";") && briefed.contains("return watchedForUsageLimit(await chatgpt(\"gpt-6.2-sol\"));"), "{briefed}");
    }

    #[test]
    fn an_exploration_on_a_claude_subscription_makes_the_runners_executor_its_agent_and_names_nothing_of_the_login() {
        let config = claude_login_explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, "claude-opus-5-5", None);

        // The suite's own model or executor wins, decided when the config loads.
        assert!(config.contains("const suiteHasModel = own?.model !== undefined || own?.executor !== undefined;"), "{config}");
        assert!(config.contains("const agents = suiteHasModel ? config.agents : { ...config.agents, default: await claudeAgent() };"), "{config}");
        // The executor, beside the config, with e2e/agent handed over; the agent's instructions and tools go
        // into it, since e2e refuses both beside an executor.
        assert!(config.contains(&format!("  const {{ createClaudeExecutor }} = await import(\"./{CLAUDE_EXECUTOR_FILE}\");\n")), "{config}");
        assert!(config.contains("  const { system, tools, ...rest } = own ?? {};\n"), "{config}");
        assert!(
            config.contains("  return { ...rest, executor: createClaudeExecutor({ agent, bridge, appUrl: url, model: \"claude-opus-5-5\", system, tools }) };\n"),
            "{config}"
        );
        assert!(config.contains("\"[runner] Model: the suite's own model\" : \"[runner] Model: claude / claude-opus-5-5 (your Claude subscription)\""), "{config}");
        // An e2e that cannot explore with an executor says so before the config fails to load.
        assert!(config.contains("  const tooOld = major === 0 && minor < 26;\n"), "{config}");
        assert!(config.contains(&format!("console.log({});", serde_json::to_string(NO_CLAUDE_AGENT_SAID).unwrap())), "{config}");
        // The helper's address and token come from the environment; its token is one of the run's secrets.
        assert!(config.contains("const bridge = process.env.TEAM_HUB_CLAUDE_BRIDGE ?? \"\";\n"), "{config}");
        assert!(config.contains(&format!("const secrets = [...token].length >= 6 ? {{ ...config.secrets, {CLAUDE_TOKEN_SECRET}: token }} : config.secrets;")), "{config}");
        assert!(
            config.contains("\n  ...config,\n  agents,\n  ...(secrets === undefined ? {} : { secrets }),\n  targets: [{ ...first, app: { ...first.app, url, command: undefined, readyUrl: undefined } }, ...others],\n};\n"),
            "{config}"
        );
        // Nothing of the organization's, nor of a Codex sign-in.
        for absent in [MODEL_KEY_VARIABLE, OAUTH_CREDENTIALS_VARIABLE, "chatgpt", "apiKey"] {
            assert!(!config.contains(absent), "{absent}: {config}");
        }

        // With the brief of earlier runs: in the agent's instructions, which the executor takes.
        let briefed = claude_login_explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, "claude-sonnet-5-5", Some("Known steps: sign in"));
        assert!(briefed.contains("const brief = \"Known steps: sign in\";") && briefed.contains("model: \"claude-sonnet-5-5\", system, tools"), "{briefed}");

        // The executor, as written beside it: the bridge, the scope rule, the verdict, the limit line.
        for part in [
            "export function createClaudeExecutor({ agent, bridge, appUrl, model, system, tools })",
            "const USAGE_LIMIT_SAID = '[runner] Claude usage limit; resets at ';",
            "await post('/steps/next', { id, results, stop })",
            "extend: (extension) =>",
            "const refused = leavesTheApp(name, input, appUrl);",
        ] {
            assert!(CLAUDE_EXECUTOR.contains(part), "{part}");
        }
    }

    #[test]
    fn a_job_says_when_it_explores_on_its_requesters_claude_subscription() {
        let job: TestJob = serde_json::from_value(json!({
            "id": 7, "projectKey": "WEB", "kind": "explore", "goal": "g", "model": "claude-opus-5-5", "modelSource": "claude-login",
        }))
        .unwrap();
        assert!(job.on_claude_login() && !job.on_codex_login());
        // The tests made from an exploration verified on it too (TEAM-163); no other kind of job.
        assert!(TestJob { kind: "scenarios".to_string(), ..job.clone() }.on_claude_login());
        assert!(!TestJob { kind: "run".to_string(), ..job.clone() }.on_claude_login());
        assert!(!TestJob { kind: "scenario-run".to_string(), ..job.clone() }.on_claude_login());
        assert!(!TestJob { model_source: Some("codex-login".to_string()), ..job }.on_claude_login());
    }

    #[test]
    fn tests_verified_on_a_claude_subscription_get_the_runners_executor_and_the_apps_address_and_nothing_of_the_login() {
        let config = claude_login_scenarios_config("e2e.config.ts", 9, "claude-opus-5-5", Some("https://dev.example.com/app"));

        // The suite's config as it is, no target pointed anywhere: the tests run as they will once merged.
        assert!(config.starts_with("// Written by the team-hub runner for test job 9, which verifies tests made from an exploration:\n"), "{config}");
        assert!(config.contains("import config from \"./e2e.config.ts\";\n"), "{config}");
        assert!(!config.contains("targets:"), "{config}");
        // The executor keeps the model on the app the tests run against, the suite's first target, else
        // the one the exploration explored: `url` is declared before the executor reads it, so the config
        // loads (an exploration's declares it for its first target).
        let declared = config.find("const url = config.targets?.[0]?.app?.url ?? \"https://dev.example.com/app\";\n").expect("the app's address is declared");
        let used = config.find("appUrl: url, model: \"claude-opus-5-5\"").expect("the executor gets it");
        assert!(declared < used, "{config}");
        // The same executor, agents, secrets and limit check as an exploration's.
        assert!(config.contains("const agents = suiteHasModel ? config.agents : { ...config.agents, default: await claudeAgent() };"), "{config}");
        assert!(config.contains(&format!("  const {{ createClaudeExecutor }} = await import(\"./{CLAUDE_EXECUTOR_FILE}\");\n")), "{config}");
        assert!(config.contains("const bridge = process.env.TEAM_HUB_CLAUDE_BRIDGE ?? \"\";\n"), "{config}");
        assert!(config.contains("\n  ...config,\n  agents,\n  ...(secrets === undefined ? {} : { secrets }),\n};\n"), "{config}");
        for absent in [MODEL_KEY_VARIABLE, OAUTH_CREDENTIALS_VARIABLE, "chatgpt", "apiKey"] {
            assert!(!config.contains(absent), "{absent}: {config}");
        }

        // A job that names no address: the suite's first target's, read when the config loads.
        for none in [None, Some("  ")] {
            let config = claude_login_scenarios_config("e2e.config.ts", 9, "claude-sonnet-5-5", none);
            assert!(config.contains("const url = config.targets?.[0]?.app?.url;\n"), "{config}");
        }

        // On the organization's key the verification's config is as before: no executor, no bridge.
        let org = scenarios_config("e2e.config.ts", 9, None);
        assert!(!org.contains("TEAM_HUB_CLAUDE_BRIDGE") && !org.contains("const url"), "{org}");
    }

    #[test]
    fn a_job_says_when_it_explores_on_its_requesters_codex_sign_in() {
        let job: TestJob = serde_json::from_value(json!({
            "id": 7, "projectKey": "WEB", "kind": "explore", "goal": "g", "model": "gpt-6.3-astra", "modelSource": "codex-login",
        }))
        .unwrap();
        assert!(job.on_codex_login());
        assert_eq!(job.model.as_deref(), Some("gpt-6.3-astra"));

        // A server from before names none; another kind never explores on it.
        let before: TestJob = serde_json::from_value(json!({ "id": 7, "projectKey": "WEB", "kind": "explore", "goal": "g" })).unwrap();
        assert!(!before.on_codex_login());
        assert!(!TestJob { kind: "scenarios".to_string(), ..job.clone() }.on_codex_login());
        assert!(!TestJob { model_source: Some("org".to_string()), ..job }.on_codex_login());
    }

    #[cfg(unix)]
    #[test]
    fn with_pnpm_the_openai_package_of_a_codex_model_is_linked_where_e2e_itself_finds_it() {
        let root = std::env::temp_dir().join(format!("hub-desktop-link-codex-{}", std::process::id()));
        let (job, packages) = (root.join("job"), root.join("packages/node_modules"));
        let store = job.join("src/node_modules/.pnpm");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(store.join("e2e@0.26.1/node_modules/e2e")).unwrap();
        std::fs::create_dir_all(job.join("src/apps/e2e/node_modules")).unwrap();
        std::os::unix::fs::symlink("../../../node_modules/.pnpm/e2e@0.26.1/node_modules/e2e", job.join("src/apps/e2e/node_modules/e2e")).unwrap();
        std::fs::create_dir_all(packages.join("@ai-sdk/openai")).unwrap();
        std::fs::create_dir_all(packages.join("ai")).unwrap();

        // `e2e/oauth/chatgpt` imports `@ai-sdk/openai` from e2e's own folder in the store, not the suite's.
        let linked = link_packages(&job, "apps/e2e", &packages, &CODEX_LOGIN_PACKAGES, &["@ai-sdk/openai"], None).unwrap();
        assert_eq!(linked, vec!["ai", "@ai-sdk/openai"]);
        assert_eq!(std::fs::read_link(store.join("e2e@0.26.1/node_modules/@ai-sdk/openai")).unwrap(), packages.join("@ai-sdk/openai"));
        assert!(std::fs::symlink_metadata(job.join("src/apps/e2e/node_modules/@ai-sdk/openai")).is_err());
        let e2e = store.join("e2e@0.26.1/node_modules/e2e").canonicalize().unwrap();
        assert!(resolve_from(&job.join("src").canonicalize().unwrap(), &e2e, "@ai-sdk/openai").is_some());

        // Found there already: left alone.
        assert_eq!(link_packages(&job, "apps/e2e", &packages, &CODEX_LOGIN_PACKAGES, &["@ai-sdk/openai"], None).unwrap(), Vec::<String>::new());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn with_pnpm_ai_is_linked_beside_e2es_core_in_the_store_and_the_provider_where_the_config_is() {
        let root = std::env::temp_dir().join(format!("hub-desktop-link-pnpm-{}", std::process::id()));
        let (job, packages, outside) = (root.join("job"), root.join("packages/node_modules"), root.join("outside"));
        let store = job.join("src/node_modules/.pnpm");
        let _ = std::fs::remove_dir_all(&root);
        // pnpm's layout: the suite's e2e and e2e's core are links into the store, where each
        // package's dependencies are beside it, and the suite's folders are not above them.
        std::fs::create_dir_all(store.join("e2e@0.26.1/node_modules/e2e")).unwrap();
        std::fs::create_dir_all(store.join("e2e@0.26.1/node_modules/@e2e-dev")).unwrap();
        std::fs::create_dir_all(store.join("@e2e-dev+core@0.26.1/node_modules/@e2e-dev/core/dist")).unwrap();
        std::os::unix::fs::symlink("../../../@e2e-dev+core@0.26.1/node_modules/@e2e-dev/core", store.join("e2e@0.26.1/node_modules/@e2e-dev/core")).unwrap();
        std::fs::create_dir_all(job.join("src/apps/e2e/node_modules")).unwrap();
        std::os::unix::fs::symlink("../../../node_modules/.pnpm/e2e@0.26.1/node_modules/e2e", job.join("src/apps/e2e/node_modules/e2e")).unwrap();
        std::fs::create_dir_all(packages.join("@ai-sdk/anthropic")).unwrap();
        std::fs::create_dir_all(packages.join("ai")).unwrap();
        std::fs::create_dir_all(outside.join("node_modules/@e2e-dev/core")).unwrap();

        let linked = link_model_packages(&job, "apps/e2e", &packages, &["ai", "@ai-sdk/anthropic"], None).unwrap();
        assert_eq!(linked, vec!["ai", "@ai-sdk/anthropic"]);
        // `ai` where core's own import finds it; the provider's package where the config's does.
        assert_eq!(std::fs::read_link(store.join("@e2e-dev+core@0.26.1/node_modules/ai")).unwrap(), packages.join("ai"));
        assert_eq!(std::fs::read_link(job.join("src/apps/e2e/node_modules/@ai-sdk/anthropic")).unwrap(), packages.join("@ai-sdk/anthropic"));
        assert!(std::fs::symlink_metadata(job.join("src/apps/e2e/node_modules/ai")).is_err());
        let core = store.join("@e2e-dev+core@0.26.1/node_modules/@e2e-dev/core").canonicalize().unwrap();
        assert!(resolve_from(&job.join("src").canonicalize().unwrap(), &core, "ai").is_some());

        // An `ai` that pnpm put where core finds it is left alone.
        std::fs::remove_file(store.join("@e2e-dev+core@0.26.1/node_modules/ai")).unwrap();
        std::fs::create_dir_all(store.join("node_modules/ai")).unwrap();
        assert!(link_model_packages(&job, "apps/e2e", &packages, &["ai"], None).unwrap().is_empty());
        std::fs::remove_dir_all(store.join("node_modules")).unwrap();

        // A core that leads out of the checkout: nothing is made where it leads.
        std::fs::remove_file(store.join("e2e@0.26.1/node_modules/@e2e-dev/core")).unwrap();
        std::os::unix::fs::symlink(outside.join("node_modules/@e2e-dev/core"), store.join("e2e@0.26.1/node_modules/@e2e-dev/core")).unwrap();
        assert!(link_model_packages(&job, "apps/e2e", &packages, &["ai"], None).unwrap_err().contains("leads out of the checkout"));
        assert!(std::fs::symlink_metadata(outside.join("node_modules/ai")).is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// An install with a file of its own, in `versions`, as `model_packages` leaves it for
    /// `put_model_packages_in_place`.
    fn an_install(versions: &Path, name: &str, which: &str) -> PathBuf {
        let installing = versions.join(name);
        std::fs::create_dir_all(installing.join("node_modules/ai")).unwrap();
        std::fs::write(installing.join("node_modules/ai/which"), which).unwrap();

        installing
    }

    /// TEAM-63: another runner process sharing the data folder put a complete one in place while
    /// this one installed: jobs may be linked into it, so it stays and this install goes.
    #[test]
    fn a_complete_folder_another_process_put_in_place_meanwhile_is_kept() {
        let root = std::env::temp_dir().join(format!("hub-desktop-model-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("model-packages");
        let folder = model_packages_folder(&versions);
        let theirs = an_install(&versions, ".installing-1", "theirs");
        put_model_packages_in_place(&theirs, &folder, "ai 7.0.186").unwrap();
        let ours = an_install(&versions, ".installing-2", "ours");

        put_model_packages_in_place(&ours, &folder, "ai 7.0.186").unwrap();

        assert_eq!(std::fs::read_to_string(folder.join("node_modules/ai/which")).unwrap(), "theirs");
        assert!(folder.join(".complete").is_file());
        assert!(!ours.exists(), "this install is discarded");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// TEAM-63: a folder without `.complete` (an install cut short before it) is replaced; and what
    /// a process killed while deleting its aside left is deleted.
    #[test]
    fn an_incomplete_folder_is_replaced_and_what_a_killed_delete_left_goes() {
        let root = std::env::temp_dir().join(format!("hub-desktop-model-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("model-packages");
        let folder = model_packages_folder(&versions);
        std::fs::create_dir_all(folder.join("node_modules/ai")).unwrap();
        std::fs::write(folder.join("node_modules/ai/which"), "old").unwrap();
        // Half deleted by a process killed meanwhile.
        let left = versions.join(".removing-999999");
        std::fs::create_dir_all(left.join("node_modules/ai")).unwrap();
        let ours = an_install(&versions, ".installing-2", "ours");

        put_model_packages_in_place(&ours, &folder, "ai 7.0.186").unwrap();

        assert_eq!(std::fs::read_to_string(folder.join("node_modules/ai/which")).unwrap(), "ours");
        assert_eq!(std::fs::read_to_string(folder.join(".complete")).unwrap(), "ai 7.0.186");
        let mut names = std::fs::read_dir(&versions).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, [".lock".to_string(), folder.file_name().unwrap().to_string_lossy().into_owned()], "no install and no aside is left");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// TEAM-63 (review of #128): a process killed while deleting its aside, after its rename, left
    /// a complete folder and the aside. `model_packages` returns early on the complete folder
    /// (`model_packages_in_place`), and deletes the aside there under the lock; so does an install
    /// that finds the complete folder another process put in place.
    #[test]
    fn an_aside_left_beside_a_complete_folder_is_deleted() {
        let root = std::env::temp_dir().join(format!("hub-desktop-model-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("model-packages");
        let folder = model_packages_folder(&versions);
        put_model_packages_in_place(&an_install(&versions, ".installing-1", "placed"), &folder, "ai 7.0.186").unwrap();
        let left = an_install(&versions, ".removing-999999", "left by a kill");
        assert!(has_asides(&versions));

        assert_eq!(model_packages_in_place(&versions, &folder), Some(folder.join("node_modules")));

        assert!(!left.exists(), "the aside is deleted");
        assert!(!has_asides(&versions));
        assert_eq!(std::fs::read_to_string(folder.join("node_modules/ai/which")).unwrap(), "placed", "the complete folder stays");
        // Without a complete folder there is nothing in place, and nothing is deleted.
        let elsewhere = versions.join("other-1.0.0");
        let kept = an_install(&versions, ".removing-999997", "kept");
        assert_eq!(model_packages_in_place(&versions, &elsewhere), None);
        assert!(kept.exists());
        std::fs::remove_dir_all(&kept).unwrap();

        // An install that finds the folder complete deletes what was left too.
        let left = an_install(&versions, ".removing-999998", "left by a kill");
        put_model_packages_in_place(&an_install(&versions, ".installing-2", "ours"), &folder, "ai 7.0.186").unwrap();
        assert!(!left.exists(), "the aside is deleted");
        assert_eq!(std::fs::read_to_string(folder.join("node_modules/ai/which")).unwrap(), "placed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// TEAM-63: the folder to replace is moved aside whole, never deleted where it is.
    #[test]
    fn a_folder_is_moved_aside_whole() {
        let root = std::env::temp_dir().join(format!("hub-desktop-model-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("model-packages");
        let folder = an_install(&versions, "folder", "old");
        let left = an_install(&versions, &format!(".removing-{}", std::process::id()), "left before");

        let aside = move_aside(&folder, &versions);

        assert_eq!(aside, left);
        assert!(!folder.exists());
        assert_eq!(std::fs::read_to_string(aside.join("node_modules/ai/which")).unwrap(), "old");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// TEAM-63: while another runner process holds the lock (it is between its check and its
    /// rename, or deleting asides), this one waits, and then keeps the complete folder that one
    /// put in place.
    #[test]
    fn an_install_waits_for_the_other_process_holding_the_lock() {
        let root = std::env::temp_dir().join(format!("hub-desktop-model-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("model-packages");
        let folder = model_packages_folder(&versions);
        // The other process holds the lock with its complete folder still aside.
        let theirs = an_install(&versions, ".removing-1", "theirs");
        std::fs::write(theirs.join(".complete"), "ai 7.0.186").unwrap();
        let held = runner_only_file(&versions.join(".lock")).unwrap();
        held.lock().unwrap();
        let ours = an_install(&versions, ".installing-2", "ours");

        let (done, finished) = std::sync::mpsc::channel();
        let putting = {
            let (ours, folder) = (ours.clone(), folder.clone());
            std::thread::spawn(move || done.send(put_model_packages_in_place(&ours, &folder, "ai 7.0.186")).unwrap())
        };
        assert!(finished.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "it waits for the lock");
        assert!(theirs.join(".complete").is_file(), "their folder is not deleted meanwhile");
        assert!(!folder.exists());
        std::fs::rename(&theirs, &folder).unwrap();
        drop(held);

        finished.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap();
        putting.join().unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("node_modules/ai/which")).unwrap(), "theirs");
        assert!(!ours.exists(), "this install is discarded");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What an install leaves is made the runner's alone before any job sees it, whoever runs the
    /// tests: the job's user (another, where the runner is root) must not leave something there
    /// for the next job, which has a key.
    #[cfg(unix)]
    #[test]
    fn the_models_packages_are_put_in_place_readable_by_all_and_writable_by_the_runner_alone() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("hub-desktop-model-modes-{}", std::process::id()));
        let versions = root.join("model-packages");
        let (installing, folder) = (versions.join(".installing-1"), model_packages_folder(&versions));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(installing.join("node_modules/ai/dist")).unwrap();
        std::fs::create_dir_all(installing.join("node_modules/.bin")).unwrap();
        std::fs::write(installing.join("node_modules/ai/dist/index.js"), "export {};").unwrap();
        std::fs::write(installing.join("node_modules/ai/private.json"), "{}").unwrap();
        std::fs::write(installing.join("node_modules/.bin/tool"), "#!/bin/sh").unwrap();
        // As loose as an install could leave them, and one file nobody else could read.
        let set = |path: &Path, mode: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        for dir in [&versions, &installing, &installing.join("node_modules"), &installing.join("node_modules/ai"), &installing.join("node_modules/ai/dist")] {
            set(dir, 0o777);
        }
        set(&installing.join("node_modules/ai/dist/index.js"), 0o666);
        set(&installing.join("node_modules/ai/private.json"), 0o600);
        set(&installing.join("node_modules/.bin/tool"), 0o777);

        put_model_packages_in_place(&installing, &folder, "ai 7.0.186").unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert!(!installing.exists());
        assert_eq!(std::fs::read_to_string(folder.join(".complete")).unwrap(), "ai 7.0.186");
        for (path, wanted) in [
            (versions.clone(), 0o755),
            (folder.clone(), 0o755),
            (folder.join(".complete"), 0o644),
            (folder.join("node_modules/ai"), 0o755),
            (folder.join("node_modules/ai/dist/index.js"), 0o644),
            (folder.join("node_modules/ai/private.json"), 0o644),
            (folder.join("node_modules/.bin/tool"), 0o755),
            (versions.join(".lock"), 0o600),
        ] {
            assert_eq!(mode(&path), wanted, "{}", path.display());
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_models_packages_are_linked_where_e2e_is_installed_and_never_through_a_link() {
        let root = std::env::temp_dir().join(format!("hub-desktop-link-models-{}", std::process::id()));
        let (job, packages, outside) = (root.join("job"), root.join("packages/node_modules"), root.join("outside"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(job.join("src/node_modules/e2e")).unwrap();
        std::fs::create_dir_all(job.join("src/e2e")).unwrap();
        std::fs::create_dir_all(packages.join("@ai-sdk/anthropic")).unwrap();
        std::fs::create_dir_all(packages.join("ai")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // e2e is installed at the repository's root, the suite is in e2e/: the links go to the root's node_modules.
        let linked = link_model_packages(&job, "e2e", &packages, &["ai", "@ai-sdk/anthropic"], None).unwrap();
        assert_eq!(linked, vec!["ai", "@ai-sdk/anthropic"]);
        assert_eq!(std::fs::read_link(job.join("src/node_modules/ai")).unwrap(), packages.join("ai"));
        assert_eq!(std::fs::read_link(job.join("src/node_modules/@ai-sdk/anthropic")).unwrap(), packages.join("@ai-sdk/anthropic"));

        // What the suite has itself is left alone.
        std::fs::create_dir_all(job.join("src/e2e/node_modules/e2e")).unwrap();
        std::fs::create_dir_all(job.join("src/e2e/node_modules/ai")).unwrap();
        assert_eq!(link_model_packages(&job, "e2e", &packages, &["ai", "@ai-sdk/anthropic"], None).unwrap(), vec!["@ai-sdk/anthropic"]);
        assert!(std::fs::symlink_metadata(job.join("src/e2e/node_modules/ai")).unwrap().is_dir());

        // A node_modules that is a link the repository put there: nothing is made where it leads.
        std::fs::remove_dir_all(job.join("src/e2e/node_modules")).unwrap();
        std::fs::create_dir_all(outside.join("e2e")).unwrap();
        std::os::unix::fs::symlink(&outside, job.join("src/e2e/node_modules")).unwrap();
        assert!(link_model_packages(&job, "e2e", &packages, &["ai"], None).is_err());
        assert!(std::fs::symlink_metadata(outside.join("ai")).is_err());

        // A suite without e2e installed gets nothing.
        std::fs::remove_file(job.join("src/e2e/node_modules")).unwrap();
        std::fs::remove_dir_all(job.join("src/node_modules")).unwrap();
        assert!(link_model_packages(&job, "e2e", &packages, &["ai"], None).unwrap_err().contains("no e2e"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_runner_writes_into_the_jobs_folder_through_no_link_the_job_put_there() {
        let root = std::env::temp_dir().join(format!("hub-desktop-write-below-{}", std::process::id()));
        let (job, outside) = (root.join("job"), root.join("outside"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(job.join("src/e2e")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("kept.txt"), "keep me").unwrap();

        // A folder on the way that is a link: nothing is written where it leads.
        std::os::unix::fs::symlink(&outside, job.join("src/linked")).unwrap();
        assert!(write_below(&job, Path::new("src/linked"), "kept.txt", b"x", None).is_err());
        std::fs::remove_dir_all(job.join("src")).unwrap();
        std::os::unix::fs::symlink(&outside, job.join("src")).unwrap();
        assert!(write_below(&job, Path::new("src"), "kept.txt", b"x", None).is_err());
        assert_eq!(std::fs::read_to_string(outside.join("kept.txt")).unwrap(), "keep me");
        assert!(write_below(&job, Path::new("../outside"), "kept.txt", b"x", None).is_err());

        // A link at the name is taken away, not written through.
        std::fs::remove_file(job.join("src")).unwrap();
        std::fs::create_dir_all(job.join("src/e2e")).unwrap();
        std::os::unix::fs::symlink(outside.join("kept.txt"), job.join("src/e2e/config.ts")).unwrap();
        write_below(&job, Path::new("src/e2e"), "config.ts", b"written", None).unwrap();
        assert_eq!(std::fs::read_to_string(job.join("src/e2e/config.ts")).unwrap(), "written");
        assert!(!std::fs::symlink_metadata(job.join("src/e2e/config.ts")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(outside.join("kept.txt")).unwrap(), "keep me");

        // The suite at the repository's root.
        write_below(&job, &Path::new("src").join(""), "config.ts", b"at the root", None).unwrap();
        assert_eq!(std::fs::read_to_string(job.join("src/config.ts")).unwrap(), "at the root");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_tests_of_a_scenarios_job_are_written_into_the_suite_through_no_link_and_taken_away_after() {
        let root = std::env::temp_dir().join(format!("hub-desktop-scenarios-{}", std::process::id()));
        let (job, outside) = (root.join("job"), root.join("outside"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(job.join("src/e2e")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // Folders the suite lacks are made, one by one.
        make_folders_below(&job, Path::new("src/e2e"), Path::new("modules/clients"), None).unwrap();
        write_below(&job, Path::new("src/e2e/modules/clients"), "exploration-15.e2e.ts", b"test", None).unwrap();
        assert_eq!(std::fs::read_to_string(job.join("src/e2e/modules/clients/exploration-15.e2e.ts")).unwrap(), "test");

        // A folder on the way that the repository made a link: nothing is made where it leads.
        std::os::unix::fs::symlink(&outside, job.join("src/e2e/linked")).unwrap();
        assert!(make_folders_below(&job, Path::new("src/e2e"), Path::new("linked/deeper"), None).is_err());
        assert!(!outside.join("deeper").exists());
        assert!(make_folders_below(&job, Path::new("src/e2e"), Path::new("../escape"), None).is_err());

        // Taking a file away takes a link at its name, never what it points at.
        std::fs::write(outside.join("kept.txt"), "keep me").unwrap();
        std::os::unix::fs::symlink(outside.join("kept.txt"), job.join("src/e2e/kept.txt")).unwrap();
        remove_below(&job, Path::new("src/e2e"), "kept.txt").unwrap();
        assert_eq!(std::fs::read_to_string(outside.join("kept.txt")).unwrap(), "keep me");
        remove_below(&job, Path::new("src/e2e/modules/clients"), "exploration-15.e2e.ts").unwrap();
        assert!(!job.join("src/e2e/modules/clients/exploration-15.e2e.ts").exists());
        remove_below(&job, Path::new("src/e2e"), "never-there.e2e.ts").unwrap();

        std::fs::remove_dir_all(&root).unwrap();
    }

    fn scenarios(paths: &[&str]) -> JobScenarios {
        JobScenarios { folder: "tests".to_string(), files: paths.iter().map(|path| ScenarioFile { path: path.to_string(), content: "test".to_string() }).collect() }
    }

    #[test]
    fn a_scenarios_job_writes_only_test_files_inside_the_suite_and_runs_them_once_with_its_config() {
        let fine = scenarios(&["tests/exploration-15.e2e.ts", "tests/exploration-15.bugbash.e2e.ts"]);
        let files = checked_scenarios(Some(&fine)).unwrap();
        let job: TestJob = serde_json::from_value(serde_json::json!({ "id": 9, "projectKey": "WEB", "repo": "acme/web", "ref": "abc", "kind": "scenarios", "video": "off", "trace": "off" })).unwrap();

        assert!(job.verifies_scenarios() && job.takes_model());
        assert_eq!(
            scenarios_arguments(&job, &files),
            owned(&[
                "--no", "--", "e2e", "run", "tests/exploration-15.e2e.ts", "tests/exploration-15.bugbash.e2e.ts", "--config", SCENARIOS_CONFIG, "--output", ".e2e",
                "--retries", "0", "--video=off", "--trace=off"
            ])
        );

        for wrong in ["../x.e2e.ts", "/etc/x.e2e.ts", "tests/x.ts", ".e2e/x.e2e.ts", "tests/.hidden/x.e2e.ts", "a\\b.e2e.ts", "--grep.e2e.ts/../x.e2e.ts", "-x/a.e2e.ts", "tests/--reporter=x.e2e.ts"] {
            assert!(checked_scenarios(Some(&scenarios(&[wrong]))).is_err(), "{wrong}");
        }
        assert!(checked_scenarios(Some(&scenarios(&["tests/a.e2e.ts", "tests/a.e2e.ts"]))).is_err());
        assert!(checked_scenarios(Some(&scenarios(&[]))).is_err());
        assert!(checked_scenarios(None).is_err());
    }

    fn scaffold(folder: &str, paths: &[&str]) -> JobScaffold {
        JobScaffold { folder: folder.to_string(), files: paths.iter().map(|path| ScenarioFile { path: path.to_string(), content: "x".to_string() }).collect() }
    }

    #[test]
    fn team_hubs_own_suite_is_only_the_files_team_hub_writes_in_a_folder_of_the_repository() {
        let paths = ["package.json", "e2e.config.ts", "tests/setup/admin.setup.e2e.ts", "tests/setup/team.lead.setup.e2e.ts", "README.md", ".gitignore"];
        let fine = scaffold("e2e", &paths);
        let (folder, files) = checked_scaffold(&fine).unwrap();
        assert_eq!((folder, files.len()), ("e2e", 6));
        assert_eq!(checked_scaffold(&scaffold("tests/browser/", &paths)).unwrap().0, "tests/browser");

        for wrong in ["", "../e2e", "/e2e", ".github", "e2e/.hidden", "-e2e", "a\\b"] {
            assert!(checked_scaffold(&scaffold(wrong, &paths)).is_err(), "folder {wrong}");
        }

        for wrong in ["src/app.ts", "../package.json", "tests/cart.e2e.ts", "tests/setup/../x.setup.e2e.ts", "tests/setup/.x.setup.e2e.ts", "tests/setup/a/b.setup.e2e.ts", ".env"] {
            assert!(checked_scaffold(&scaffold("e2e", &[OWN_SUITE_CONFIG, wrong])).is_err(), "file {wrong}");
        }

        // The test of a scenario composed in team-hub, by its one name, and no other test file.
        assert_eq!(checked_scaffold(&scaffold("e2e", &[OWN_SUITE_CONFIG, SCENARIO_RUN_FILE])).unwrap().1.len(), 2);

        for wrong in ["tests/scenario-2.e2e.ts", "scenario.e2e.ts", "tests/x/scenario.e2e.ts", "tests/scenario.e2e.ts/x"] {
            assert!(checked_scaffold(&scaffold("e2e", &[OWN_SUITE_CONFIG, wrong])).is_err(), "file {wrong}");
        }

        assert!(checked_scaffold(&scaffold("e2e", &[OWN_SUITE_CONFIG, SCENARIO_RUN_FILE, SCENARIO_RUN_FILE])).is_err());

        assert!(checked_scaffold(&scaffold("e2e", &["package.json"])).unwrap_err().contains("without its e2e.config.ts"));
        assert!(checked_scaffold(&scaffold("e2e", &[OWN_SUITE_CONFIG, OWN_SUITE_CONFIG])).is_err());
        assert!(checked_scaffold(&scaffold("e2e", &[])).is_err());
    }

    #[test]
    fn team_hubs_own_suite_has_e2e_its_web_engine_and_the_models_packages_in_a_folder_of_their_own() {
        assert_eq!(&SUITE_PACKAGES[2..], &MODEL_PACKAGES[..]);
        assert_eq!(SUITE_PACKAGES[..2], [("e2e", "0.26.1"), ("@e2e-dev/web", "0.17.2")]);

        let cache = Path::new("/cache");
        assert_eq!(MODEL_PACKAGES.get(3), Some(&("@ai-sdk/openai", "4.0.126")));
        assert_eq!(model_packages_folder(cache), cache.join("ai-7.0.186_anthropic-4.0.112_openai-compatible-3.0.97_openai-4.0.126"));
        assert_eq!(
            packages_folder(cache, &SUITE_PACKAGES),
            cache.join("e2e-0.26.1_e2e-dev-web-0.17.2_ai-7.0.186_anthropic-4.0.112_openai-compatible-3.0.97_openai-4.0.126")
        );

        // A job of a project with only an app has no repository; a server sends it with empty ones.
        let job: TestJob = serde_json::from_value(serde_json::json!({ "id": 3, "projectKey": "WEB", "repo": "", "ref": "", "kind": "explore" })).unwrap();
        assert!(!job.has_repository() && job.explores());
    }

    #[test]
    fn a_test_file_the_suites_listing_does_not_name_is_one_its_config_does_not_find() {
        let wanted = scenarios(&["tests/exploration-1.e2e.ts", "elsewhere/exploration-1.bugbash.e2e.ts"]);
        let files: Vec<&ScenarioFile> = wanted.files.iter().collect();
        let listing = serde_json::json!({ "pairs": [{ "file": "tests/exploration-1.e2e.ts", "title": "t" }, { "file": "tests/cart.e2e.ts", "title": "c" }] });

        assert_eq!(not_listed(listing.to_string().as_bytes(), &files).unwrap(), ["elsewhere/exploration-1.bugbash.e2e.ts"]);
        assert!(not_listed(b"not json", &files).is_err());
    }

    #[test]
    fn the_config_of_a_verification_is_the_suites_own_with_the_organizations_model_and_no_other_address() {
        let plain = scenarios_config("e2e.config.ts", 9, None);
        assert!(plain.starts_with("// Written by the team-hub runner for test job 9, which verifies tests made from an exploration"), "{plain}");
        assert!(plain.ends_with("import config from \"./e2e.config.ts\";\n\nexport default {\n  ...config,\n};\n"), "{plain}");
        assert!(!plain.contains("targets") && !plain.contains("url"), "{plain}");

        let with_model = scenarios_config("e2e.config.ts", 9, Some(&model("messages")));
        assert!(with_model.contains("createAnthropic") && with_model.contains(MODEL_KEY_VARIABLE), "{with_model}");
        assert!(with_model.ends_with("export default {\n  ...config,\n  agents,\n  ...(secrets === undefined ? {} : { secrets }),\n};\n"), "{with_model}");
        assert!(!with_model.contains("targets"), "{with_model}");
    }

    /// e2e redacts the key variables of the providers it knows, not `TEAM_HUB_MODEL_KEY`
    /// (`docs/reference/security.mdx` → "Provider keys"): the config registers it as a secret.
    const KEY_AS_SECRET: &str = "const key = process.env.TEAM_HUB_MODEL_KEY;\nconst secrets = key !== undefined && [...key].length >= 6 ? { ...config.secrets, TEAM_HUB_MODEL_KEY: key } : config.secrets;\n";

    #[test]
    fn the_organizations_key_is_one_of_the_runs_secrets_beside_the_suites_own() {
        let configs = [
            explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, Some(&model("messages")), None),
            scenarios_config("e2e.config.ts", 9, Some(&model("chat"))),
            scenario_run_config("e2e.config.ts", 11, Some(&model("messages"))),
        ];

        for config in &configs {
            assert!(config.contains(KEY_AS_SECRET), "{config}");
            // The suite's own secrets and credentials stay: the config is spread first, the secrets merged.
            assert!(config.contains("export default {\n  ...config,\n  agents,\n  ...(secrets === undefined ? {} : { secrets }),\n"), "{config}");
            assert!(!config.contains("sk-org-secret-1234"), "{config}");
        }

        // Without the organization's model there is no key to register, and the suite's config is left as it is.
        for config in [explore_config("e2e.config.ts", "http://127.0.0.1:4173", 7, None, None), scenarios_config("e2e.config.ts", 9, None), scenario_run_config("e2e.config.ts", 11, None)] {
            assert!(!config.contains("secrets") && !config.contains(MODEL_KEY_VARIABLE), "{config}");
        }
    }

    #[test]
    fn a_scenario_composed_in_team_hub_runs_its_test_alone_once_recorded_with_its_own_config() {
        assert_eq!(
            scenario_run_arguments(),
            ["--no", "--", "e2e", "run", "tests/scenario.e2e.ts", "--config", "e2e.team-hub-scenario-run.config.ts", "--output", ".e2e", "--retries", "0", "--video=on", "--trace=on"]
        );

        let config = scenario_run_config("e2e.config.ts", 11, Some(&model("messages")));
        assert!(config.starts_with("// Written by the team-hub runner for test job 11, which runs a scenario composed in team-hub:\n"), "{config}");
        assert!(config.contains("import config from \"./e2e.config.ts\";\n") && config.contains("createAnthropic"), "{config}");
        // The suite's config opens the app from APP_URL: no address of the runner's.
        assert!(!config.contains("targets") && !config.contains("const url"), "{config}");

        let job: TestJob = serde_json::from_value(json!({ "id": 11, "projectKey": "WEB", "repo": "", "ref": "", "kind": "scenario-run" })).unwrap();
        assert!(job.runs_scenario() && job.takes_model() && !job.has_repository() && !job.explores() && !job.verifies_scenarios());
    }

    #[test]
    fn arguments_are_split_like_a_shell_would_and_nothing_is_run() {
        assert_eq!(words("--workers 2  tests/a.e2e.ts"), vec!["--workers", "2", "tests/a.e2e.ts"]);
        assert_eq!(words("--grep \"signs in\" --tag 'a b'"), vec!["--grep", "signs in", "--tag", "a b"]);
        assert_eq!(words("a\\ b \"\" $(rm -rf /); `x`"), vec!["a b", "", "$(rm", "-rf", "/);", "`x`"]);
        assert!(words("   ").is_empty());
    }

    #[test]
    fn the_output_folder_follows_the_run_arguments() {
        assert_eq!(output_folder(&words("--workers 2")), ".e2e");
        assert_eq!(output_folder(&words("--output out/e2e --workers 2")), "out/e2e");
        assert_eq!(output_folder(&words("--output=test-results")), "test-results");
        assert!(is_inside_path("out/e2e") && !is_inside_path("../out") && !is_inside_path("/tmp/out") && !is_inside_path(""));
    }

    fn listing(results: &Path) -> MissingListing<'_> {
        MissingListing { results, job_folder: results.parent().unwrap_or(results), given: false }
    }

    /// A desktop app's data folder with job 7's results folder in it, as `e2e` makes it.
    fn recording_job(label: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("hub-stash-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let results = root.join("jobs/7/e2e/.e2e/results");

        std::fs::create_dir_all(results.join("video")).unwrap();

        (root, results)
    }

    fn videos(paths: &[&str]) -> Value {
        json!({ "artifacts": paths.iter().map(|path| json!({ "kind": "video", "mediaType": "video/webm", "path": path })).collect::<Vec<_>>() })
    }

    #[test]
    fn a_video_staged_while_recording_is_kept_when_the_results_folder_loses_it() {
        let (root, results) = recording_job("lost");
        let mut stash = VideoStash::new(results.clone(), &root, 7);

        // The first segment, saved while the run goes on.
        std::fs::write(results.join("video/video.webm"), b"FIRST").unwrap();
        assert_eq!(stash.sweep(), vec!["[runner] Keeping video/video.webm safe while the job runs".to_string()]);
        assert!(stash.sweep().is_empty(), "staged once");

        // Another process clears the job's folder; e2e makes the folders again for the last segment.
        std::fs::remove_dir_all(root.join("jobs/7")).unwrap();
        std::fs::create_dir_all(results.join("video")).unwrap();
        std::fs::write(results.join("video/video-part2.webm"), b"SECOND").unwrap();
        assert_eq!(stash.sweep().len(), 1);

        let mut report = videos(&["video/video.webm", "video/video-part2.webm"]);
        let mut named = named_artifacts(&report);
        let said = local_recordings(&mut report, &mut named, &results, &root, 7, Some(&mut stash), &mut listing(&results));

        stash.discard();
        assert!(named.is_empty());
        assert_eq!(
            said,
            vec![
                "[runner] Video saved only on the desktop runner: recordings/7/1.webm".to_string(),
                "[runner] Recording video/video.webm was no longer in the results folder; kept from the copy made while it recorded: recordings/7/2.webm".to_string(),
            ]
        );
        assert_eq!(report["artifacts"][0]["path"], "recordings/7/2.webm");
        assert_eq!(report["artifacts"][1]["path"], "recordings/7/1.webm");
        assert_eq!(std::fs::read(root.join("recordings/7/2.webm")).unwrap(), b"FIRST");
        assert_eq!(std::fs::read(root.join("recordings/7/1.webm")).unwrap(), b"SECOND");
        assert_eq!(std::fs::read_dir(root.join("recordings/7")).unwrap().count(), 2, "no staging folder is left");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_staged_link_is_moved_into_place_not_copied() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let (root, results) = recording_job("moved");
        let mut stash = VideoStash::new(results.clone(), &root, 7);

        std::fs::write(results.join("video/video.webm"), b"VIDEO").unwrap();
        stash.sweep();

        let recorded = std::fs::metadata(results.join("video/video.webm")).unwrap();

        assert_eq!(recorded.nlink(), 2, "linked, not copied");

        let mut report = videos(&["video/video.webm"]);
        let mut named = named_artifacts(&report);

        local_recordings(&mut report, &mut named, &results, &root, 7, Some(&mut stash), &mut listing(&results));
        stash.discard();

        let kept = std::fs::metadata(root.join("recordings/7/1.webm")).unwrap();

        assert_eq!((kept.dev(), kept.ino()), (recorded.dev(), recorded.ino()));
        assert_eq!(kept.permissions().mode() & 0o777, 0o600);
        assert_eq!(report["artifacts"][0]["path"], "recordings/7/1.webm");

        // The job's folder goes as it always did; the recording stays.
        std::fs::remove_dir_all(root.join("jobs")).unwrap();
        assert_eq!(std::fs::read(root.join("recordings/7/1.webm")).unwrap(), b"VIDEO");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_or_a_file_outside_results_is_never_staged() {
        let (root, results) = recording_job("outside");
        let outside = root.join("outside");

        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.webm"), b"SECRET").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.webm"), results.join("video/link.webm")).unwrap();
        std::os::unix::fs::symlink(&outside, results.join("video/folder")).unwrap();
        std::fs::hard_link(outside.join("secret.webm"), results.join("video/other-name.webm")).unwrap();
        std::fs::write(results.join("video/notes.txt"), b"not a video").unwrap();

        let mut stash = VideoStash::new(results.clone(), &root, 7);

        assert!(stash.sweep().is_empty());
        assert!(!root.join("recordings").exists(), "nothing was staged");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_recording_lists_what_the_results_folder_holds() {
        let (root, results) = recording_job("listing");

        std::fs::write(results.join("video/shot.png"), vec![0u8; 3000]).unwrap();

        let mut report = json!({ "artifacts": [
            { "kind": "video", "mediaType": "video/webm", "path": "video/video.webm" },
            { "kind": "video", "mediaType": "video/webm", "path": "video/video-part2.webm" },
            { "kind": "screenshot", "mediaType": "image/png", "path": "gone.png" },
        ] });
        let mut named = named_artifacts(&report);
        let job_folder = root.join("jobs/7");
        let mut given = MissingListing { results: &results, job_folder: &job_folder, given: false };
        let said = local_recordings(&mut report, &mut named, &results, &root, 7, None, &mut given);

        // One listing for the job, with the first missing file.
        assert_eq!(
            said,
            vec![
                "[runner] Recording video/video-part2.webm is missing or outside the results folder. No video was uploaded.".to_string(),
                "[runner] The job's folder is there, and its results folder holds 1 file: video/shot.png (3 KB).".to_string(),
                "[runner] Recording video/video.webm is missing or outside the results folder. No video was uploaded.".to_string(),
            ]
        );
        assert!(given.once().is_empty());

        std::fs::remove_dir_all(&results).unwrap();
        assert_eq!(video_stash::results_listing(&results, &job_folder), ["[runner] The job's folder is there, but its results folder is gone."]);
        std::fs::remove_dir_all(&job_folder).unwrap();
        assert_eq!(video_stash::results_listing(&results, &job_folder), ["[runner] The job's folder is gone, and its results folder with it."]);

        // Names as long as e2e's: the listing goes over several lines, none of which the log cuts.
        let attempt = results.join("smoke-works-0123456789abcdef/attempt-1");
        std::fs::create_dir_all(&attempt).unwrap();
        for number in 0..60 {
            std::fs::write(attempt.join(format!("screenshot-{number:02}.png")), b"x").unwrap();
        }
        let lines = video_stash::results_listing(&results, &job_folder);
        assert!(lines.len() > 1 && lines.iter().all(|line| line.chars().count() < MAX_LINE), "{lines:?}");
        assert!(lines[0].starts_with("[runner] The job's folder is there, and its results folder holds 60 files: smoke-works-0123456789abcdef/attempt-1/screenshot-00.png (1 KB), "));
        assert!(lines.last().unwrap().ends_with("attempt-1/screenshot-49.png (1 KB) … and 10 more."), "{lines:?}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_the_apps_own_recordings_of_the_job_are_sent_from_a_report() {
        let report = json!({ "run": { "results": [{ "attempts": [{ "artifacts": [
            { "kind": "video", "path": "recordings/7/1.webm" },
            { "kind": "video", "path": "recordings/7/2.mp4" },
            { "kind": "download", "path": "recordings/7/../../state/desktop.db" },
            { "kind": "video", "path": "recordings/7/sub/3.webm" },
            { "kind": "video", "path": "recordings/8/1.webm" },
            { "kind": "video", "path": "recordings/7/notes.txt" },
            { "kind": "video", "path": "a/video.webm" },
        ] }] }] } });

        assert_eq!(kept_recordings(&report, 7), vec!["recordings/7/1.webm", "recordings/7/2.mp4"]);
    }

    #[test]
    fn staged_videos_are_kept_when_no_report_came() {
        let (root, results) = recording_job("no-report");
        let mut stash = VideoStash::new(results.clone(), &root, 7);

        std::fs::write(results.join("video/video.webm"), b"TWO HOURS").unwrap();
        stash.sweep();
        std::fs::remove_dir_all(root.join("jobs")).unwrap();

        assert_eq!(stash.keep_all(), vec!["[runner] The job ended without a report that names its videos; the video recorded at video/video.webm is kept: recordings/7/1.webm".to_string()]);
        assert_eq!(std::fs::read(root.join("recordings/7/1.webm")).unwrap(), b"TWO HOURS");
        assert_eq!(std::fs::read_dir(root.join("recordings/7")).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_staging_folder_left_by_a_crash_is_kept_once_its_job_is_free() {
        let (root, _) = recording_job("left-staging");
        let folders = Folders::under(&root);
        let staging = root.join("recordings/7/.staging-999");

        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&folders.job_locks).unwrap();
        std::fs::write(root.join("recordings/7/1.webm"), b"OLDER").unwrap();
        std::fs::write(staging.join("1.webm"), b"RECORDED").unwrap();
        std::fs::write(staging.join("2.webm.part"), b"HALF").unwrap();

        // Still the job of another process: left alone.
        let JobLockAttempt::Taken(lock) = JobLock::take(&folders.job_locks, "7").unwrap() else { panic!("the lock was free") };

        assert!(video_stash::keep_left_staging(&root, &folders.job_locks).is_empty());
        assert!(staging.join("1.webm").is_file());
        lock.release();

        assert_eq!(video_stash::keep_left_staging(&root, &folders.job_locks), vec!["Job 7 ended with its runner; a video it recorded is kept: recordings/7/2.webm".to_string()]);
        assert_eq!(std::fs::read(root.join("recordings/7/2.webm")).unwrap(), b"RECORDED");
        assert!(!staging.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn desktop_video_survives_cleanup_and_never_joins_the_uploads() {
        let root = std::env::temp_dir().join(format!("hub-recordings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let results = root.join("results");
        std::fs::create_dir_all(&results).unwrap();
        std::fs::write(results.join("a.WEBM"), b"VIDEO").unwrap();
        std::fs::write(results.join("b.bin"), b"SEGMENT").unwrap();
        // A file from an earlier job with the same id is kept, and the next number is taken.
        std::fs::create_dir_all(root.join("recordings/79")).unwrap();
        std::fs::write(root.join("recordings/79/1.webm"), b"OLDER").unwrap();
        let mut report = json!({"artifacts":[
            {"kind":"download","mediaType":"application/octet-stream","path":"a.WEBM"},
            {"kind":"video","mediaType":"application/octet-stream","path":"b.bin"},
            {"kind":"video","mediaType":"video/webm","path":"../private"},
            {"kind":"screenshot","mediaType":"image/png","path":"shot.png"}
        ]});
        let mut named = named_artifacts(&report);
        let said = local_recordings(&mut report, &mut named, &results, &root, 79, None, &mut listing(&results));
        assert_eq!(named, vec![("shot.png".into(), "image/png".into())]);
        assert!(said[0].contains("../private is missing"), "{said:?}");
        assert_eq!(report["artifacts"][0]["path"], "recordings/79/2.webm");
        assert_eq!(report["artifacts"][1]["path"], "recordings/79/3.video");
        assert_eq!(report["artifacts"][2]["path"], "../private");

        // The same job again: nothing is overwritten.
        let mut retry = json!({"kind":"video","mediaType":"video/webm","path":"a.WEBM"});
        let mut retry_named = named_artifacts(&retry);
        local_recordings(&mut retry, &mut retry_named, &results, &root, 79, None, &mut listing(&results));
        assert!(retry_named.is_empty());
        assert_eq!(retry["path"], "recordings/79/4.webm");

        // Saving fails: the video is still not uploaded, and the report keeps its own path.
        std::fs::write(root.join("recordings/80"), b"not a folder").unwrap();
        let mut failed = json!({"kind":"video","mediaType":"video/webm","path":"a.WEBM"});
        let mut failed_named = named_artifacts(&failed);
        assert!(local_recordings(&mut failed, &mut failed_named, &results, &root, 80, None, &mut listing(&results))[0].contains("Could not save a.WEBM"));
        assert!(failed_named.is_empty());
        assert_eq!(failed["path"], "a.WEBM");

        std::fs::remove_dir_all(&results).unwrap();
        assert_eq!(std::fs::read(root.join("recordings/79/1.webm")).unwrap(), b"OLDER");
        assert_eq!(std::fs::read(root.join("recordings/79/2.webm")).unwrap(), b"VIDEO");
        assert_eq!(std::fs::read(root.join("recordings/79/3.video")).unwrap(), b"SEGMENT");
        assert_eq!(std::fs::read(root.join("recordings/79/4.webm")).unwrap(), b"VIDEO");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn report_repairs_only_unpaired_surrogates_before_upload() {
        let valid = br#"{"note":"\uD83D\uDE00"}"#;
        let (_, sent, count) = parse_report(valid.to_vec()).unwrap();
        assert_eq!((sent, count), (valid.to_vec(), 0));
        let broken = br#"{"note":"\ud83d!\\uD800\uD800\ud83d\uDE00\udfff"}"#;
        let (parsed, sent, count) = parse_report(broken.to_vec()).unwrap();
        assert_eq!(count, 3);
        assert_eq!(parsed["note"], r"�!\uD800�😀�");
        assert_eq!(serde_json::from_slice::<Value>(&sent).unwrap(), parsed);
        assert!(parse_report(br#"{"note":"\ud800""#.to_vec()).is_err());
        assert!(parse_report(br#""\u12""#.to_vec()).is_err());
    }

    #[test]
    fn a_report_names_its_files_by_path_and_the_ones_without_a_path_are_not_files() {
        let report = json!({ "run": { "results": [{ "attempts": [{
            "artifacts": [
                { "id": "a:0", "kind": "screenshot", "mediaType": "image/png", "path": "login-1a2b/attempt-1/screenshots/001-failure.png", "size": 10 },
                { "id": "a:1", "kind": "video", "mediaType": "video/webm", "startedAt": "2026-11-13T10:00:00Z" },
                { "id": "a:2", "kind": "video", "mediaType": "video/mp4", "url": "https://recordings.example/1" },
            ],
            "failure": { "screenshot": { "mediaType": "image/png", "path": "login-1a2b/attempt-1/screenshots/001-failure.png" } },
            "steps": [{ "source": { "file": "tests/a.e2e.ts", "line": 3 }, "artifacts": [{ "kind": "download", "mediaType": "text/csv", "path": "login-1a2b/attempt-1/downloads/export.csv" }] }],
        }] }] } });

        assert_eq!(
            named_artifacts(&report),
            vec![
                ("login-1a2b/attempt-1/screenshots/001-failure.png".to_string(), "image/png".to_string()),
                ("login-1a2b/attempt-1/downloads/export.csv".to_string(), "text/csv".to_string()),
            ]
        );
    }

    #[test]
    fn a_log_line_is_cut_cleaned_and_shows_no_secret() {
        let mut session = Session {
            id: 1,
            step: "running",
            env: BTreeMap::new(),
            masked: vec!["hunter2hunter2".to_string()],
            deadline: Instant::now(),
            timeout_minutes: 1,
            explore_minutes: None,
            waiting: Vec::new(),
            groups: Vec::new(),
            watching: false,
            said: None,
            unknown_command: false,
            unknown_budget: false,
            no_chatgpt: false,
            suite_model: false,
            repo_suite: false,
            brief_dropped: false,
            stash: None,
            codex_limited: None,
            no_claude_agent: false,
        };

        session.push("\u{1b}[32m✓\u{1b}[0m signed in with hunter2hunter2");
        session.push(&"ż".repeat(MAX_LINE + 50));

        assert_eq!(session.waiting[0], "✓ signed in with ***");
        assert_eq!(session.waiting[1].chars().count(), MAX_LINE);

        for _ in 0..MAX_WAITING_LINES + 10 {
            session.push("noise");
        }

        assert!(session.waiting.len() <= MAX_WAITING_LINES && session.waiting[0].contains("lines were left out"));
    }

    #[test]
    fn settings_show_their_secrets_by_name_only() {
        let settings: JobSettings =
            serde_json::from_value(json!({ "secrets": { "API_KEY": "s3cr3t-value" }, "env": { "BASE": "http://x" } })).unwrap();

        assert_eq!((settings.install_command.as_str(), settings.timeout_minutes), ("npm ci", 30));
        assert!(format!("{settings:?}").contains("API_KEY") && !format!("{settings:?}").contains("s3cr3t-value"));
    }

    fn job_folders(label: &str) -> Folders {
        let root = std::env::temp_dir().join(format!("hub-job-locks-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folders = Folders::under(&root);

        std::fs::create_dir_all(folders.jobs.join("41").join("e2e")).unwrap();
        std::fs::write(folders.jobs.join("41").join("e2e").join("video.webm"), b"segment").unwrap();
        std::fs::create_dir_all(&folders.job_locks).unwrap();

        folders
    }

    #[test]
    fn a_jobs_folder_held_by_another_process_survives_a_new_runner() {
        let folders = job_folders("held");
        let JobLockAttempt::Taken(lock) = JobLock::take(&folders.job_locks, "41").unwrap() else { panic!("the lock was free") };

        std::fs::create_dir_all(folders.jobs.join("40")).unwrap();
        clear_left_jobs(&folders);

        assert!(folders.jobs.join("41").join("e2e").join("video.webm").is_file(), "the running job's folder is left alone");
        assert!(folders.job_locks.join("41.lock").is_file());
        assert!(!folders.jobs.join("40").exists(), "a folder nobody holds is removed");
        assert!(matches!(JobLock::take(&folders.job_locks, "41").unwrap(), JobLockAttempt::Held));

        // Once the job is over its process removes the folder and the lock, and lets go.
        std::fs::remove_dir_all(folders.jobs.join("41")).unwrap();
        lock.release();

        assert!(!folders.job_locks.join("41.lock").exists());
        assert!(matches!(JobLock::take(&folders.job_locks, "41").unwrap(), JobLockAttempt::Taken(_)));

        let _ = std::fs::remove_dir_all(folders.jobs.parent().unwrap());
    }

    #[test]
    fn a_folder_left_by_a_crash_is_removed_and_its_lock_with_it() {
        let folders = job_folders("crash");

        // A crash lets go of the lock and leaves its file; a lock file with no folder is left too.
        std::fs::write(folders.job_locks.join("41.lock"), b"").unwrap();
        std::fs::write(folders.job_locks.join("39.lock"), b"").unwrap();
        // A lock held for a job just claimed, whose folder is not there yet.
        let JobLockAttempt::Taken(claimed) = JobLock::take(&folders.job_locks, "42").unwrap() else { panic!("the lock was free") };

        clear_left_jobs(&folders);

        assert!(!folders.jobs.join("41").exists());
        assert!(!folders.job_locks.join("41.lock").exists());
        assert!(!folders.job_locks.join("39.lock").exists());
        assert!(folders.job_locks.join("42.lock").is_file(), "a held lock stays, folder or not");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(std::fs::metadata(&folders.job_locks).unwrap().permissions().mode() & 0o777, 0o700);
        }

        claimed.release();

        let _ = std::fs::remove_dir_all(folders.jobs.parent().unwrap());
    }

    #[test]
    fn a_lock_whose_file_was_replaced_is_taken_on_the_new_file() {
        let folders = job_folders("replaced");
        let JobLockAttempt::Taken(first) = JobLock::take(&folders.job_locks, "41").unwrap() else { panic!("the lock was free") };

        // Released: its file is gone, and the next to take it makes a new one.
        first.release();

        let JobLockAttempt::Taken(second) = JobLock::take(&folders.job_locks, "41").unwrap() else { panic!("the lock was free") };

        assert!(folders.job_locks.join("41.lock").is_file());
        assert!(matches!(JobLock::take(&folders.job_locks, "41").unwrap(), JobLockAttempt::Held));

        second.release();

        let _ = std::fs::remove_dir_all(folders.jobs.parent().unwrap());
    }
}
