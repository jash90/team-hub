//! The team-hub server, as the person whose API token this is. Every call blocks, so callers
//! give it a thread (`tokio::task::spawn_blocking`); nothing here runs on the Rayon pool.

use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hub_core::{Bootstrap, Comment, Dashboard, Issue, IssuePatch, IssueRow, NewIssue, Notification, Project, SearchResult, Worklog};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::Agent;

use crate::error::{CoreError, CoreResult};
use crate::jobs::{ClaimedJob, JobPatch, TestJob};
use crate::protocol::HubTool;
use crate::runs::{AgentRun, AgentRunDetail, ClaimedRun, NewRun, RunChanges, RunEventKind, RunKind, RunPatch, RunProposal};
use crate::secrets::Secret;

const TIMEOUT: Duration = Duration::from_secs(30);
/// A recording can be 200 MB; it gets longer than a request does.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The slowest upload a file is given time for (256 KB/s): a file larger than the instance's default
/// limit, which the operator may allow, gets longer than `UPLOAD_TIMEOUT` in proportion.
const SLOWEST_UPLOAD_BYTES_PER_SECOND: u64 = 256 * 1024;

/// How long the upload of a file of `size` bytes may take: `UPLOAD_TIMEOUT`, or more for a file too
/// large to arrive within it at the slowest rate it is given time for.
pub fn upload_timeout(size: u64) -> Duration {
    UPLOAD_TIMEOUT.max(Duration::from_secs(size / SLOWEST_UPLOAD_BYTES_PER_SECOND))
}
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const AGENTS: &str = "/api/m/agents";
const E2E: &str = "/api/m/e2e";
const MCP_PROTOCOL: &str = "2025-06-18";
/// How the app names itself to the server: `team-hub-desktop/` and [`crate::VERSION`] (a literal
/// is needed here, and `crate::VERSION` is the same `CARGO_PKG_VERSION`).
pub const USER_AGENT: &str = concat!("team-hub-desktop/", env!("CARGO_PKG_VERSION"));

/// A repository connected to a project on the server, and the branch new work there starts from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRepository {
    /// `owner/name`.
    pub full_name: String,
    pub default_branch: String,
    /// The code host's web address it is cloned from, when the server knows one (a GitHub
    /// Enterprise Server's); none from GitHub itself and from servers older than this field.
    #[serde(default)]
    pub git_base: Option<String>,
}

/// A change announced on `GET /api/stream`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveEvent {
    #[serde(default)]
    pub id: i64,
    pub kind: String,
    #[serde(default)]
    pub actor_id: Option<i64>,
    #[serde(default)]
    pub payload: Value,
}

/// Who a runner that signs in with a credential of its own is, as `GET /api/runner` says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedRunner {
    /// The id it goes by in every claim and heartbeat; the server takes no other from it.
    pub id: String,
    /// Whether it takes agent runs beside test jobs.
    pub agent_runs: bool,
    pub organization: RunnerOrganization,
}

/// The one organization a runner's credential is for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunnerOrganization {
    pub name: String,
}

/// What the runner says about itself on every heartbeat and claim.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerIdentity {
    pub id: String,
    pub name: String,
    pub kinds: Vec<RunKind>,
    /// The projects it works for; none: every project the person can edit.
    pub projects: Option<Vec<String>>,
    pub version: String,
    /// False for a runner nobody sits at: its pushes and pull requests are decided on the web.
    pub interactive: bool,
    /// True: it takes only work that was sent to it by name (docs/runners.md).
    pub pinned_only: bool,
    /// True: the team's runner, which works with each person's own keys.
    pub shared: bool,
    /// The engines it has a helper for (docs/agent-runs.md): the server offers it only runs for
    /// one of them, with one of the providers it names there (TEAM-36), or with the engine's own
    /// (Claude Code with Anthropic, Codex with OpenAI) when it names none.
    pub engines: Vec<AnnouncedEngine>,
    /// The desktop app holds its person's Codex (ChatGPT) sign-in: it explores on it when an
    /// exploration asks for that (TEAM-134). Never a runner nobody sits at, nor the team's. False
    /// while the sign-in is at its usage limit (TEAM-156).
    pub codex_sign_in: bool,
    /// Until when the desktop app's Codex sign-in is at its usage limit (RFC 3339, TEAM-156).
    pub codex_limited_until: Option<String>,
    /// The desktop app's Claude Code login is its person's Claude subscription, not an API key, and
    /// not at its usage limit: it explores on it when an exploration asks for that (TEAM-157). Never
    /// a runner nobody sits at, nor the team's.
    pub claude_sign_in: bool,
}

/// An engine as a runner announces it: its id alone, which a server reads as the engine with its
/// own provider, or with the providers it can key there. A server from before providers knows
/// engines only by id, and one from before engines reads neither.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AnnouncedEngine {
    Id(String),
    WithProviders { id: String, providers: Vec<String> },
}

impl AnnouncedEngine {
    pub fn with_providers(id: impl Into<String>, providers: &[&str]) -> Self {
        Self::WithProviders { id: id.into(), providers: providers.iter().map(|provider| (*provider).to_string()).collect() }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) | Self::WithProviders { id, .. } => id,
        }
    }
}

