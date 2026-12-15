//! The shapes this module sends to the web interface and to agents.

use std::collections::BTreeMap;

use hub_core::{Id, StatusCategory};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How one test ended in one run. A test that timed out failed; one the run stopped before a
/// verdict, or that was skipped on purpose, is `skipped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eStatus {
    Passed,
    Failed,
    /// Failed at least once, then passed on a retry.
    Flaky,
    Skipped,
}

impl E2eStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Flaky => "flaky",
            Self::Skipped => "skipped",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Passed, Self::Failed, Self::Flaky, Self::Skipped].into_iter().find(|status| status.as_str() == text)
    }

    /// The worse of two results wins when a test ran on several targets in one run.
    pub fn severity(self) -> u8 {
        match self {
            Self::Skipped => 0,
            Self::Passed => 1,
            Self::Flaky => 2,
            Self::Failed => 3,
        }
    }
}

/// How a whole run ended, as its report says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eRunStatus {
    Passed,
    Failed,
    /// Something other than a test failed: the app did not start, the report could not be written.
    Error,
    Interrupted,
    /// Credentials, the environment or a budget kept every failing test from a verdict.
    Blocked,
}

impl E2eRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
            Self::Blocked => "blocked",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Passed, Self::Failed, Self::Error, Self::Interrupted, Self::Blocked].into_iter().find(|status| status.as_str() == text)
    }
}

/// What an issue's tests say together: failing when any of them fails, else flaky when any
/// is flaky, else passing when any passed; `skipped` when none of them has run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eIssueState {
    Passing,
    Failing,
    Flaky,
    Skipped,
}

impl E2eIssueState {
    pub const ALL: [E2eIssueState; 4] = [Self::Passing, Self::Failing, Self::Flaky, Self::Skipped];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passing => "passing",
            Self::Failing => "failing",
            Self::Flaky => "flaky",
            Self::Skipped => "skipped",
        }
    }

    pub fn of(passing: i64, failing: i64, flaky: i64) -> Self {
        if failing > 0 {
            Self::Failing
        } else if flaky > 0 {
            Self::Flaky
        } else if passing > 0 {
            Self::Passing
        } else {
            Self::Skipped
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eRun {
    pub id: Id,
    pub project_key: String,
    pub name: Option<String>,
    /// `json` (the framework's report) or `junit`.
    pub format: String,
    pub status: E2eRunStatus,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub pr_number: Option<i64>,
    pub ci_url: Option<String>,
    /// The runner and its version, e.g. `e2e 0.23.0`.
    pub runner: Option<String>,
    /// What kept the run from reaching its tests, when something did.
    pub error: Option<String>,
    pub started_at: String,
    pub duration_ms: i64,
    pub total: i64,
    pub passed: i64,
    pub failed: i64,
    pub flaky: i64,
    pub skipped: i64,
    /// Steps an agent carried out (`agent.act`, `agent.assert`, …) over the whole run.
    pub agent_steps: i64,
    pub model_calls: i64,
    pub model_tokens: i64,
    pub cost_usd: Option<f64>,
    pub created_by: Option<Id>,
    pub created_at: String,
    /// The run explored the app toward a goal (`e2e explore`) rather than running the suite: it
    /// is listed with the project's runs, but is never its latest run. A run of the suite that
    /// also carries a record of an exploration is not one.
    pub explored: bool,
    /// The run is that of a scenario composed in team-hub of the steps of the project's library
    /// (TEAM-84): it is listed with the project's runs, but is never its latest run, its tests are
    /// none of the project's, and no bug is filed from them.
    pub scenario_run: bool,
}

/// An issue a test verifies.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eIssueRef {
    pub key: String,
    pub summary: String,
    pub status: String,
    /// The issue is in a "done" status.
    pub done: bool,
    /// Linked by hand rather than by a key in the test's title or tags.
    pub manual: bool,
}

/// A test's result in one of its recent runs.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eHistoryPoint {
    pub run_id: Id,
    pub status: E2eStatus,
    pub at: String,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eTest {
    pub id: Id,
    pub file: String,
    /// The describe titles and the test's own, joined with ` > `.
    pub title: String,
    pub tags: Vec<String>,
    pub line: Option<i64>,
    /// The result in the newest run that ran the test; none when it has not run yet.
    pub status: Option<E2eStatus>,
    pub last_run_id: Option<Id>,
    pub last_at: Option<String>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub duration_ms: Option<i64>,
    pub attempts: Option<i64>,
    pub message: Option<String>,
    pub error_code: Option<String>,
    /// Flaky in its newest run, or passing and failing by turns in the recent ones.
    pub unstable: bool,
    /// Recent runs, oldest first.
    pub history: Vec<E2eHistoryPoint>,
    pub issues: Vec<E2eIssueRef>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eCounts {
    pub total: i64,
    pub passing: i64,
    pub failing: i64,
    pub flaky: i64,
    pub skipped: i64,
    /// Tests that verify no issue.
    pub unlinked: i64,
}

/// Everything the project's Tests page shows.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eProjectTests {
    pub project_key: String,
    pub latest_run: Option<E2eRun>,
    /// Newest first.
    pub runs: Vec<E2eRun>,
    pub tests: Vec<E2eTest>,
    pub counts: E2eCounts,
    pub can_edit: bool,
    pub can_admin: bool,
    /// Where CI posts run reports for this project.
    pub ingest_url: String,
    /// The address of this instance, for the reporter's configuration, and for links that leave
    /// the page (an issue filed from a finding).
    pub base_url: String,
    /// The organization of the project: links that leave the page name it (`?org=`), since project
    /// keys are unique only within an organization (TEAM-62).
    pub org_id: Id,
    /// The issue type "Create bug" uses, when the project has one called Bug.
    pub bug_type_id: Option<Id>,
}

/// One test in one run.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eRunResult {
    pub id: Id,
    pub test_id: Id,
    pub title: String,
    pub file: String,
    /// The line that failed, or where the test is declared.
    pub line: Option<i64>,
    /// The target (browser, device) or agent, when the run had several.
    pub variant: String,
    pub status: E2eStatus,
    pub duration_ms: i64,
    pub attempts: i64,
    pub message: Option<String>,
    pub error_code: Option<String>,
    pub agent_steps: i64,
    pub model_calls: i64,
    pub model_tokens: i64,
    pub cost_usd: Option<f64>,
    /// Recordings and screenshots the report names for this result.
    pub videos: i64,
    pub screenshots: i64,
    /// The report told the steps of this result, so it has a session to open.
    pub has_session: bool,
    /// The result of an exploration (the virtual file `explore` of a run that carries a record of
    /// one, which may also have run the suite): it is no test and verifies no issue, so it is never
    /// linked to one and no bug is filed from it.
    pub exploration: bool,
    pub issues: Vec<E2eIssueRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eRunDetail {
    pub run: E2eRun,
    /// The job that produced the run, when one did.
    pub job_id: Option<Id>,
    /// Failures first, then flaky, passed and skipped tests.
    pub results: Vec<E2eRunResult>,
    /// The report's `run.explore` as it came, for a run of `e2e explore` (`docs/e2e-jobs.md` →
    /// "Exploring the app"): the goal, budgets, why it ended, the summary, steps and findings.
    #[ts(type = "Record<string, unknown> | null")]
    pub explore: Option<serde_json::Value>,
    /// The issues findings of `explore` were filed as, those the viewer may see.
    pub finding_issues: Vec<E2eFindingIssue>,
    /// For an exploration a job produced: what earlier runs of the project left, as its runner was
    /// handed it for the agent (TEAM-29, `brief`); none when it was handed none.
    pub brief: Option<String>,
}

/// The issue a finding of an exploration was filed as (`POST /runs/{id}/finding-issues`).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eFindingIssue {
    /// The finding's key: its `id` in the record, else `#` and its index (`findings::finding_key`).
    pub finding: String,
    pub key: String,
    pub summary: String,
    /// The name of the issue's status, and its category.
    pub status: String,
    pub category: StatusCategory,
}