impl RunnerIdentity {
    /// The heartbeat's body. What the desktop app sends stays as it always was, with its engines
    /// added; `interactive` is said only when it is false, and `projects` is left out when there
    /// is no list.
    fn announcement(&self) -> Value {
        let mut body = json!({ "runnerId": self.id, "name": self.name, "kinds": self.kinds, "version": self.version, "engines": self.engines });

        if let Some(projects) = &self.projects {
            body["projects"] = json!(projects);
        }

        if !self.interactive {
            body["interactive"] = json!(false);
        }

        if self.pinned_only {
            body["pinnedOnly"] = json!(true);
        }

        if self.shared {
            body["shared"] = json!(true);
        }

        body
    }

    /// What a claim for a test job carries: every claim also says the runner is there.
    fn job_claim(&self) -> Value {
        let mut body = json!({
            "runnerId": self.id, "runnerName": self.name, "interactive": self.interactive, "version": self.version, "pinnedOnly": self.pinned_only,
            "shared": self.shared,
            // It also lists a branch's tests (`e2e list`), and finds the suites on the commit
            // itself ("suites", docs/e2e-jobs.md → "Finding the suites"). A server hands list jobs
            // and runs of one suite only to a runner that says so: an older one would take a list
            // job for a run of the whole suite, or run the suite of the project's settings. It
            // explores an app toward a goal too (`e2e explore`, docs/e2e-jobs.md → "Exploring the
            // app"), which an older runner would take for a run of the suite; and it builds the
            // organization's model it is handed for an exploration and starts signed in as the job's
            // session ("org-model", TEAM-27), which an older runner drops. And it verifies the tests
            // made from an exploration ("scenarios", TEAM-30, docs/e2e-jobs.md → "Scenarios from an
            // exploration"), which an older runner would take for a run of the suite. And where the
            // repository has no e2e suite, or there is no repository, it explores and verifies in a
            // suite of its own made from team-hub's scaffold ("own-suite", TEAM-24, docs/e2e-jobs.md →
            // "Without a suite in the repository"), which an older runner fails for want of a suite.
            // And it runs a scenario composed in team-hub in that suite ("scenario-run", TEAM-84,
            // docs/e2e-jobs.md → "Running a scenario"), which an older runner would take for a run of
            // the suite. And it downloads the test files a scenario's upload steps use into that suite
            // ("scenario-files", TEAM-89, docs/e2e-jobs.md → "Test files"), which an older runner
            // would leave out, so that its upload steps find nothing to upload. And it hands an
            // exploration's agent what team-hub knows from earlier runs of the project, in the
            // instructions of the config it writes ("explore-brief", TEAM-29, docs/e2e-jobs.md → "What
            // the next exploration starts with"), which an older runner drops. And it passes the steps
            // and the time limit an exploration names to `e2e explore --max-steps` and `--timeout`
            // ("explore-budgets", TEAM-133, docs/e2e-jobs.md → "Exploring the app"), which an older
            // runner drops, exploring 8 steps and 10 minutes.
            "kinds": [
                "run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "scenario-files", "explore-brief",
                "explore-budgets",
            ],
        });

        // And, on a person's own desktop app and only while it holds their Codex (ChatGPT) sign-in, it
        // explores on that sign-in ("explore-codex-login", TEAM-134, docs/e2e-jobs.md → "The model and
        // its key"): the server sends such an exploration only to a runner that says so.
        if self.codex_sign_in && self.interactive && !self.shared {
            body["kinds"].as_array_mut().expect("kinds is a list").push(json!("explore-codex-login"));
        }

        // While that sign-in is at its usage limit it names no "explore-codex-login", and says until
        // when (`codexLimitedUntil`, TEAM-156): the server shows it beside the explorations that wait.
        // A claim without it says there is no limit (any more).
        if let Some(until) = self.codex_limited_until.as_ref().filter(|_| self.interactive && !self.shared) {
            body["codexLimitedUntil"] = json!(until);
        }

        // And, on a person's own desktop app and only while its Claude Code login is their Claude
        // subscription, it explores on that ("explore-claude-login", TEAM-157). At the subscription's
        // usage limit it names none: the server keeps no time for a Claude limit. And it verifies the
        // tests made from an exploration on it too ("scenarios-claude-login", TEAM-163), named exactly
        // when the other is.
        if self.claude_sign_in && self.interactive && !self.shared {
            let kinds = body["kinds"].as_array_mut().expect("kinds is a list");
            kinds.push(json!(crate::claude_login::KIND));
            kinds.push(json!(crate::claude_login::SCENARIOS_KIND));
        }

        if let Some(projects) = &self.projects {
            body["projects"] = json!(projects);
        }

        body
    }
}

/// What the server hands an app that asks to be connected (docs/desktop-pairing.md).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStarted {
    pub id: String,
    /// Shown to the person, who compares it with what the server shows them.
    pub code: String,
    /// Kept by the app and sent back to collect the token; never shown.
    pub secret: Secret,
    pub expires_at: String,
}

/// The token an approved pairing ends in, and the id to remove it by when disconnecting.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingGrant {
    pub token: Secret,
    pub token_id: i64,
}

/// The name of the server's session cookie, with the `=` that follows it.
const SESSION_COOKIE_PREFIX: &str = "th_session=";
/// The name alone, for whoever hands the session to a browser.
pub const SESSION_COOKIE: &str = "th_session";

/// A browser session on the server, made by signing in with a password. The app uses it to
/// make itself a token; the window hands it to the tracker it shows, so that the person
/// signs in once. It is kept nowhere.
#[derive(Debug, Clone)]
pub struct WebSession {
    base: String,
    /// The value of the session cookie.
    pub cookie: Secret,
    csrf: String,
}