/// A finding to file as an issue: what the issue says, as the person read it in the dialog.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eFindingDraft {
    /// The finding's key (`E2eFindingIssue.finding`).
    pub finding: String,
    pub summary: String,
    pub description: String,
}

/// Findings of one exploration to file as issues of its project, each of the type given (the
/// project's default type when none is).
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eFileFindings {
    #[serde(default)]
    #[ts(optional)]
    pub type_id: Option<Id>,
    pub findings: Vec<E2eFindingDraft>,
}

/// A finding that could not be filed, and why.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eFindingFailure {
    pub finding: String,
    pub error: String,
}

/// What filing findings came to: the issues made, each linked to its finding; the findings that
/// already had an issue (or were asked for twice), which got none; and those that failed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eFindingIssues {
    pub created: Vec<E2eFindingIssue>,
    pub skipped: Vec<String>,
    pub failed: Vec<E2eFindingFailure>,
}

/// One past exploration of a project (`GET /projects/{key}/explorations`), read from the record
/// its run keeps (`E2eRunDetail.explore`); the run's page is its report.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eExploration {
    /// The run that holds it.
    pub id: Id,
    pub started_at: String,
    /// Empty when the record does not say.
    pub goal: String,
    /// Why it stopped: `finished`, `skipped`, `step-limit`, `time`, `stuck` or `aborted`.
    pub ended: Option<String>,
    /// Kept findings of kind `issue` (functional defects) and `warning` (cosmetic).
    pub issues: i64,
    pub warnings: i64,
    /// Findings the run did not keep because the record was over 2 MB; their kind is not known.
    pub findings_not_kept: i64,
    /// The steps the agent ran, also those the run did not keep.
    pub steps: i64,
    pub status: E2eRunStatus,
    /// How long it ran.
    pub duration_ms: Option<i64>,
    /// What its model cost: what the job's model cost the organization, else what the report says
    /// (`metrics.rs`).
    pub cost_usd: Option<f64>,
    /// Of the kept findings, those no earlier exploration of the project reported (by title and
    /// path, `metrics.rs`) and those one did; together, `issues` and `warnings`.
    pub new_findings: i64,
    pub repeated_findings: i64,
}

/// The project's newest explorations, oldest first (`GET /projects/{key}/explorations/trend`): how
/// steps, time, cost and new findings go from run to run.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eExplorationTrend {
    pub explorations: Vec<E2eExploration>,
}

/// A page of a project's explorations, newest first; `more` when older ones are left
/// (`?before=` the last one's id).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eExplorations {
    pub explorations: Vec<E2eExploration>,
    pub more: bool,
}

/// A test as an issue sees it: its last result, and where that result came from.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eIssueTest {
    pub test_id: Id,
    /// The project the test's runs are posted to.
    pub project_key: String,
    pub title: String,
    pub file: String,
    pub line: Option<i64>,
    pub status: Option<E2eStatus>,
    pub at: Option<String>,
    pub run_id: Option<Id>,
    pub run_name: Option<String>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub ci_url: Option<String>,
    pub duration_ms: Option<i64>,
    pub message: Option<String>,
    pub manual: bool,
    /// Recent runs, oldest first.
    pub history: Vec<E2eHistoryPoint>,
}

/// The "Tests" panel of an issue.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eIssuePanel {
    pub state: Option<E2eIssueState>,
    pub tests: Vec<E2eIssueTest>,
}

/// The mark on an issue's card or row.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eBadge {
    pub state: E2eIssueState,
    pub total: i64,
    pub passing: i64,
    pub failing: i64,
    pub flaky: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eDashboardIssue {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub done: bool,
    /// The failing tests only.
    pub tests: Vec<E2eIssueTest>,
}

/// "My issues with failing tests" on the dashboard.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eDashboard {
    pub issues: Vec<E2eDashboardIssue>,
}

/// The answer to a posted run report.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eIngestResult {
    pub run: E2eRun,
    /// False when a report with this run id had been stored already; nothing changed then.
    pub created: bool,
    /// Keys of the issues the run's tests verify.
    pub linked_issues: Vec<String>,
    /// The run's page in team-hub.
    pub url: String,
}

// ---------- test jobs ----------

/// Which attempts are recorded as video. The names are the framework's `--video` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum E2eVideoMode {
    On,
    RetainOnFailure,
    OnFirstRetry,
    Off,
}

impl E2eVideoMode {
    pub const ALL: [E2eVideoMode; 4] = [Self::On, Self::RetainOnFailure, Self::OnFirstRetry, Self::Off];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::RetainOnFailure => "retain-on-failure",
            Self::OnFirstRetry => "on-first-retry",
            Self::Off => "off",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// Which tests keep a trace page (`trace.md`). The names are the framework's `--trace` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum E2eTraceMode {
    On,
    RetainOnFailure,
    Off,
}

impl E2eTraceMode {
    pub const ALL: [E2eTraceMode; 3] = [Self::On, Self::RetainOnFailure, Self::Off];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::RetainOnFailure => "retain-on-failure",
            Self::Off => "off",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// How a project's suite is run by a runner.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eSettings {
    /// `owner/name` as saved here; none: the project's own repository is tested (`project_repo`).
    pub repo: Option<String>,
    /// The main repository the project's code settings (the GitHub module) connect, which jobs
    /// test while `repo` is empty. With neither, the project has no test jobs.
    #[serde(default)]
    pub project_repo: Option<String>,
    /// The branch, tag or commit a job runs unless it names another.
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// Where the suite's `package.json` is, from the repository root; empty for the root.
    pub directory: String,
    /// Run where the suite's dependencies go; empty: the runner picks it from the lockfile there.
    pub install_command: String,
    /// Extra arguments for `e2e run`.
    pub run_args: String,
    pub video: E2eVideoMode,
    pub trace: E2eTraceMode,
    /// Plain variables for the suite.
    pub env: BTreeMap<String, String>,
    /// Names of the stored secrets; their values leave the server only for a runner that claims a job.
    pub secret_names: Vec<String>,
    pub timeout_minutes: i64,
    /// How many tests made from an exploration one run verifies (TEAM-162, `docs/e2e-jobs.md` →
    /// "Scenarios from an exploration"): each batch is an `e2e run` of its own, whose setups sign in
    /// anew, so that no saved session has to outlive the app's token.
    pub scenario_batch_size: i64,
    /// The address of the app an exploration opens (`docs/e2e-jobs.md` → "Exploring the app");
    /// none: the project has no explorations.
    pub app_url: Option<String>,
    /// The project's named test accounts (TEAM-24, `docs/e2e-jobs.md` → "Without a suite in the
    /// repository"): what team-hub's own suite signs in with, and the sessions an exploration can
    /// start signed in as there.
    pub accounts: Vec<E2eAccount>,
    /// The project's secrets that held a test account's user name or password before accounts had
    /// their own (TEAM-89) and are still there: no account uses them now, and a person removes them
    /// once nothing else reads them (a suite in the repository may, as `process.env.<NAME>`).
    #[serde(default)]
    pub former_account_secrets: Vec<String>,
    /// Whether an exploration or a `scenarios` job may need team-hub's own suite (TEAM-24): the
    /// project has no repository, or nothing shows that the repository tested has an e2e suite
    /// (`jobs::known_suite`). Such a job goes only to a runner that makes a suite of its own.
    #[serde(default)]
    pub may_need_own_suite: bool,
    /// The repository tested (`repo_to_test`: the one saved here, or with an empty field the
    /// project's own) is one no GitHub App installation of the organization reaches in this project
    /// (`App::repository_reachable`, TEAM-96, TEAM-103): a shared runner, or anybody else's, gets
    /// nothing to clone it with, and only people's own runners and the desktop app, which clone it
    /// as a person, can test it. False without a repository to test.
    #[serde(default)]
    pub repo_unreachable: bool,
}

/// A named test account of a project (TEAM-89): its login, plain text that people, the model and
/// the reports may read, and whether a password is set. The password is sealed for this account
/// alone (`settings::account_key`), never shown back and never one of the project's secrets.
/// team-hub's own suite declares it as `credentials.<name>`, read from `E2E_USER_<NAME>_USERNAME`
/// and `E2E_USER_<NAME>_PASSWORD`, which the claim of a job hands its runner, and saves its session
/// in a setup test of that name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eAccount {
    /// Also the name of its session: letters, digits, '.', '_' and '-', starting with a letter or a digit.
    pub name: String,
    /// Empty only for an account kept from before TEAM-89 whose user name secret was gone: it
    /// cannot sign in until a project administrator types one.
    pub login: String,
    pub has_password: bool,
}

/// A test account as a project administrator saves it (`PUT /projects/{key}/settings`, `accounts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eAccountInput {
    pub name: String,
    pub login: String,
    /// A new password; none or empty keeps the stored one.
    pub password: Option<String>,
    /// The name it was stored under before this save, renamed or not: its stored password goes with
    /// it. None for a new account, which takes nothing stored before, even under a name an account had.
    pub previous_name: Option<String>,
}