impl WebSession {
    fn call<T: DeserializeOwned>(&self, method: &str, path: &str, body: Option<&Value>) -> CoreResult<T> {
        let agent = agent_for(&self.base, Some(TIMEOUT));
        let url = format!("{}{path}", self.base);
        let cookie = format!("{SESSION_COOKIE_PREFIX}{}", self.cookie.expose());

        HubClient::finish(match (method, body) {
            ("GET", _) => agent.get(url).header("Cookie", cookie).call(),
            (_, body) => agent.post(url).header("Cookie", cookie).header("x-csrf-token", &self.csrf).send_json(body.unwrap_or(&Value::Null)),
        })
    }

    /// Makes an API token of the signed-in person, named `name`; the token and its id.
    pub fn create_token(&self, name: &str) -> CoreResult<PairingGrant> {
        let made: Value = self.call("POST", "/api/me/tokens", Some(&json!({ "name": name })))?;
        let token = made["token"].as_str().unwrap_or_default().to_string();
        // The server lists tokens newest first, each with the last characters of its text.
        let listed: Vec<Value> = self.call("GET", "/api/me/tokens", None)?;
        let tail: String = token.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        let token_id = listed
            .iter()
            .find(|entry| entry["name"] == name && entry["hint"].as_str().is_some_and(|hint| hint.ends_with(&tail)))
            .and_then(|entry| entry["id"].as_i64());

        match (token.is_empty(), token_id) {
            (false, Some(token_id)) => Ok(PairingGrant { token: Secret::new(token), token_id }),
            _ => Err(CoreError::Api { status: 200, code: "unreadable".into(), message: "The server did not hand over a token".into() }),
        }
    }

    /// Ends the session on the server: for when no browser is going to use it.
    pub fn end(&self) {
        let _ = self.call::<Value>("POST", "/api/logout", None);
    }
}

#[derive(Clone)]
pub struct HubClient {
    base: String,
    token: Secret,
    agent: Agent,
    stream_agent: Agent,
    upload_agent: Agent,
}

impl std::fmt::Debug for HubClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HubClient").field("base", &self.base).finish_non_exhaustive()
    }
}

fn is_loopback(base: &str) -> bool {
    let host = base.split("://").nth(1).unwrap_or_default();

    host.starts_with("127.") || host.starts_with("localhost") || host.starts_with("[::1]")
}

fn agent_for(base: &str, timeout: Option<Duration>) -> Agent {
    let mut config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(timeout)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .user_agent(USER_AGENT)
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build());

    // A server on this machine is never behind the proxy the environment names.
    if is_loopback(base) {
        config = config.proxy(None);
    }

    config.build().into()
}