impl E2eSettings {
    /// The repository a job checks out: the one saved here, else the project's own.
    pub fn repo_to_test(&self) -> Option<&str> {
        self.repo.as_deref().or(self.project_repo.as_deref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eJobState {
    Queued,
    Claimed,
    Running,
    /// The suite ran and its report arrived; its tests may have failed.
    Succeeded,
    /// The suite could not be run: clone, install, no report, timeout, a runner that went quiet.
    Failed,
    Cancelled,
}

impl E2eJobState {
    pub const ALL: [E2eJobState; 6] = [Self::Queued, Self::Claimed, Self::Running, Self::Succeeded, Self::Failed, Self::Cancelled];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Claimed => "claimed",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }

    /// Nothing more happens to the job.
    pub fn ended(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eJob {
    pub id: Id,
    pub project_key: String,
    pub kind: E2eJobKind,
    pub state: E2eJobState,
    pub repo: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The branch the job was asked for, when `ref` is the commit that branch pointed at.
    pub branch: Option<String>,
    /// The commit the runner checked out, once it has said.
    pub commit: Option<String>,
    /// Test files or a `--grep` pattern, as typed.
    pub filter: Option<String>,
    /// What an exploration is to find out, as the person typed it; only for `explore`.
    pub goal: Option<String>,
    /// The address an exploration opens, as the settings had it when it was asked for; only for `explore`.
    pub app_url: Option<String>,
    /// The model an exploration asks of the organization's provider (TEAM-27): the one named when
    /// it was asked for, else, once its runner was handed the organization's key, the one it was
    /// handed. None: the job leaves the model to the suite's own config.
    pub model: Option<String>,
    /// The provider whose key, the organization's, went to the runner with the job; none while
    /// it has not (no key was set, or no runner has claimed the job yet), and none once its runner
    /// said the suite's own model ran instead.
    pub model_provider: Option<String>,
    /// "codex-login": the exploration runs on its requester's own Codex (ChatGPT) sign-in, on their
    /// desktop app, with `model` (TEAM-134); "claude-login": on their own Claude subscription, the
    /// same way (TEAM-157). Nothing of the organization's goes with it and nothing is charged. None:
    /// the organization's model, or the suite's own; also once its runner said the suite's own model
    /// ran instead.
    pub model_source: Option<String>,
    /// The session an exploration starts signed in as (`e2e explore --session`): one the suite's
    /// setup tests save.
    pub session: Option<String>,
    /// The steps an exploration takes at most (TEAM-133, `e2e explore --max-steps`, 1 to 100). Only
    /// an exploration has them; none: e2e's default, 8.
    pub max_steps: Option<i64>,
    /// An exploration's time limit in ms (TEAM-133, `e2e explore --timeout`, 180000 to 7200000). Only
    /// an exploration has one; none: e2e's default, 600000 (10 minutes).
    pub timeout_ms: Option<i64>,
    /// The folder of the suite the run is for, relative to the repository's root ("" for the
    /// root); none: the runner finds the suite on the commit (`docs/e2e-jobs.md` → "Finding the
    /// suites").
    pub suite: Option<String>,
    pub video: String,
    pub trace: String,
    pub requested_by: Id,
    /// The runner the job was sent to by name (`docs/runners.md`), and the name it had then;
    /// none for a job any runner that fits may take.
    pub on_runner: Option<String>,
    pub on_runner_name: Option<String>,
    pub runner_name: Option<String>,
    /// The stored run, once the report has arrived.
    pub run_id: Option<Id>,
    pub error: Option<String>,
    pub cancel_requested: bool,
    /// What the runner is doing: "cloning", "installing", "running" (or "listing", "exploring" or
    /// "verifying"), "uploading".
    pub step: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// The exploration (its run) a `scenarios` job made its tests from.
    pub source_run_id: Option<Id>,
    /// The pull request a `scenarios` job delivered its verified tests in, once it is open.
    pub pull_request_url: Option<String>,
    /// How many times its runner gave the job back (TEAM-156, `POST /jobs/{id}/release`): an
    /// exploration on its requester's own sign-in that reached the sign-in's usage limit. The third
    /// time it fails instead.
    pub released_count: i64,
    /// Why the job waits, as the runner that last gave it back said; none once a runner claims it again.
    pub waiting_reason: Option<String>,
    /// Until when it waits (RFC 3339), when that runner said; none once a runner claims it again.
    pub waiting_until: Option<String>,
}

/// What a job does: run the suite, only list its tests, explore the app toward a goal with
/// `e2e explore`, verify the tests made from an exploration before they go to the repository
/// as a pull request (`scenarios`, TEAM-30), or run a scenario composed in team-hub of the steps of
/// the project's library in team-hub's own suite (`scenario-run`, TEAM-84) (`docs/e2e-jobs.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eJobKind {
    #[default]
    Run,
    List,
    Explore,
    Scenarios,
    /// Spelled as runners announce it (`kinds` of the claim) and as it is stored.
    #[serde(rename = "scenario-run")]
    ScenarioRun,
}

impl E2eJobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::List => "list",
            Self::Explore => "explore",
            Self::Scenarios => "scenarios",
            Self::ScenarioRun => "scenario-run",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "run" => Some(Self::Run),
            "list" => Some(Self::List),
            "explore" => Some(Self::Explore),
            "scenarios" => Some(Self::Scenarios),
            "scenario-run" => Some(Self::ScenarioRun),
            _ => None,
        }
    }

    /// Its runner is handed the organization's model (TEAM-27): the job's tests or exploration
    /// take agent steps.
    pub fn takes_model(self) -> bool {
        matches!(self, Self::Explore | Self::Scenarios | Self::ScenarioRun)
    }
}

// ---------- scenarios: e2e tests made from an exploration (TEAM-30) ----------

/// What a test made from an exploration checks: that a step which worked still does
/// (`regression`), or that a finding's defect is there (`repro`, tagged `bugbash`: it fails until
/// the defect is fixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eScenarioKind {
    Regression,
    Repro,
}

impl E2eScenarioKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regression => "regression",
            Self::Repro => "repro",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "regression" => Some(Self::Regression),
            "repro" => Some(Self::Repro),
            _ => None,
        }
    }
}

/// How the verification on a runner went for one test: not yet known, verified (a regression test
/// passed, a repro test failed by an assertion), left out of the pull request (`reason` says why), or
/// inconclusive: the run lost its signed-in session, and the test is to be verified again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eScenarioVerdict {
    Pending,
    Verified,
    Rejected,
    /// The run lost its signed-in session (TEAM-162): a problem of the run and not of the test, which
    /// is to be verified again. Not in the pull request either.
    Inconclusive,
}

impl E2eScenarioVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Verified => "verified",
            Self::Rejected => "rejected",
            Self::Inconclusive => "inconclusive",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "verified" => Some(Self::Verified),
            "rejected" => Some(Self::Rejected),
            "inconclusive" => Some(Self::Inconclusive),
            _ => None,
        }
    }
}

/// The steps and findings of an exploration a person picked to become tests
/// (`POST /runs/{id}/scenarios`, and its `/preview`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eScenarioRequest {
    /// The `index` of each step (one that passed) to make a regression test of.
    pub steps: Vec<i64>,
    /// The key of each finding (`E2eFindingIssue.finding`) to make a repro test of.
    pub findings: Vec<String>,
    /// The folder of the suite the files go into, relative to the suite's own; the default folder
    /// (`E2eRunScenarios.defaultFolder`) when left out.
    #[ts(optional)]
    pub folder: Option<String>,
    /// The runner that verifies them; any runner that fits when left out. Not taken by the preview.
    #[serde(rename = "onRunner")]
    #[ts(optional)]
    pub on_runner: Option<String>,
    /// Whose model the tests' agent steps run on (TEAM-163): "claude-login", the requester's own Claude
    /// subscription, on their desktop app named by `onRunner`; "org", or nothing, the organization's key.
    /// Not taken by the preview.
    #[serde(rename = "modelSource")]
    #[ts(optional)]
    pub model_source: Option<String>,
    /// The Claude model of tests verified on the requester's subscription; its default when left out.
    #[ts(optional)]
    pub model: Option<String>,
}

/// A file of tests as team-hub wrote it, its path relative to the suite's folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eScenarioFile {
    pub path: String,
    pub content: String,
}

/// One test made from an exploration, and how its verification went.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eScenarioTest {
    pub kind: E2eScenarioKind,
    /// The step of a regression test (its `index`).
    pub step: Option<i64>,
    /// The finding of a repro test (its key).
    pub finding: Option<String>,
    /// Its file, relative to the suite's folder.
    pub file: String,
    pub title: String,
    pub verdict: E2eScenarioVerdict,
    /// Why it was left out of the pull request.
    pub reason: Option<String>,
}

/// The tests a choice of steps and findings becomes, before anything is started.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eScenarioPreview {
    pub folder: String,
    pub files: Vec<E2eScenarioFile>,
    pub tests: Vec<E2eScenarioTest>,
}

/// A `scenarios` job of an exploration: its tests, their verdicts, and the pull request.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eScenarioJob {
    pub job: E2eJob,
    pub folder: String,
    pub tests: Vec<E2eScenarioTest>,
    /// `opening`, `opened`, `failed`, or `none` (no test was verified); none while the job runs.
    pub pull_request_state: Option<String>,
    pub pull_request_url: Option<String>,
    pub pull_request_number: Option<i64>,
    /// Why no pull request was opened.
    pub pull_request_error: Option<String>,
    /// Whether it failed and can be opened again (`POST /jobs/{id}/scenarios/pull-request`): not
    /// when the attempt that failed may have opened it after all.
    pub pull_request_retry: bool,
    /// The branch it was opened from.
    pub pull_request_branch: Option<String>,
}

/// What an exploration's report shows about its scenarios (`GET /runs/{id}/scenarios`).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eRunScenarios {
    /// The folder of the suite holding most of the project's tests, where the files go unless
    /// another is picked.
    pub default_folder: String,
    /// The project has a repository the tests can go to as a pull request; without one, none are made.
    pub has_repository: bool,
    /// Newest first.
    pub jobs: Vec<E2eScenarioJob>,
}

// ---------- branches and the tests found on them ----------

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eBranch {
    pub name: String,
    /// The commit the branch points at.
    pub sha: String,
}

/// The branches of the project's repository, as GitHub lists them.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eBranches {
    /// False when they cannot be listed (no repository, or none the GitHub App reaches): the ref is typed.
    pub available: bool,
    pub reason: Option<String>,
    pub default_branch: Option<String>,
    /// The default branch first, then the others by name.
    pub branches: Vec<E2eBranch>,
    /// More branches than are listed exist.
    pub truncated: bool,
}

/// One test `e2e list` found, whatever targets and agents it runs on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eCatalogTest {
    /// The folder of the suite the test is in, relative to the repository's root ("" for the
    /// root); none in a list from a runner that did not find suites itself. `file` is relative
    /// to it.
    #[serde(default)]
    pub suite: Option<String>,
    pub file: String,
    /// The describe blocks and the test's own title, joined as reports join them.
    pub title: String,
    pub line: Option<i64>,
    pub tags: Vec<String>,
    /// A setup that produces a session for other tests.
    pub setup: bool,
    pub targets: Vec<String>,
    /// Why the test is skipped on every target, when it is.
    pub skipped: Option<String>,
    /// How it ended the last time a report named it, on any branch.
    #[serde(default)]
    pub status: Option<E2eStatus>,
}

/// The tests found in one commit of the suite.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eCatalog {
    pub git_ref: String,
    pub commit: String,
    pub listed_at: String,
    /// The suites the tests are in, in order; empty for a list without suites.
    pub suites: Vec<String>,
    pub tests: Vec<E2eCatalogTest>,
}

/// A folder a runner found a suite in, on some branch of the project's repository: what the
/// settings' folder can be picked from.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eSuiteFolder {
    /// Relative to the repository's root, never "" (an empty folder is the whole repository).
    pub dir: String,
    /// The branch or ref of the latest list it was in, and when that list was made.
    pub git_ref: String,
    pub listed_at: String,
}

/// The folders runners found suites in, by folder.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eSuiteFolders {
    pub folders: Vec<E2eSuiteFolder>,
}

/// The answer to asking for a commit's tests: the catalog when it is known, otherwise the job
/// that is finding them.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eCatalogState {
    pub catalog: Option<E2eCatalog>,
    pub job: Option<E2eJob>,
    /// A connected runner can list tests for this project.
    pub runner_ready: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLogLine {
    pub seq: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eJobDetail {
    pub job: E2eJob,
    /// The lines after `after`; every line still kept when the request names none.
    pub log: Vec<E2eLogLine>,
    /// Earlier lines of the job were dropped: only the newest are kept.
    pub log_truncated: bool,
}

// ---------- the session of one test result ----------

/// An error as the report tells it: the code, the message, and what an assertion expected and saw.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionError {
    pub code: Option<String>,
    pub message: String,
    pub locator: Option<String>,
    pub expected: Option<String>,
    pub observed: Option<String>,
    pub file: Option<String>,
    pub line: Option<i64>,
}

/// Something a step did or saw: an engine action, a navigation of the app, a poll of an assertion.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionEvent {
    /// `engine` (an action), `navigation` (where the app went) or `poll` (what an assertion read).
    pub kind: String,
    pub detail: String,
    pub failed: bool,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionStep {
    pub index: i64,
    /// `locator.tap`, `expect.toHaveText`, `agent.act`, …
    pub api: String,
    pub label: String,
    /// `passed`, `failed` or `cancelled`.
    pub status: String,
    pub started_at: Option<String>,
    pub duration_ms: i64,
    pub file: Option<String>,
    pub line: Option<i64>,
    /// The hook the step ran in (`beforeEach`, `afterEach`); none for a step of the test body.
    pub phase: Option<String>,
    pub error: Option<E2eSessionError>,
    /// What an agent step said about what it did or judged.
    pub explanation: Option<String>,
    pub events: Vec<E2eSessionEvent>,
    /// Events the report had beyond the ones kept.
    pub more_events: i64,
    /// Where the app was after the step.
    pub location: Option<String>,
    /// How the screen differs from the step before's, first lines.
    pub changes: Vec<String>,
    pub more_changes: i64,
    /// Ids (the report's) of the artifacts the step produced, such as a screenshot.
    pub artifacts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionLogLine {
    /// `error`, `warn`, `info`, `log`, `debug`.
    pub level: String,
    pub text: String,
    pub at: Option<String>,
    /// The index of the step that was running; none before the first step.
    pub step: Option<i64>,
}

/// A file the report names for an attempt.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionArtifact {
    /// The report's id of the artifact; steps and the failure refer to it.
    #[serde(rename = "ref")]
    pub report_id: String,
    /// The report's kind: `video`, `screenshot`, `log` or `download`.
    pub kind: String,
    /// As the report names it; none for a recording a hosted service keeps (see `url`).
    pub path: Option<String>,
    pub url: Option<String>,
    /// When a recording began: a step is at `step.startedAt − startedAt` in it.
    pub started_at: Option<String>,
    /// The uploaded file (`GET /artifacts/{id}`), once the runner has sent it.
    #[serde(skip_deserializing)]
    pub artifact_id: Option<Id>,
    #[serde(skip_deserializing)]
    pub size: Option<i64>,
    /// The runner sent the file, a recording, but it was removed once it was older than the
    /// period recordings of test runs are kept (TEAM-63).
    #[serde(skip_deserializing)]
    pub removed: bool,
}