fn offline(error: ureq::Error) -> CoreError {
    CoreError::Offline(error.to_string())
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

impl HubClient {
    pub fn new(base: &str, token: Secret) -> Self {
        Self {
            base: base.to_string(),
            token,
            agent: agent_for(base, Some(TIMEOUT)),
            stream_agent: agent_for(base, None),
            upload_agent: agent_for(base, Some(UPLOAD_TIMEOUT)),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn authorization(&self) -> String {
        format!("Bearer {}", self.token.expose())
    }

    fn finish<T: DeserializeOwned>(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> CoreResult<T> {
        let mut response = response.map_err(offline)?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(offline)?;

        if !(200..300).contains(&status) {
            let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let message = body["error"]["message"].as_str().map(String::from).unwrap_or_else(|| format!("The server answered {status}"));
            let code = body["error"]["code"].as_str().unwrap_or_default().to_string();

            return Err(CoreError::Api { status, code, message });
        }

        let text = if text.trim().is_empty() { "null" } else { text.as_str() };

        serde_json::from_str(text).map_err(|error| CoreError::Api {
            status,
            code: "unreadable".into(),
            message: format!("The server's answer could not be read: {error}"),
        })
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> CoreResult<T> {
        Self::finish(self.agent.get(format!("{}{path}", self.base)).header("Authorization", self.authorization()).call())
    }

    fn send<T: DeserializeOwned>(&self, method: &str, path: &str, body: &Value) -> CoreResult<T> {
        let url = format!("{}{path}", self.base);
        let request = match method {
            "PATCH" => self.agent.patch(url),
            "PUT" => self.agent.put(url),
            _ => self.agent.post(url),
        };

        Self::finish(request.header("Authorization", self.authorization()).send_json(body))
    }

    pub fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> CoreResult<T> {
        self.send("POST", path, body)
    }

    pub fn patch<T: DeserializeOwned>(&self, path: &str, body: &Value) -> CoreResult<T> {
        self.send("PATCH", path, body)
    }

    // ---------- connecting without a token in anybody's hands: docs/desktop-pairing.md ----------

    /// Asks the server at `base` to connect this app. Nobody is signed in yet.
    pub fn start_pairing(base: &str, name: &str, runner_id: &str) -> CoreResult<PairingStarted> {
        let request = agent_for(base, Some(TIMEOUT)).post(format!("{base}/api/desktop/pairings"));

        Self::finish(request.send_json(json!({ "name": name, "runnerId": runner_id })))
    }

    /// Comes to collect: the token once a person has said yes, nothing while nobody has.
    /// A request that ran out of time or was declined is an error with status 410.
    pub fn claim_pairing(base: &str, id: &str, secret: &Secret) -> CoreResult<Option<PairingGrant>> {
        let request = agent_for(base, Some(TIMEOUT)).post(format!("{base}/api/desktop/pairings/{}/token", encode(id)));
        let answer: Value = Self::finish(request.send_json(json!({ "secret": secret.expose() })))?;

        if answer["token"].is_string() {
            Ok(Some(serde_json::from_value(answer)?))
        } else {
            Ok(None)
        }
    }

    // ---------- signing in with e-mail and password, as the web interface does ----------

    /// Signs in as a browser would. The answer is the session: its cookie and CSRF token.
    pub fn sign_in(base: &str, email: &str, password: &str) -> CoreResult<WebSession> {
        let request = agent_for(base, Some(TIMEOUT)).post(format!("{base}/api/login"));
        let mut response = request.send_json(json!({ "email": email, "password": password })).map_err(offline)?;
        let cookie = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .filter_map(|value| value.split(';').next())
            .find_map(|pair| pair.trim().strip_prefix(SESSION_COOKIE_PREFIX))
            .map(Secret::new);
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(offline)?;
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);

        if !(200..300).contains(&status) {
            let message = body["error"]["message"].as_str().map(String::from).unwrap_or_else(|| format!("The server answered {status}"));

            return Err(CoreError::Api { status, code: body["error"]["code"].as_str().unwrap_or_default().to_string(), message });
        }

        match (cookie, body["csrf"].as_str()) {
            (Some(cookie), Some(csrf)) => Ok(WebSession { base: base.to_string(), cookie, csrf: csrf.to_string() }),
            _ => {
                Err(CoreError::Api { status, code: "unreadable".into(), message: "The server signed in without saying which session this is".into() })
            }
        }
    }

    /// Removes one of the person's API tokens on the server: the one this app was given.
    pub fn revoke_token(&self, id: i64) -> CoreResult<()> {
        let request = self.agent.delete(format!("{}/api/me/tokens/{id}", self.base));

        Self::finish::<Value>(request.header("Authorization", self.authorization()).call()).map(|_| ())
    }

    // ---------- the tracker ----------

    pub fn bootstrap(&self) -> CoreResult<Bootstrap> {
        self.get("/api/bootstrap")
    }

    /// Who the server takes this runner for. Servers from before runner credentials answer 404.
    pub fn signed_runner(&self) -> CoreResult<SignedRunner> {
        self.get("/api/runner")
    }

    pub fn dashboard(&self) -> CoreResult<Dashboard> {
        self.get("/api/dashboard")
    }

    pub fn project(&self, key: &str) -> CoreResult<Project> {
        self.get(&format!("/api/projects/{}", encode(key)))
    }

    /// Servers older than this list answer 404.
    pub fn project_repositories(&self, key: &str) -> CoreResult<Vec<ProjectRepository>> {
        self.get(&format!("/api/projects/{}/repositories", encode(key)))
    }

    pub fn issue(&self, key: &str) -> CoreResult<Issue> {
        self.get(&format!("/api/issues/{}", encode(key)))
    }

    pub fn search(&self, query: &str, limit: i64) -> CoreResult<SearchResult> {
        self.get(&format!("/api/search?q={}&limit={limit}", encode(query)))
    }

    pub fn notifications(&self) -> CoreResult<Vec<Notification>> {
        self.get("/api/notifications")
    }

    pub fn mark_notifications_read(&self, id: Option<i64>) -> CoreResult<()> {
        self.post::<Value>("/api/notifications/read", &json!({ "id": id })).map(|_| ())
    }

    pub fn add_comment(&self, key: &str, body: &str) -> CoreResult<Comment> {
        self.post(&format!("/api/issues/{}/comments", encode(key)), &json!({ "body": body }))
    }

    pub fn update_issue(&self, key: &str, patch: &IssuePatch) -> CoreResult<IssueRow> {
        self.patch(&format!("/api/issues/{}", encode(key)), &sparse(patch)?)
    }

    pub fn create_issue(&self, new: &NewIssue) -> CoreResult<IssueRow> {
        let mut body = sparse(&new.fields)?;

        body["projectKey"] = json!(new.project_key);
        self.post("/api/issues", &body)
    }

    pub fn log_work(&self, key: &str, spent: &str, note: &str) -> CoreResult<Worklog> {
        self.post(&format!("/api/issues/{}/worklogs", encode(key)), &json!({ "spent": spent, "note": note }))
    }

    /// A module's own data, e.g. `/api/m/github/projects/WEB`. Typed in the interface by the
    /// module's generated bindings; the core reads single fields from it.
    pub fn module_data(&self, path: &str) -> CoreResult<Value> {
        self.get(path)
    }

    // ---------- agent runs: docs/agent-runs.md ----------

    pub fn heartbeat(&self, runner: &RunnerIdentity) -> CoreResult<()> {
        self.post::<Value>(&format!("{AGENTS}/runners/heartbeat"), &runner.announcement()).map(|_| ())
    }

    /// The oldest queued run this runner may take, now claimed by it.
    pub fn claim(&self, runner: &RunnerIdentity) -> CoreResult<Option<ClaimedRun>> {
        let mut body = json!({ "runnerId": runner.id, "kinds": runner.kinds });

        if let Some(projects) = &runner.projects {
            body["projects"] = json!(projects);
        }

        self.post(&format!("{AGENTS}/runs/claim"), &body)
    }

    pub fn create_run(&self, issue_key: &str, new: &NewRun) -> CoreResult<AgentRun> {
        self.post(&format!("{AGENTS}/issues/{}/runs", encode(issue_key)), &serde_json::to_value(new)?)
    }

    pub fn runs(&self, mine: bool, limit: i64) -> CoreResult<Vec<AgentRun>> {
        self.get(&format!("{AGENTS}/runs?mine={mine}&limit={limit}"))
    }

    pub fn run(&self, id: i64) -> CoreResult<AgentRunDetail> {
        self.get(&format!("{AGENTS}/runs/{id}"))
    }

    pub fn patch_run(&self, id: i64, patch: &RunPatch) -> CoreResult<AgentRun> {
        self.patch(&format!("{AGENTS}/runs/{id}"), &serde_json::to_value(patch)?)
    }

    /// A new GitHub token for a run this headless runner holds, before the one it claimed
    /// with runs out or after a restart lost it (`githubToken`, `githubTokenExpiresAt`, `gitBase`).
    pub fn renew_git_token(&self, id: i64) -> CoreResult<crate::runs::WorkKeys> {
        self.post(&format!("{AGENTS}/runs/{id}/git-token"), &json!({}))
    }

    pub fn add_run_event(&self, id: i64, kind: RunEventKind, text: &str, data: &Value) -> CoreResult<i64> {
        let answer: Value = self.post(&format!("{AGENTS}/runs/{id}/events"), &json!({ "kind": kind, "text": text, "data": data }))?;

        Ok(answer["id"].as_i64().unwrap_or_default())
    }

    /// Asks the server to open a pull request for the issue. With `runId` it is opened in the
    /// name of whoever asked for that run, when their GitHub account is linked and the run is
    /// held by a runner of the caller's; otherwise with the GitHub App's installation token.
    pub fn open_pull_request(&self, issue_key: &str, new: &Value) -> CoreResult<Value> {
        self.post(&format!("/api/m/github/issues/{}/pull-request", encode(issue_key)), new)
    }

    pub fn add_run_proposal(&self, id: i64, kind: &str, payload: &Value) -> CoreResult<RunProposal> {
        self.post(&format!("{AGENTS}/runs/{id}/proposals"), &json!({ "kind": kind, "payload": payload }))
    }

    pub fn answer_run(&self, id: i64, text: &str) -> CoreResult<AgentRunDetail> {
        self.post(&format!("{AGENTS}/runs/{id}/answer"), &json!({ "text": text }))
    }

    pub fn decide_proposal(&self, id: i64, approve: bool, note: Option<&str>) -> CoreResult<AgentRunDetail> {
        self.post(&format!("{AGENTS}/proposals/{id}/decide"), &json!({ "approve": approve, "note": note }))
    }

    /// Says how a push or a pull request the person decided here went.
    pub fn settle_proposal(&self, id: i64, approve: bool, note: Option<&str>, result: &Value) -> CoreResult<AgentRunDetail> {
        self.post(&format!("{AGENTS}/proposals/{id}/settle"), &json!({ "approve": approve, "note": note, "result": result }))
    }

    pub fn cancel_run(&self, id: i64) -> CoreResult<AgentRun> {
        self.post(&format!("{AGENTS}/runs/{id}/cancel"), &json!({}))
    }

    // ---------- headless runners: what is decided on the web ----------

    /// What the run's thread has committed, for the person who decides its push.
    pub fn put_changes(&self, run_id: i64, changes: &RunChanges) -> CoreResult<()> {
        self.send::<Value>("PUT", &format!("{AGENTS}/runs/{run_id}/changes"), &serde_json::to_value(changes)?).map(|_| ())
    }

    /// How a push or a pull request approved on the web went: what it produced, or why not.
    pub fn report_proposal(&self, id: i64, outcome: &Result<Value, String>) -> CoreResult<()> {
        let body = match outcome {
            Ok(result) => json!({ "result": result }),
            Err(reason) => json!({ "error": reason }),
        };

        self.post::<Value>(&format!("{AGENTS}/proposals/{id}/result"), &body).map(|_| ())
    }

    // ---------- test jobs: docs/e2e-jobs.md ----------

    /// The oldest queued job this person may run, now claimed, with the project's settings
    /// and the values of its secrets.
    pub fn claim_job(&self, runner: &RunnerIdentity) -> CoreResult<Option<ClaimedJob>> {
        self.post(&format!("{E2E}/jobs/claim"), &runner.job_claim())
    }

    pub fn patch_job(&self, id: i64, patch: &JobPatch) -> CoreResult<TestJob> {
        self.patch(&format!("{E2E}/jobs/{id}"), &serde_json::to_value(patch)?)
    }

    pub fn job_log(&self, id: i64, lines: &[String]) -> CoreResult<()> {
        self.post::<Value>(&format!("{E2E}/jobs/{id}/log"), &json!({ "lines": lines })).map(|_| ())
    }

    /// Sends the suite's report for a job; the id of the run the server stored it as.
    pub fn send_report(&self, project_key: &str, job_id: i64, report: Vec<u8>) -> CoreResult<i64> {
        let url = format!("{}{E2E}/projects/{}/runs?job={job_id}", self.base, encode(project_key));
        let request = self.upload_agent.post(url).header("Authorization", self.authorization()).header("Content-Type", "application/json");
        let answer: Value = Self::finish(request.send(&report[..]))?;

        answer["run"]["id"].as_i64().ok_or_else(|| CoreError::Api {
            status: 200,
            code: "unreadable".into(),
            message: "The server took the report but did not say which run it became".into(),
        })
    }

    /// One file of a run, under the path the report names it by.
    pub fn send_artifact(&self, run_id: i64, path: &str, content_type: &str, file: std::fs::File) -> CoreResult<()> {
        let url = format!("{}{E2E}/runs/{run_id}/artifacts?path={}", self.base, encode(path));
        // A file the operator allows past 200 MB gets the time it needs (`upload_timeout`).
        let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let request = self
            .upload_agent
            .put(url)
            .header("Authorization", self.authorization())
            .header("Content-Type", content_type)
            .config()
            .timeout_global(Some(upload_timeout(size)))
            .build();

        Self::finish::<Value>(request.send(file)).map(|_| ())
    }

    /// Sends what `e2e list --reporter json` printed for a list job; how many tests the server kept.
    pub fn send_test_list(&self, job_id: i64, listing: Vec<u8>) -> CoreResult<i64> {
        let url = format!("{}{E2E}/jobs/{job_id}/catalog", self.base);
        let request = self.upload_agent.post(url).header("Authorization", self.authorization()).header("Content-Type", "application/json");
        let answer: Value = Self::finish(request.send(&listing[..]))?;

        Ok(answer["tests"].as_i64().unwrap_or_default())
    }

    /// The report of `e2e run` over the tests a `scenarios` job verified, with the folder of the
    /// suite (from the repository's root) they ran in: how many verified, and how many did not.
    /// With `scaffold`, the tests were verified in team-hub's own suite, which goes into `suite` with them.
    pub fn send_scenarios_report(&self, job_id: i64, suite: &str, scaffold: bool, report: Vec<u8>) -> CoreResult<(i64, i64)> {
        let url = format!("{}{E2E}/jobs/{job_id}/scenarios-report?suite={}{}", self.base, encode(suite), if scaffold { "&scaffold=1" } else { "" });
        let request = self.upload_agent.post(url).header("Authorization", self.authorization()).header("Content-Type", "application/json");
        let answer: Value = Self::finish(request.send(&report[..]))?;

        Ok((answer["verified"].as_i64().unwrap_or_default(), answer["rejected"].as_i64().unwrap_or_default()))
    }

    /// One test file of a scenario's run (TEAM-89), as the job hands it over. At most one byte more
    /// than `size`, the size the claim gave, is read: a larger answer is caught without being read whole.
    pub fn test_file(&self, job_id: i64, file_id: i64, size: u64) -> CoreResult<Vec<u8>> {
        let url = format!("{}{E2E}/jobs/{job_id}/test-files/{file_id}", self.base);
        let mut response = self.upload_agent.get(url).header("Authorization", self.authorization()).call().map_err(offline)?;
        let status = response.status().as_u16();

        if !(200..300).contains(&status) {
            let text = response.body_mut().read_to_string().unwrap_or_default();
            let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let message = body["error"]["message"].as_str().map(String::from).unwrap_or_else(|| format!("The server answered {status}"));
            let code = body["error"]["code"].as_str().unwrap_or_default().to_string();

            return Err(CoreError::Api { status, code, message });
        }

        let mut bytes = Vec::new();
        response.into_body().into_reader().take(size.saturating_add(1)).read_to_end(&mut bytes).map_err(|error| CoreError::Offline(error.to_string()))?;

        Ok(bytes)
    }

    /// Gives a claimed exploration on its requester's own sign-in back to the queue (TEAM-156): the
    /// sign-in reached its usage limit before a report came. `until` (RFC 3339): when this runner
    /// takes such work again. A server from before answers 404; one that will not take it back (a
    /// report came, it is not such an exploration) 409 or 400: the job is then finished instead.
    pub fn release_job(&self, id: i64, reason: &str, until: Option<&str>) -> CoreResult<TestJob> {
        let mut body = json!({ "reason": reason });

        if let Some(until) = until {
            body["until"] = json!(until);
        }

        self.post(&format!("{E2E}/jobs/{id}/release"), &body)
    }

    pub fn finish_job(&self, id: i64, error: Option<&str>) -> CoreResult<TestJob> {
        let body = match error {
            Some(error) => json!({ "error": error }),
            None => json!({}),
        };

        self.post(&format!("{E2E}/jobs/{id}/finish"), &body)
    }

    // ---------- the server's MCP endpoint ----------

    fn mcp(&self, method: &str, params: Value) -> CoreResult<Value> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let response = self
            .agent
            .post(format!("{}{AGENTS}/mcp", self.base))
            .header("Authorization", self.authorization())
            .header("MCP-Protocol-Version", MCP_PROTOCOL)
            .send_json(&body);
        let answer: Value = Self::finish(response)?;

        match answer.get("error") {
            Some(error) => Err(CoreError::Api {
                status: 200,
                code: error["code"].to_string(),
                message: error["message"].as_str().unwrap_or("The MCP endpoint refused the call").to_string(),
            }),
            None => Ok(answer["result"].clone()),
        }
    }

    /// The tools of the server that change nothing. Only these are ever offered to a thread.
    pub fn read_only_tools(&self) -> CoreResult<Vec<HubTool>> {
        let listing = self.mcp("tools/list", json!({}))?;
        let tools = listing["tools"].as_array().cloned().unwrap_or_default();

        Ok(tools
            .into_iter()
            .filter(|tool| tool["annotations"]["readOnlyHint"].as_bool() == Some(true))
            .filter_map(|tool| {
                Some(HubTool {
                    name: tool["name"].as_str()?.to_string(),
                    description: tool["description"].as_str().unwrap_or_default().to_string(),
                    input_schema: tool["inputSchema"].clone(),
                })
            })
            .collect())
    }

    /// Calls one tool; the text it produced, or the tool's own error as `Err`.
    pub fn call_tool(&self, name: &str, arguments: &Value) -> CoreResult<String> {
        let result = self.mcp("tools/call", json!({ "name": name, "arguments": arguments }))?;
        let text = result["content"]
            .as_array()
            .map(|parts| parts.iter().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();

        if result["isError"].as_bool() == Some(true) {
            return Err(CoreError::not_possible(text));
        }

        Ok(text)
    }

    // ---------- the live stream ----------

    /// Reads `GET /api/stream` until the connection ends or `stop` is set, calling `on_event`
    /// for every change. What the server sends while nothing changes wakes the loop to look at `stop`.
    /// A connection that brings nothing at all for `silence` is dead and ends as offline: without
    /// that, a read of a connection lost without a word would wait for ever.
    pub fn stream(&self, stop: &AtomicBool, silence: Duration, mut on_event: impl FnMut(LiveEvent)) -> CoreResult<()> {
        let response = self
            .stream_agent
            .get(format!("{}/api/stream", self.base))
            .header("Authorization", self.authorization())
            .header("Accept", "text/event-stream")
            .config()
            .timeout_per_read(Some(silence))
            .build()
            .call()
            .map_err(offline)?;
        let status = response.status().as_u16();

        if status != 200 {
            return Err(CoreError::Api { status, code: "stream".into(), message: format!("The live stream answered {status}") });
        }

        let mut data = String::new();

        for line in BufReader::new(response.into_body().into_reader()).lines() {
            if stop.load(Ordering::Relaxed) {
                break;
            }

            let line = line.map_err(|error| CoreError::Offline(error.to_string()))?;

            if let Some(rest) = line.strip_prefix("data:") {
                data.push_str(rest.trim_start());
            } else if line.is_empty() && !data.is_empty() {
                if let Ok(event) = serde_json::from_str::<LiveEvent>(&data) {
                    on_event(event);
                }

                data.clear();
            }
        }

        Ok(())
    }
}

/// A patch as JSON with only the fields that are set, so absent ones stay untouched.
fn sparse(patch: &IssuePatch) -> CoreResult<Value> {
    let full = serde_json::to_value(patch)?;
    let fields = full.as_object().cloned().unwrap_or_default();
    let cleared = |name: &str| match name {
        "assigneeId" => patch.assignee_id == Some(None),
        "reporterId" => patch.reporter_id == Some(None),
        "parentKey" => patch.parent_key == Some(None),
        "sprintId" => patch.sprint_id == Some(None),
        "versionId" => patch.version_id == Some(None),
        "points" => patch.points == Some(None),
        "dueDate" => patch.due_date == Some(None),
        "estimateMinutes" => patch.estimate_minutes == Some(None),
        _ => false,
    };

    Ok(Value::Object(fields.into_iter().filter(|(name, value)| !value.is_null() || cleared(name)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_past_the_default_limit_gets_longer_to_arrive() {
        let megabytes = |count: u64| count * 1024 * 1024;

        assert_eq!(upload_timeout(0), UPLOAD_TIMEOUT);
        assert_eq!(upload_timeout(megabytes(200)), UPLOAD_TIMEOUT);
        // 1 GB at 256 KB/s.
        assert_eq!(upload_timeout(megabytes(1024)), Duration::from_secs(4096));
    }

    #[test]
    fn a_patch_sends_set_fields_and_explicit_clears_only() {
        let patch = IssuePatch { status_id: Some(4), assignee_id: Some(None), ..Default::default() };

        assert_eq!(sparse(&patch).unwrap(), json!({ "statusId": 4, "assigneeId": null }));
        assert_eq!(sparse(&IssuePatch { assignee_id: Some(Some(2)), ..Default::default() }).unwrap(), json!({ "assigneeId": 2 }));
    }

    #[test]
    fn paths_and_queries_are_escaped() {
        assert_eq!(encode("project = WEB AND text ~ \"żółw\""), "project%20%3D%20WEB%20AND%20text%20~%20%22%C5%BC%C3%B3%C5%82w%22");
        assert_eq!(encode("WEB-12"), "WEB-12");
    }

    #[test]
    fn the_token_is_not_in_the_debug_output() {
        let client = HubClient::new("http://127.0.0.1:1", Secret::new("th_very_secret"));

        assert!(!format!("{client:?}").contains("very_secret"));
    }

    #[test]
    fn an_engine_is_announced_by_id_alone_or_with_the_providers_it_can_key() {
        let identity = RunnerIdentity {
            id: "r1".into(),
            name: "Team runner".into(),
            kinds: vec![],
            projects: None,
            version: "1".into(),
            interactive: false,
            pinned_only: false,
            shared: true,
            engines: vec![AnnouncedEngine::with_providers("claude-code", &["anthropic", "zai", "openrouter"]), AnnouncedEngine::Id("codex".into())],
            codex_sign_in: false,
            codex_limited_until: None,
            claude_sign_in: false,
        };

        // The shapes the server reads (`AnnouncedEngine` in modules/agents/src/runs.rs).
        assert_eq!(
            identity.announcement()["engines"],
            json!([{ "id": "claude-code", "providers": ["anthropic", "zai", "openrouter"] }, "codex"])
        );
        assert_eq!(identity.engines[0].id(), "claude-code");
    }

    #[test]
    fn a_desktop_app_says_it_explores_on_a_codex_sign_in_only_while_it_holds_one() {
        let desktop = RunnerIdentity {
            id: "r1".into(),
            name: "Daria's laptop".into(),
            kinds: vec![],
            projects: None,
            version: "1".into(),
            interactive: true,
            pinned_only: true,
            shared: false,
            engines: vec![],
            codex_sign_in: false,
            codex_limited_until: None,
            claude_sign_in: false,
        };
        let kinds = |identity: &RunnerIdentity| identity.job_claim()["kinds"].as_array().unwrap().iter().map(|kind| kind.as_str().unwrap().to_string()).collect::<Vec<_>>();

        assert!(!kinds(&desktop).contains(&"explore-codex-login".to_string()));
        assert!(kinds(&desktop).contains(&"explore-budgets".to_string()));

        let signed_in = RunnerIdentity { codex_sign_in: true, ..desktop.clone() };
        assert_eq!(kinds(&signed_in).last().map(String::as_str), Some("explore-codex-login"));
        assert_eq!(kinds(&signed_in).len(), kinds(&desktop).len() + 1);

        // Never a runner nobody sits at, nor the team's, whatever it holds.
        assert!(!kinds(&RunnerIdentity { interactive: false, ..signed_in.clone() }).contains(&"explore-codex-login".to_string()));
        assert!(!kinds(&RunnerIdentity { shared: true, ..signed_in.clone() }).contains(&"explore-codex-login".to_string()));
        assert!(signed_in.job_claim().get("codexLimitedUntil").is_none(), "no limit, nothing said of one");

        // At its usage limit (TEAM-156): the kind is gone, and the claim says until when.
        let limited = RunnerIdentity { codex_sign_in: false, codex_limited_until: Some("2026-12-19T09:20:00Z".into()), ..signed_in };
        assert!(!kinds(&limited).contains(&"explore-codex-login".to_string()));
        assert_eq!(limited.job_claim()["codexLimitedUntil"], "2026-12-19T09:20:00Z");
        // Only on the claim, never on the heartbeat; and never from a runner nobody sits at, nor the team's.
        assert!(limited.announcement().get("codexLimitedUntil").is_none());
        assert!(RunnerIdentity { interactive: false, ..limited.clone() }.job_claim().get("codexLimitedUntil").is_none());
        assert!(RunnerIdentity { shared: true, ..limited }.job_claim().get("codexLimitedUntil").is_none());
    }

    #[test]
    fn a_desktop_app_explores_on_its_persons_claude_subscription_only_while_its_probe_finds_one() {
        let desktop = RunnerIdentity {
            id: "darias-laptop".into(),
            name: "Daria's laptop".into(),
            kinds: vec![],
            projects: None,
            version: "0.7.6".into(),
            interactive: true,
            pinned_only: false,
            shared: false,
            engines: vec![],
            codex_sign_in: false,
            codex_limited_until: None,
            claude_sign_in: false,
        };
        let kinds = |identity: &RunnerIdentity| identity.job_claim()["kinds"].as_array().unwrap().iter().map(|kind| kind.as_str().unwrap().to_string()).collect::<Vec<_>>();
        let names = |identity: &RunnerIdentity| kinds(identity).contains(&"explore-claude-login".to_string());

        // No subscription found (not signed in, an API key, at its usage limit): not named.
        assert!(!names(&desktop));

        let subscribed = RunnerIdentity { claude_sign_in: true, ..desktop.clone() };
        assert!(names(&subscribed));
        // ... and it verifies the tests made from an exploration on it, exactly then (TEAM-163).
        let verifies = |identity: &RunnerIdentity| kinds(identity).contains(&"scenarios-claude-login".to_string());
        assert!(verifies(&subscribed) && kinds(&subscribed).contains(&"scenarios".to_string()));
        assert!(!verifies(&desktop));
        assert!(!verifies(&RunnerIdentity { interactive: false, ..subscribed.clone() }));
        assert!(!verifies(&RunnerIdentity { shared: true, ..subscribed.clone() }));
        assert!(kinds(&subscribed).contains(&"explore".to_string()));
        // Beside a Codex sign-in too: each kind for its own source.
        let both = kinds(&RunnerIdentity { codex_sign_in: true, ..subscribed.clone() });
        assert!(both.contains(&"explore-codex-login".to_string()) && both.contains(&"explore-claude-login".to_string()));
        // Never a runner nobody sits at, nor the team's; and nothing on the heartbeat, nor a time.
        assert!(!names(&RunnerIdentity { interactive: false, ..subscribed.clone() }));
        assert!(!names(&RunnerIdentity { shared: true, ..subscribed.clone() }));
        assert!(!subscribed.announcement().to_string().contains("claude"));
        assert!(!subscribed.job_claim().to_string().contains("claudeLimitedUntil"));
    }

    #[test]
    fn an_unreachable_server_is_offline_not_an_api_error() {
        let client = HubClient::new("http://127.0.0.1:1", Secret::new("th_x"));

        assert!(client.dashboard().unwrap_err().is_offline());
    }
}