/// What the runner saw when the failure landed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionFailure {
    pub url: Option<String>,
    /// The report's ids of the screenshot and of the screen's text, both among the attempt's artifacts.
    pub screenshot: Option<String>,
    pub screen: Option<String>,
    pub nodes: Option<i64>,
    /// Screen lines of the nodes closest to what a failed locator asked for.
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct E2eSessionAttempt {
    pub index: i64,
    /// `passed`, `failed`, `timed-out`, `interrupted`, `skipped`.
    pub status: String,
    pub started_at: Option<String>,
    pub duration_ms: i64,
    pub error: Option<E2eSessionError>,
    /// What else failed, such as a teardown after the test's own failure.
    pub also_failed: Vec<E2eSessionError>,
    pub steps: Vec<E2eSessionStep>,
    /// Steps the report had beyond the ones kept.
    pub more_steps: i64,
    pub app_log: Vec<E2eSessionLogLine>,
    pub more_app_log: i64,
    pub failure: Option<E2eSessionFailure>,
    pub artifacts: Vec<E2eSessionArtifact>,
    /// What the engine said it ran on, such as `browser`.
    pub environment: BTreeMap<String, String>,
}

/// One test result with everything its report said happened, for the session view.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eSession {
    pub run: E2eRun,
    pub result: E2eRunResult,
    pub tags: Vec<String>,
    /// Empty for a result whose report carried no steps: JUnit, or a test that never started.
    pub attempts: Vec<E2eSessionAttempt>,
    /// The uploaded `trace.md` of the test, when the runner has sent one.
    pub trace_artifact_id: Option<Id>,
    /// The job that produced the run, when one did, and whether it is still at work (so a
    /// missing file may yet arrive).
    pub job_id: Option<Id>,
    pub job_active: bool,
    pub can_edit: bool,
    /// The issue type "Create bug" uses, when the project has one called Bug.
    pub bug_type_id: Option<Id>,
    /// The address of this instance and the organization of the project, for the links of an
    /// issue filed from the result (`E2eProjectTests::base_url`, `org_id`).
    pub base_url: String,
    pub org_id: Id,
}

// ---------- the step library (TEAM-84) ----------

/// What a step of the library is: an instruction the agent carries out (`act`), the project's
/// one built-in login step (`sign_in`), which signs in as an account a scenario names, or its one
/// built-in upload step (`upload`, TEAM-89), which uploads the test file a scenario names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eLibraryStepKind {
    Act,
    SignIn,
    Upload,
}

impl E2eLibraryStepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Act => "act",
            Self::SignIn => "sign_in",
            Self::Upload => "upload",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "act" => Some(Self::Act),
            "sign_in" => Some(Self::SignIn),
            "upload" => Some(Self::Upload),
            _ => None,
        }
    }

    /// A step every project has, made by team-hub: its text may change, it is never deleted.
    pub fn built_in(self) -> bool {
        matches!(self, Self::SignIn | Self::Upload)
    }
}

/// A step of a project's library, in its latest version. Its text never holds a secret's value:
/// a secret is named as `{{NAME}}`.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryStep {
    pub id: Id,
    pub kind: E2eLibraryStepKind,
    pub title: String,
    pub instruction: String,
    pub version: i64,
    /// The exploration (its run) and the index of its step this one was first saved from.
    pub source_run_id: Option<Id>,
    pub source_step_index: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
    /// Who saved the latest version; none for the built-in login step as it came.
    pub updated_by: Option<String>,
    /// How many scenarios of the library use it: a change to it changes each of them, and it is
    /// not deleted while any does.
    pub used_in: i64,
    /// When its last use, in a scenario's run or an exploration, failed: the path may no longer
    /// work (`stale.rs`). None once a later use passed, or before any failed.
    pub stale_at: Option<String>,
    /// The run of that failed use, while it is kept.
    pub stale_run_id: Option<Id>,
}

/// A project's library (`GET /projects/{key}/library/steps`): its steps, oldest first, the names
/// of the project's secrets (a step names them as `{{NAME}}`), and whether the viewer may change it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibrary {
    pub steps: Vec<E2eLibraryStep>,
    pub secret_names: Vec<String>,
    pub can_edit: bool,
}

/// A step's text as a person writes it (`POST /projects/{key}/library/steps`, `PUT /library/steps/{id}`).
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryStepInput {
    pub title: String,
    pub instruction: String,
    /// For a change (`PUT`): the version of the step the text was written over. A change over a
    /// version that is no longer the latest is refused (409), so that a change made meanwhile is
    /// never lost unseen; left out, the text is saved over whatever version is the latest.
    #[serde(default)]
    #[ts(optional)]
    pub version: Option<i64>,
}

/// What saving a step's text changed in it, or what it should know of the secrets it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eLibraryNoticeKind {
    /// A secret the report showed as `<secret:NAME>` is now named `{{NAME}}`.
    SecretMarker,
    /// The value of the project's secret NAME was in the text, and is now `{{NAME}}`.
    SecretValue,
    /// `{{NAME}}` names no secret of the project: a run of a scenario with it is refused.
    UnknownSecret,
    /// The text signs in (the password of account NAME, as e2e redacts it or as it was typed, or
    /// the words of a login): the login step does that.
    SignIn,
}

/// One notice of a save, by name only: never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryNotice {
    pub kind: E2eLibraryNoticeKind,
    pub name: String,
    /// The step of the exploration it is about, when steps of one were saved.
    pub step_index: Option<i64>,
}

/// A step as it was saved, and the notices of that save.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibrarySaved {
    pub step: E2eLibraryStep,
    pub notices: Vec<E2eLibraryNotice>,
}

/// One version of a library step (`GET /library/steps/{id}/revisions`), newest first.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryRevision {
    pub version: i64,
    pub kind: E2eLibraryStepKind,
    pub title: String,
    pub instruction: String,
    pub author: Option<String>,
    pub created_at: String,
}

/// A text to look for in the library before it is saved (`POST /projects/{key}/library/steps/similar`).
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryCandidate {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub instruction: String,
}

/// A step of the library like a candidate, and how alike they are, from 0 to 1.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryMatch {
    pub step_id: Id,
    /// The step's version as it was found: a merge into it sends it back (`targetVersion`).
    pub version: i64,
    pub title: String,
    pub instruction: String,
    pub score: f64,
}

/// A candidate before another in the same request (its `index` there, from 0) that is alike, and how
/// alike they are, from 0 to 1: saved, the two would be near duplicates of each other.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryAlike {
    pub index: i64,
    pub score: f64,
}

/// What the library holds like one candidate: up to three steps, most alike first, and the login
/// step when the candidate signs in; and up to three of the candidates before it in the same
/// request that are alike, most alike first.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibrarySimilar {
    pub matches: Vec<E2eLibraryMatch>,
    pub sign_in: Option<E2eLibraryMatch>,
    pub alike_in_request: Vec<E2eLibraryAlike>,
}

/// What becomes of a step of an exploration saved to the library: nothing new, for a step the
/// library has already (`existing`); a new version of a step of the library with the text given
/// (`merge`); or a step of its own (`new`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eLibraryDecision {
    Existing,
    Merge,
    New,
}

/// One step of an exploration to save (`POST /runs/{id}/library-steps`). `title` and `instruction`
/// are the merged text of `merge` (both needed), and may change the step's own text for `new`.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryStepChoice {
    pub step_index: i64,
    pub decision: E2eLibraryDecision,
    #[serde(default)]
    #[ts(optional)]
    pub target_step_id: Option<Id>,
    #[serde(default)]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub instruction: Option<String>,
    /// For a merge: the version of the step merged into that the text was written over (its
    /// `E2eLibraryMatch::version`). Once it is no longer the latest, the save is refused (409);
    /// left out, the text goes over whatever version is the latest.
    #[serde(default)]
    #[ts(optional)]
    pub target_version: Option<i64>,
}

/// The step of the library a step of the exploration went to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryStepSaved {
    pub step_index: i64,
    pub decision: E2eLibraryDecision,
    pub step_id: Id,
}

/// What saving steps of an exploration did, all of it or nothing.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryFromRun {
    pub saved: Vec<E2eLibraryStepSaved>,
    pub notices: Vec<E2eLibraryNotice>,
}

// ---------- scenarios composed of the library's steps (TEAM-84) ----------

/// A step of a scenario: a step of the library in its latest version, at `position` (from 1), for
/// the login step the test account it signs in as, and for the upload step the project's test file
/// it uploads (its id and name).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioStep {
    pub position: i64,
    pub step_id: Id,
    pub kind: E2eLibraryStepKind,
    pub title: String,
    pub instruction: String,
    pub version: i64,
    pub account: Option<String>,
    pub test_file_id: Option<Id>,
    pub test_file: Option<String>,
}

/// How a scenario's latest run went, as its list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioLastRun {
    pub job_id: Id,
    pub state: E2eJobState,
    pub created_at: String,
}

/// A scenario of a project's library, with its steps in order, and its expected result (TEAM-89):
/// the project's test file the file its run downloads is compared with (its id and name), and the
/// step that downloads it (`None`: the last step).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenario {
    pub id: Id,
    pub name: String,
    pub description: String,
    pub steps: Vec<E2eLibraryScenarioStep>,
    pub expected_file_id: Option<Id>,
    pub expected_file: Option<String>,
    pub download_position: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
    pub updated_by: Option<String>,
    pub last_run: Option<E2eLibraryScenarioLastRun>,
}

/// The scenarios of a project's library (`GET /projects/{key}/library/scenarios`), newest first,
/// with what composing one needs: the names of the project's test accounts, secrets and test files,
/// whether it has an app to run them on, and whether the viewer may change them.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarios {
    pub scenarios: Vec<E2eLibraryScenario>,
    pub accounts: Vec<String>,
    pub secret_names: Vec<String>,
    /// The project's test files an upload step can upload (TEAM-89), by name.
    pub test_files: Vec<E2eTestFileChoice>,
    pub has_app_url: bool,
    pub can_edit: bool,
}

/// A step of a scenario as it is saved: a step of the library, the test account of a login step,
/// and the test file of an upload step.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioStepInput {
    pub step_id: Id,
    #[serde(default)]
    #[ts(optional)]
    pub account: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub test_file_id: Option<Id>,
}

/// A scenario as it is saved (`POST /projects/{key}/library/scenarios`, `PUT /library/scenarios/{id}`):
/// its name, description and every step, in order, and its expected result (TEAM-89): one of the
/// project's test files, and the step that downloads the result (from 1; none: the last step), which
/// counts only with an expected file.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioInput {
    pub name: String,
    #[serde(default)]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default)]
    pub steps: Vec<E2eLibraryScenarioStepInput>,
    #[serde(default)]
    #[ts(optional)]
    pub expected_file_id: Option<Id>,
    #[serde(default)]
    #[ts(optional)]
    pub download_position: Option<i64>,
}

/// The test a scenario becomes as it is saved (`GET /library/scenarios/{id}/code`): its code and
/// the secrets its steps name, or, when it cannot run, why not (`problem`, the text a run's start
/// would be refused with). Never a secret's value.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioCode {
    pub code: Option<String>,
    pub secret_names: Vec<String>,
    pub problem: Option<String>,
}

/// A run of a scenario to start (`POST /library/scenarios/{id}/runs`): on the runner named, or on
/// any runner that runs scenarios.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioRunInput {
    #[serde(default)]
    #[ts(optional)]
    pub runner: Option<String>,
}

/// The job a scenario's run was queued as.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioStarted {
    pub job_id: Id,
}

/// How a step of a scenario's run went (`library_test::StepStatus`): `not_run` also for every step
/// of a run that ended without a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum E2eLibraryRunStepStatus {
    Passed,
    Failed,
    Blocked,
    TimedOut,
    Cancelled,
    NotRun,
}

impl E2eLibraryRunStepStatus {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "blocked" => Some(Self::Blocked),
            "timed-out" => Some(Self::TimedOut),
            "cancelled" => Some(Self::Cancelled),
            "not-run" => Some(Self::NotRun),
            _ => None,
        }
    }
}

/// A step of a scenario's run: the library step and version it ran as, its title, account and test
/// file then, and how it went; `status` none while the run has not reported.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryRunStep {
    pub position: i64,
    pub step_id: Option<Id>,
    pub step_version: i64,
    pub title: String,
    pub account: Option<String>,
    pub test_file: Option<String>,
    pub status: Option<E2eLibraryRunStepStatus>,
    pub started_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub error_code: Option<String>,
    pub error: Option<String>,
}

/// How the file a scenario's run downloaded compares with the scenario's expected file (TEAM-89).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum E2eResultCheckOutcome {
    Matches,
    Differs,
    /// No file was downloaded, or none reached team-hub, or the run ended without a report.
    Missing,
    /// A file cannot be read as its type says, is past a limit, or the expected file was deleted.
    Unreadable,
}

impl E2eResultCheckOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Matches => "matches",
            Self::Differs => "differs",
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "matches" => Some(Self::Matches),
            "differs" => Some(Self::Differs),
            "missing" => Some(Self::Missing),
            "unreadable" => Some(Self::Unreadable),
            _ => None,
        }
    }
}

/// The check of a scenario's run against the expected file it started with (TEAM-89): `outcome`
/// none until the job has ended and the files are compared; `differences` what differs, or why
/// nothing was compared (texts of the server); the expected file by its name then and its id while
/// the project has it; the artifact compared; and the step that downloads the result.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryResultCheck {
    pub outcome: Option<E2eResultCheckOutcome>,
    pub differences: Vec<String>,
    pub expected_name: String,
    pub expected_file_id: Option<Id>,
    pub download_artifact_id: Option<Id>,
    pub download_position: i64,
}

/// A run of a scenario (`GET /library/scenarios/{id}/runs`, newest first): its job, the run its
/// report became and the result of the scenario's test in it (for the links to the report and the
/// player), each step, and for a scenario with an expected result, its check (TEAM-89).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eLibraryScenarioRun {
    pub job_id: Id,
    pub state: E2eJobState,
    pub error: Option<String>,
    pub requested_by: Option<String>,
    pub on_runner_name: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub run_id: Option<Id>,
    pub result_id: Option<Id>,
    pub steps: Vec<E2eLibraryRunStep>,
    pub result_check: Option<E2eLibraryResultCheck>,
}

// ---------- test files (TEAM-89) ----------

/// A file of a project's tests (`GET /projects/{key}/test-files`): what an upload step of a scenario
/// uploads on the runner, as `fixtures/<name>` of the suite. `used_by` counts the scenario steps that
/// upload it, `expected_by` the scenarios that expect it as their result (TEAM-89): a file in use is
/// not deleted.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eTestFile {
    pub id: Id,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub sha256: String,
    pub uploaded_by: Option<String>,
    pub created_at: String,
    pub used_by: i64,
    pub expected_by: i64,
}

/// The test files of a project, by name, with the largest file one may be and whether the viewer
/// may upload and delete them.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eTestFiles {
    pub files: Vec<E2eTestFile>,
    pub max_bytes: i64,
    pub can_edit: bool,
}

/// A test file as the composer of a scenario picks it for an upload step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eTestFileChoice {
    pub id: Id,
    pub name: String,
}

/// How a storage node is doing, as the operator reads it (`storage_nodes.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum E2eStorageNodeStatus {
    /// It worked the last time it was used or checked.
    Ok,
    /// Never used nor checked yet.
    Unchecked,
    /// The last use or check failed; `lastError` says why, and it is tried again after `retryAfter`.
    Failing,
    /// It showed another host key than the one confirmed (`hostKeySeen`): nothing is sent to it
    /// until the operator confirms one again.
    HostKeyChanged,
    /// Switched off: it takes no new recordings, and those on it are still served and removed.
    Disabled,
}

/// A storage node for the instance's operator: where it is, the public key to put into the node
/// user's `authorized_keys` (the private one is never sent), how it is doing, and what it holds.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eStorageNode {
    pub id: Id,
    pub name: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub root_path: String,
    pub host_key_sha256: String,
    pub reserve_bytes: i64,
    pub enabled: bool,
    pub public_key: String,
    pub status: E2eStorageNodeStatus,
    pub last_ok_at: Option<String>,
    pub last_error: Option<String>,
    pub retry_after: Option<String>,
    pub host_key_seen: Option<String>,
    pub created_at: String,
    /// The recordings on it, and their bytes.
    pub files: i64,
    pub bytes: i64,
    /// Recordings still under the data directory that are to move to it.
    pub pending_moves: i64,
    /// Files whose rows are gone, still to be removed from it.
    pub pending_removals: i64,
    pub is_default: bool,
}

/// Where one organization's recordings go: with `ownChoice` false, the instance's default;
/// otherwise `nodeId`, none for the server's data directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eOrgStorageNode {
    pub org_id: Id,
    pub name: String,
    pub own_choice: bool,
    pub node_id: Option<Id>,
}

/// Every storage node, the instance's default (none: the data directory) and each organization's choice.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eStorageNodes {
    pub nodes: Vec<E2eStorageNode>,
    pub default_node_id: Option<Id>,
    pub organizations: Vec<E2eOrgStorageNode>,
}

/// The host key a server showed, for the operator to confirm before a node is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eStorageNodeProbe {
    pub host_key_sha256: String,
}

/// What a check of a node found: whether a file could be written there and removed, why not, and
/// what is free on it when its SFTP server says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eStorageNodeCheck {
    pub ok: bool,
    pub error: Option<String>,
    pub free_bytes: Option<i64>,
}

/// What one file of a test run, and the files of one run together, may take wherever a project sets
/// nothing of its own: the instance's defaults, which its operator sets (`limits.rs`). 200 MB and
/// 2 GB until then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eStorageDefaults {
    pub max_file_bytes: i64,
    pub max_run_bytes: i64,
}

/// What a runner is handed with a job (`artifactLimits`): the most one file of the run, and all its
/// files together, may take in the job's project, so that it leaves out what the server would refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eArtifactLimits {
    pub max_file_bytes: i64,
    pub max_run_bytes: i64,
}

/// One project as the instance's operator and its organization's owners see its storage: its key and
/// name, what its files (test run files and test files) take, and its own limits. `None`: none of
/// its own, so its organization's quota alone, and the instance's defaults per file and per run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eProjectStorage {
    pub key: String,
    pub name: String,
    pub used_bytes: i64,
    pub quota_bytes: Option<i64>,
    pub max_file_bytes: Option<i64>,
    pub max_run_bytes: Option<i64>,
}

/// The projects of one organization with their storage, by key, and the instance's defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct E2eProjectsStorage {
    pub defaults: E2eStorageDefaults,
    pub projects: Vec<E2eProjectStorage>,
}
