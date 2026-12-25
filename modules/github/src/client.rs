//! The GitHub REST client: backfilling a repository through the API and creating branches.
//! Everything here blocks on the network, so it runs on a plain thread, never on the worker pool.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use hub_app::app::get_setting;
use hub_app::db::now_iso;
use hub_app::outbound::{self, Outbound};
use hub_app::services::org_deletion::{self, FROZEN};
use hub_app::services::orgs::project_org;
use hub_app::{Actor, ApiError, ApiResult, App};
use hub_core::dev::{CheckState, CodeHost};
use hub_core::Id;
use serde_json::{json, Value};

use crate::drift::recompute_all;
use crate::ingest::{normalize_time, project_keys, upsert_branch, upsert_commits, upsert_pr, CommitAuthor, NewCommit, NewPull};
use crate::model::{
    DiffOmission, FileChange, GithubCheckRun, GithubPrActions, GithubPrCommit, GithubPrFile, GithubPrFiles, GithubRepo, GithubSyncReport, MergeMethod,
};

pub const DEFAULT_API_URL: &str = "https://api.github.com";
pub const API_URL_SETTING: &str = "github:api_url";
/// Whether team-hub can call GitHub for this repository: through an installation of its
/// organization that reaches it.
pub fn can_call(connection: &rusqlite::Connection, repo: &GithubRepo) -> ApiResult<bool> {
    Ok(installation_of(connection, repo)?.is_some())
}

/// The installation of the repository's organization that reaches it, if one does. None reaches a
/// repository on another host, whatever GitHub has under the same name.
pub fn installation_of(connection: &rusqlite::Connection, repo: &GithubRepo) -> ApiResult<Option<i64>> {
    if repo.host != CodeHost::Github {
        return Ok(None);
    }

    let org_id = project_org(connection, repo.project_id)?;
    let (owner, name) = repo.full_name.split_once('/').unwrap_or_default();

    crate::app::installation_for(connection, org_id, owner, name)
}

/// Whether a person's own GitHub token may be used in the repository for a caller, a run or a job that is
/// `confined` to its organization (`AuthUser::confined`, TEAM-220): the token reaches everything the
/// person has on GitHub, so only where an installation of that organization reaches too. Always for one
/// that is not confined.
pub fn as_person_fits(app: &App, confined: bool, repo: &GithubRepo) -> ApiResult<bool> {
    Ok(!confined || app.read(|connection| can_call(connection, repo))?)
}

const ATTEMPTS: u32 = 3;
/// A call sent once got no answer, or GitHub failed while answering it.
const UNCONFIRMED: &str = "GitHub did not confirm it took this, but it may have; look at the conversation before sending it again";
/// Pages of 100 pull requests read in one sync at most: 10 000, enough for a repository's
/// whole history once, and a stop for a runaway one.
const MAX_PULL_PAGES: usize = 100;
/// Pages of 100 branches read in one sync at most: every branch of an ordinary repository,
/// each sync, and a stop for one with thousands of them.
const MAX_BRANCH_PAGES: usize = 10;
/// A sync after the first reads pull requests back to this long before the previous one, for
/// clocks that disagree and updates that land while a sync runs.
const PULL_OVERLAP_HOURS: i64 = 24;
/// How far back the first sync reads commits. Pull requests have no such window.
const BACKFILL_DAYS: i64 = 30;
/// The longest `Retry-After` a call waits out before trying again; past it the call gives up
/// and says until when GitHub holds it back.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
/// A `Retry-After` longer than a day is not believed past the day.
const MAX_HOLD_BACK_SECONDS: i64 = 24 * 60 * 60;
/// Answers kept for conditional requests at most, and their bodies' size together: a page of
/// 100 pull requests can weigh a few hundred kilobytes.
const MAX_CACHED_ANSWERS: usize = 2_000;
const MAX_CACHED_BYTES: usize = 64 * 1024 * 1024;

/// Whose token a call carries: GitHub counts its rate limit per token holder, and an answer
/// one holder may read is kept for that holder alone. An installation's tokens are renewed
/// every hour; they stay the same holder. So does a person's token through their link,
/// renewed every eight hours.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TokenIdentity {
    Installation(i64),
    /// A person of this instance (their user id), with the GitHub account they linked.
    User(i64),
}

/// A token holder of one instance. The database is part of it so that two applications in one
/// process (tests) never share a kept answer or a rate limit.
type Holder = (PathBuf, TokenIdentity);

/// What GitHub last said is left of a holder's rate limit, and when it fills up again.
#[derive(Clone, Copy, Debug)]
struct RateLimit {
    remaining: u64,
    reset: DateTime<Utc>,
}

static RATE_LIMITS: LazyLock<Mutex<HashMap<Holder, RateLimit>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

struct KeptAnswer {
    etag: String,
    body: Value,
    bytes: usize,
    /// When it was kept, counted in answers: the lowest goes first when the cache is full.
    kept: u64,
}

#[derive(Default)]
struct AnswerCache {
    answers: HashMap<(Holder, String), KeptAnswer>,
    bytes: usize,
    kept: u64,
}

impl AnswerCache {
    fn put(&mut self, key: (Holder, String), etag: String, body: Value, bytes: usize) {
        if bytes > MAX_CACHED_BYTES / 4 {
            return;
        }

        self.kept += 1;

        if let Some(old) = self.answers.insert(key, KeptAnswer { etag, body, bytes, kept: self.kept }) {
            self.bytes -= old.bytes;
        }

        self.bytes += bytes;

        while self.answers.len() > MAX_CACHED_ANSWERS || self.bytes > MAX_CACHED_BYTES {
            let Some(oldest) = self.answers.iter().min_by_key(|(_, answer)| answer.kept).map(|(key, _)| key.clone()) else { break };

            if let Some(gone) = self.answers.remove(&oldest) {
                self.bytes -= gone.bytes;
            }
        }
    }
}

/// GitHub's answers with their ETags, kept only in memory, for `If-None-Match`: an answer GitHub
/// says has not changed (304) costs nothing of the rate limit.
static ANSWERS: LazyLock<Mutex<AnswerCache>> = LazyLock::new(|| Mutex::new(AnswerCache::default()));

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The headers of GitHub's answer that team-hub reads.
#[derive(Clone, Debug, Default)]
pub struct AnswerHeaders {
    pub etag: Option<String>,
    /// `x-ratelimit-remaining`: calls left until the reset.
    pub remaining: Option<u64>,
    /// `x-ratelimit-reset`: when the rate limit fills up again.
    pub reset: Option<DateTime<Utc>>,
    /// `retry-after`, in seconds.
    pub retry_after: Option<u64>,
}

impl AnswerHeaders {
    fn read(headers: &ureq::http::HeaderMap) -> Self {
        let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(|value| value.trim().to_string());

        Self {
            etag: text("etag").filter(|etag| !etag.is_empty()),
            remaining: text("x-ratelimit-remaining").and_then(|value| value.parse().ok()),
            reset: text("x-ratelimit-reset").and_then(|value| value.parse().ok()).and_then(|at| Utc.timestamp_opt(at, 0).single()),
            retry_after: text("retry-after").and_then(|value| value.parse().ok()),
        }
    }
}

/// One answer of GitHub, whatever its status.
#[derive(Clone, Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: AnswerHeaders,
    /// The JSON body, `Value::Null` when there is none.
    pub body: Value,
}

fn rate_limited(until: DateTime<Utc>) -> ApiError {
    ApiError::upstream(format!("GitHub's rate limit is used up until {} UTC; team-hub waits for it", until.format("%Y-%m-%d %H:%M:%S")))
}

/// When this holder's rate limit fills up again, if the last thing GitHub said is that it is
/// used up: in the future while calls are held back, in the past once they may go again and
/// until one does.
pub fn rate_limit_hold(app: &App, identity: &TokenIdentity) -> Option<DateTime<Utc>> {
    let limit = *locked(&RATE_LIMITS).get(&(app.config.database_path(), identity.clone()))?;

    (limit.remaining == 0).then_some(limit.reset)
}

fn held_back_until(holder: &Holder) -> Option<DateTime<Utc>> {
    let limit = *locked(&RATE_LIMITS).get(holder)?;

    (limit.remaining == 0 && limit.reset > Utc::now()).then_some(limit.reset)
}

fn hold_back(holder: Option<&Holder>, until: DateTime<Utc>) -> ApiError {
    if let Some(holder) = holder {
        locked(&RATE_LIMITS).insert(holder.clone(), RateLimit { remaining: 0, reset: until });
    }

    rate_limited(until)
}

pub struct GithubClient {
    agent: ureq::Agent,
    api_url: String,
    /// Sent as a bearer token; none for the few calls GitHub takes without one.
    token: Option<String>,
    /// Whose token it is, when its answers are kept and its rate limit followed.
    holder: Option<Holder>,
}

/// The token is sent to this address, so it must be HTTPS (or this machine, for tests and
/// a local GitHub Enterprise).
pub struct NewPullRequest {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
}

pub fn clean_api_url(url: &str) -> ApiResult<String> {
    let url = url.trim().trim_end_matches('/');
    let local = ["http://127.0.0.1", "http://localhost"].iter().any(|prefix| url == *prefix || url.starts_with(&format!("{prefix}:")));

    if url.starts_with("https://") || local {
        Ok(url.to_string())
    } else {
        Err(ApiError::bad_request("The GitHub API address must start with https://"))
    }
}

pub fn api_url(app: &App) -> ApiResult<String> {
    Ok(app.read(|connection| get_setting::<String>(connection, API_URL_SETTING))?.unwrap_or_else(|| DEFAULT_API_URL.to_string()))
}

/// Pages of 100 read for a pull request's page: GitHub lists at most 250 of its commits.
const PR_PAGES: u32 = 3;
/// Pages of 100 changed files read for a pull request's diff.
const FILE_PAGES: u32 = 10;
/// A file's diff longer than this is not sent to the page, which would slow down showing it.
const MAX_FILE_PATCH: usize = 200_000;
/// Diffs sent for one pull request together; the files after that say they are too large.
const MAX_PATCHES: usize = 2_000_000;

/// What one check run says: failed, still going, or passed (success, neutral, skipped).
fn run_state(run: &Value) -> CheckState {
    if matches!(run["conclusion"].as_str(), Some("failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure")) {
        CheckState::Failing
    } else if run["status"].as_str() != Some("completed") {
        CheckState::Running
    } else {
        CheckState::Passing
    }
}

/// Where a pull request's reviews leave it, as GitHub lists them oldest first: each reviewer's
/// latest verdict counts (a dismissal takes theirs away), a request for changes outranking an
/// approval. A review that only comments is no verdict, so it neither replaces its author's
/// earlier verdict nor hides anybody else's: the pull request is `commented` only when no verdict
/// stands (TEAM-127, see [`hub_core::dev::ReviewState`]). The pull request's own `author` commenting
/// on it (a note on the diff, a reply in a thread) is no review, and an unsubmitted (`PENDING`)
/// review counts for nothing. Also says whether anybody but the author commented, verdict or not.
fn review_state_of(reviews: &Value, author: Option<&str>) -> (&'static str, bool) {
    let mut latest: Vec<(String, String)> = Vec::new();
    let mut commented = false;

    for review in reviews.as_array().into_iter().flatten() {
        let (Some(login), Some(state)) = (review["user"]["login"].as_str(), review["state"].as_str()) else { continue };

        if state == "COMMENTED" {
            commented |= author.is_none_or(|author| !author.eq_ignore_ascii_case(login));
            continue;
        }

        if state != "APPROVED" && state != "CHANGES_REQUESTED" && state != "DISMISSED" {
            continue;
        }

        latest.retain(|(user, _)| user != login);
        latest.push((login.to_string(), state.to_string()));
    }

    let state = if latest.iter().any(|(_, state)| state == "CHANGES_REQUESTED") {
        "changes_requested"
    } else if latest.iter().any(|(_, state)| state == "APPROVED") {
        "approved"
    } else if commented {
        "commented"
    } else {
        "pending"
    };

    (state, commented)
}

impl GithubClient {
    /// Every connection, redirects included, goes only where `outbound` lets it: never to the
    /// server's own network unless the operator allows it.
    pub fn new(api_url: String, token: Option<String>, outbound: &Outbound) -> Self {
        let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false);

        Self { agent: outbound.agent(config), api_url, token, holder: None }
    }

    /// The same client, its answers kept for `identity` and its calls held back while that
    /// holder's rate limit is used up.
    pub fn held_by(mut self, app: &App, identity: TokenIdentity) -> Self {
        self.holder = Some((app.config.database_path(), identity));
        self
    }

    /// For a repository: the token of an installation of the repository's organization that
    /// reaches it.
    /// As the person `user_id`, with the token of the GitHub account they linked
    /// (`link::user_token`): what is done through it is theirs on GitHub.
    pub fn for_user(app: &App, user_id: Id, token: String) -> ApiResult<Self> {
        Ok(Self::new(api_url(app)?, Some(token), &app.config.outbound).held_by(app, TokenIdentity::User(user_id)))
    }

    pub fn for_repo(app: &App, repo: &GithubRepo) -> ApiResult<Self> {
        match app.read(|connection| installation_of(connection, repo))? {
            Some(installation) => Ok(Self::new(api_url(app)?, Some(crate::app::installation_token(app, installation)?), &app.config.outbound)
                .held_by(app, TokenIdentity::Installation(installation))),
            None => Err(ApiError::conflict(format!("No GitHub App installation of this organization reaches {}", repo.full_name))),
        }
    }

    pub(crate) fn request(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<Value> {
        let answer = self.send(method, path, body, &[])?;

        refused(method, path, &answer)?;

        Ok(answer.body)
    }

    /// Sends one call and returns GitHub's answer, whatever the status; only an unreachable
    /// GitHub, a rejected token, a used-up rate limit or GitHub failing on every attempt is an
    /// error. `extra` headers go along with the usual ones.
    pub(crate) fn send(&self, method: &str, path: &str, body: Option<&Value>, extra: &[(&str, &str)]) -> ApiResult<Answer> {
        self.attempt(method, path, body, extra, true)
    }

    /// Sends a call that GitHub would carry out a second time if it came twice, such as a new
    /// comment: never again after no answer or a failure of GitHub's own (5xx), which may come
    /// after it carried the call out. Those are an error saying it may have gone through. A rate
    /// limit that refused the call is waited out as `send` does.
    pub(crate) fn send_once(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<Answer> {
        self.attempt(method, path, body, &[], false)
    }

    fn attempt(&self, method: &str, path: &str, body: Option<&Value>, extra: &[(&str, &str)], resend: bool) -> ApiResult<Answer> {
        if let Some(until) = self.holder.as_ref().and_then(held_back_until) {
            return Err(rate_limited(until));
        }

        let url = format!("{}{path}", self.api_url);
        let authorization = self.token.as_ref().map(|token| format!("Bearer {token}"));
        let mut headers = vec![("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28"), ("User-Agent", "team-hub")];
        headers.extend(authorization.as_deref().map(|authorization| ("Authorization", authorization)));
        headers.extend_from_slice(extra);
        let headed = |request: ureq::RequestBuilder<ureq::typestate::WithBody>| {
            headers.iter().fold(request, |request, (name, value)| request.header(*name, *value))
        };
        let headed_bare = |request: ureq::RequestBuilder<ureq::typestate::WithoutBody>| {
            headers.iter().fold(request, |request, (name, value)| request.header(*name, *value))
        };

        for attempt in 1..=ATTEMPTS {
            let empty = Value::Object(Default::default());
            let sent = match method {
                "GET" => headed_bare(self.agent.get(&url)).call(),
                "DELETE" => headed_bare(self.agent.delete(&url)).call(),
                "PUT" => headed(self.agent.put(&url)).send_json(body.unwrap_or(&empty)),
                "PATCH" => headed(self.agent.patch(&url)).send_json(body.unwrap_or(&empty)),
                _ => headed(self.agent.post(&url)).send_json(body.unwrap_or(&empty)),
            };
            let mut response = match sent {
                Ok(response) => response,
                Err(_) if !resend => return Err(ApiError::upstream(UNCONFIRMED)),
                Err(_) if attempt < ATTEMPTS => {
                    std::thread::sleep(Duration::from_millis(300 * u64::from(attempt)));
                    continue;
                }
                Err(error) => return Err(outbound::refusal(&error).unwrap_or_else(|| ApiError::upstream(format!("GitHub is unreachable: {error}")))),
            };
            let status = response.status().as_u16();
            let answered = AnswerHeaders::read(response.headers());

            if let (Some(holder), Some(remaining), Some(reset)) = (&self.holder, answered.remaining, answered.reset) {
                locked(&RATE_LIMITS).insert(holder.clone(), RateLimit { remaining, reset });
            }

            if status == 401 {
                return Err(ApiError::upstream("GitHub rejected the token"));
            }

            // The primary rate limit used up: nothing goes through until it fills up again.
            if (status == 403 || status == 429) && answered.remaining == Some(0) {
                return Err(hold_back(self.holder.as_ref(), answered.reset.unwrap_or_else(|| Utc::now() + ChronoDuration::minutes(1))));
            }

            // A secondary rate limit: wait as long as GitHub asks, unless that is too long.
            if let Some(seconds) = answered.retry_after.filter(|_| status == 403 || status == 429) {
                let wait = Duration::from_secs(seconds);

                if wait > MAX_RETRY_AFTER || attempt == ATTEMPTS {
                    let seconds = i64::try_from(seconds).unwrap_or(i64::MAX).min(MAX_HOLD_BACK_SECONDS);

                    return Err(hold_back(self.holder.as_ref(), Utc::now() + ChronoDuration::seconds(seconds)));
                }

                std::thread::sleep(wait);
                continue;
            }

            if status >= 500 && !resend {
                return Err(ApiError::upstream(UNCONFIRMED));
            }

            if (status == 429 || status >= 500) && attempt < ATTEMPTS {
                std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
                continue;
            }

            let text = response.body_mut().read_to_string().unwrap_or_default();

            return Ok(Answer { status, headers: answered, body: serde_json::from_str(&text).unwrap_or(Value::Null) });
        }

        Err(ApiError::upstream("GitHub kept failing"))
    }

    pub(crate) fn get(&self, path: &str) -> ApiResult<Value> {
        self.request("GET", path, None)
    }

    /// A GET that asks GitHub only for what changed since the answer kept for this holder: a
    /// 304, which costs nothing of the rate limit, hands back the kept answer. A client without
    /// a holder keeps nothing and asks plainly.
    pub(crate) fn get_conditional(&self, path: &str) -> ApiResult<Value> {
        let Some(holder) = &self.holder else { return self.get(path) };
        let key = (holder.clone(), format!("{}{path}", self.api_url));
        // Taken before the call, so the answer cannot be evicted between the 304 and reading it.
        let kept = locked(&ANSWERS).answers.get(&key).map(|answer| (answer.etag.clone(), answer.body.clone()));
        let condition: Vec<(&str, &str)> = kept.iter().map(|(etag, _)| ("If-None-Match", etag.as_str())).collect();
        let answer = self.send("GET", path, None, &condition)?;

        if let (304, Some((_, body))) = (answer.status, kept) {
            return Ok(body);
        }

        refused("GET", path, &answer)?;

        if let (200, Some(etag)) = (answer.status, &answer.headers.etag) {
            let bytes = answer.body.to_string().len();

            locked(&ANSWERS).put(key, etag.clone(), answer.body.clone(), bytes);
        }

        Ok(answer.body)
    }

    /// Creates `branch` from the tip of the default branch and returns the commit it points at.
    pub fn create_branch(&self, full_name: &str, default_branch: &str, branch: &str) -> ApiResult<String> {
        let base = self.get(&format!("/repos/{full_name}/git/ref/heads/{default_branch}"))?;
        let sha = base["object"]["sha"].as_str().ok_or_else(|| ApiError::upstream("GitHub did not say where the default branch is"))?.to_string();

        self.request("POST", &format!("/repos/{full_name}/git/refs"), Some(&json!({ "ref": format!("refs/heads/{branch}"), "sha": sha })))?;

        Ok(sha)
    }

    /// Opens a pull request for a branch that is already on GitHub and returns it as GitHub
    /// describes it.
    pub fn create_pull_request(&self, full_name: &str, new: &NewPullRequest) -> ApiResult<Value> {
        self.request(
            "POST",
            &format!("/repos/{full_name}/pulls"),
            Some(&json!({ "title": new.title, "body": new.body, "head": new.head, "base": new.base, "draft": new.draft })),
        )
    }

    fn review_state(&self, full_name: &str, number: i64, author: Option<&str>) -> ApiResult<(&'static str, bool)> {
        let reviews = self.get_conditional(&format!("/repos/{full_name}/pulls/{number}/reviews?per_page=100"))?;

        Ok(review_state_of(&reviews, author))
    }

    fn check_state(&self, full_name: &str, sha: &str) -> ApiResult<Option<&'static str>> {
        let runs = self.get_conditional(&format!("/repos/{full_name}/commits/{sha}/check-runs?per_page=100"))?;
        let runs = runs["check_runs"].as_array().cloned().unwrap_or_default();

        if runs.is_empty() {
            return Ok(None);
        }

        let states: Vec<CheckState> = runs.iter().map(run_state).collect();

        Ok(Some(if states.contains(&CheckState::Failing) {
            "failing"
        } else if states.contains(&CheckState::Running) {
            "running"
        } else {
            "passing"
        }))
    }

    /// The commits of a pull request, oldest first: every one GitHub lists, which is at most 250.
    pub fn pull_commits(&self, full_name: &str, number: i64) -> ApiResult<Vec<GithubPrCommit>> {
        let mut commits = Vec::new();

        for page in 1..=PR_PAGES {
            let listed = self.get(&format!("/repos/{full_name}/pulls/{number}/commits?per_page=100&page={page}"))?;
            let listed = listed.as_array().cloned().unwrap_or_default();
            let last = listed.len() < 100;

            commits.extend(listed.iter().filter_map(|commit| {
                Some(GithubPrCommit {
                    sha: commit["sha"].as_str()?.to_string(),
                    message: commit["commit"]["message"].as_str().unwrap_or_default().to_string(),
                    author_name: commit["commit"]["author"]["name"].as_str().map(String::from),
                    author_login: commit["author"]["login"].as_str().map(String::from),
                    committed_at: commit["commit"]["author"]["date"].as_str().map(normalize_time),
                    url: commit["html_url"].as_str().unwrap_or_default().to_string(),
                })
            }));

            if last {
                break;
            }
        }

        Ok(commits)
    }

    /// The check runs of a commit, as GitHub lists them, up to 300.
    pub fn check_runs(&self, full_name: &str, sha: &str) -> ApiResult<Vec<GithubCheckRun>> {
        let mut runs = Vec::new();

        for page in 1..=PR_PAGES {
            let listed = self.get(&format!("/repos/{full_name}/commits/{sha}/check-runs?per_page=100&page={page}"))?;
            let listed = listed["check_runs"].as_array().cloned().unwrap_or_default();
            let last = listed.len() < 100;

            runs.extend(listed.iter().map(|run| GithubCheckRun {
                name: run["name"].as_str().unwrap_or_default().to_string(),
                state: run_state(run),
                conclusion: run["conclusion"].as_str().map(String::from),
                url: run["html_url"].as_str().map(String::from),
            }));

            if last {
                break;
            }
        }

        Ok(runs)
    }

    /// The merge methods `full_name` allows and why pull request `number` cannot be merged now, if
    /// it cannot. `allowed` is left false for the caller to set from the person's rights.
    pub fn pull_actions(&self, full_name: &str, number: i64) -> ApiResult<GithubPrActions> {
        let repo = self.get(&format!("/repos/{full_name}"))?;
        let pull = self.get(&format!("/repos/{full_name}/pulls/{number}"))?;

        Ok(GithubPrActions { allowed: false, methods: merge_methods(&repo), blocked: merge_blocker(&pull) })
    }

    /// Merges pull request `number` as `method`, only if its head is still `head_sha`, with the
    /// title GitHub gives a squash itself: "<title> (#n)".
    pub fn merge_pull(&self, full_name: &str, number: i64, title: &str, method: MergeMethod, head_sha: Option<&str>) -> ApiResult<String> {
        let mut body = json!({ "merge_method": method.as_str() });

        if method != MergeMethod::Rebase {
            body["commit_title"] = json!(format!("{title} (#{number})"));
        }

        if let Some(sha) = head_sha {
            body["sha"] = json!(sha);
        }

        let Answer { status, body: answer, .. } = self.send("PUT", &format!("/repos/{full_name}/pulls/{number}/merge"), Some(&body), &[])?;
        let said = answer["message"].as_str().unwrap_or("no details").to_string();

        match status {
            200..=299 => Ok(answer["sha"].as_str().unwrap_or_default().to_string()),
            409 => Err(ApiError::conflict("The pull request got new commits since the page was loaded; look at them first")),
            405 | 422 => Err(ApiError::bad_request(format!("GitHub will not merge it: {said}"))),
            403 => Err(ApiError::upstream("GitHub does not let team-hub merge in this repository; the GitHub App needs write access")),
            _ => Err(ApiError::upstream(format!("GitHub answered {status} to the merge: {said}"))),
        }
    }

    /// Closes (`open` false) or reopens a pull request; returns it as GitHub describes it now.
    pub fn set_pull_state(&self, full_name: &str, number: i64, open: bool) -> ApiResult<Value> {
        self.request("PATCH", &format!("/repos/{full_name}/pulls/{number}"), Some(&json!({ "state": if open { "open" } else { "closed" } })))
    }

    pub fn pull(&self, full_name: &str, number: i64) -> ApiResult<Value> {
        self.get(&format!("/repos/{full_name}/pulls/{number}"))
    }

    /// Deletes a branch. One already gone counts as deleted: a repository that deletes head
    /// branches on merge has done it by the time team-hub asks. A refusal (a protected branch,
    /// also a 422) does not.
    pub fn delete_branch(&self, full_name: &str, branch: &str) -> ApiResult<()> {
        let (method, path) = ("DELETE", format!("/repos/{full_name}/git/refs/heads/{branch}"));
        let Answer { status, body: answer, .. } = self.send(method, &path, None, &[])?;
        let message = answer["message"].as_str().unwrap_or("no details");

        match status {
            200..=299 | 404 => Ok(()),
            422 if message.contains("Reference does not exist") => Ok(()),
            _ => Err(ApiError::upstream(format!("GitHub answered {status} to {method} {path}: {message}"))),
        }
    }

    /// The files a pull request changes, in GitHub's order, with their diffs as far as
    /// `MAX_FILE_PATCH` and `MAX_PATCHES` allow.
    pub fn pull_files(&self, full_name: &str, number: i64) -> ApiResult<GithubPrFiles> {
        let mut listed = Vec::new();
        let mut truncated = false;

        for page in 1..=FILE_PAGES {
            let files = self.get(&format!("/repos/{full_name}/pulls/{number}/files?per_page=100&page={page}"))?;
            let files = files.as_array().cloned().unwrap_or_default();
            let last = files.len() < 100;
            listed.extend(files);

            if last {
                break;
            }

            truncated = page == FILE_PAGES;
        }

        Ok(GithubPrFiles { files: changed_files(&listed), truncated })
    }

    /// Reads a repository's pull requests, branches and recent commits and links them to
    /// issues. What webhooks deliver as it happens, this catches up on.
    pub fn sync_repo(&self, app: &App, repo: &GithubRepo) -> ApiResult<GithubSyncReport> {
        let full_name = &repo.full_name;
        let details = self.get_conditional(&format!("/repos/{full_name}"))?;
        let default_branch = details["default_branch"].as_str().unwrap_or("main").to_string();
        let backfilled = app.read(|connection| {
            Ok(connection.query_row("SELECT pulls_backfilled FROM gh_repo WHERE id = ?1", [repo.id], |row| row.get::<_, bool>(0))?)
        })?;
        let stop_before = pulls_stop(backfilled, repo.last_synced_at.as_deref());
        let mut pulls: Vec<Value> = Vec::new();

        // Newest update first: a sync reads until the pull requests are older than what the
        // previous one saw, or, until the repository's history has been read once, to the end.
        // A page GitHub says has not changed is the kept one, and where to stop is judged on it
        // just as on a fresh one.
        for page in 1..=MAX_PULL_PAGES {
            let batch = self.get_conditional(&format!("/repos/{full_name}/pulls?state=all&sort=updated&direction=desc&per_page=100&page={page}"))?;
            let batch = batch.as_array().cloned().unwrap_or_default();
            let last = batch.len() < 100 || stop_before.is_some_and(|stop| page_reaches(&batch, stop));
            pulls.extend(batch);

            if last {
                break;
            }
        }

        let mut verdicts: Vec<(i64, (&'static str, bool), Option<&'static str>)> = Vec::new();

        for pull in pulls.iter().filter(|pull| pull["state"].as_str() == Some("open")) {
            let Some(number) = pull["number"].as_i64() else { continue };
            let checks = match pull["head"]["sha"].as_str() {
                Some(sha) => self.check_state(full_name, sha)?,
                None => None,
            };

            verdicts.push((number, self.review_state(full_name, number, pull["user"]["login"].as_str())?, checks));
        }

        let mut branches: Vec<Value> = Vec::new();

        for page in 1..=MAX_BRANCH_PAGES {
            let batch =
                self.get_conditional(&format!("/repos/{full_name}/branches?per_page=100&page={page}"))?.as_array().cloned().unwrap_or_default();
            let last = batch.len() < 100;
            branches.extend(batch);

            if last {
                break;
            }
        }

        let since = repo
            .last_synced_at
            .clone()
            .unwrap_or_else(|| (Utc::now() - ChronoDuration::days(BACKFILL_DAYS)).to_rfc3339_opts(SecondsFormat::Secs, true));
        let since = format!("{}Z", &since[..since.len().min(19)]).replace(':', "%3A");
        // Asked plainly: `since` moves with every sync, so no kept answer would ever match.
        let commits = self.get(&format!("/repos/{full_name}/commits?per_page=100&since={since}"))?;
        let commits = commits.as_array().cloned().unwrap_or_default();

        app.write(Actor::system("GitHub"), |tx| {
            let org_id = crate::ingest::repo_org(tx, repo.id)?;
            // A sync takes a while: its organization may have been suspended, or asked to be deleted,
            // since it began, and then nothing it read is stored.
            org_deletion::refuse_if_frozen(tx, org_id)?;
            let projects = project_keys(tx, org_id)?;
            let mut report = GithubSyncReport::default();
            let mut touched: Vec<i64> = Vec::new();

            for pull in &pulls {
                let Some(pull) = NewPull::from_github(pull) else { continue };

                report.pulls += 1;
                touched.extend(upsert_pr(tx, repo.id, full_name, &pull, &projects)?.issues);
            }

            for (number, (review, commented), checks) in &verdicts {
                tx.execute(
                    "UPDATE gh_pr SET review = ?1, commented = ?5, checks = coalesce(?2, checks) WHERE repo_id = ?3 AND number = ?4",
                    (review, checks, repo.id, number, commented),
                )?;
            }

            for branch in &branches {
                let Some(name) = branch["name"].as_str() else { continue };
                let (issues, _) = upsert_branch(tx, repo.id, full_name, name, branch["commit"]["sha"].as_str(), &tx.now, &projects)?;

                report.branches += 1;
                touched.extend(issues);
            }

            let new_commits: Vec<NewCommit> = commits
                .iter()
                .filter_map(|commit| {
                    Some(NewCommit {
                        sha: commit["sha"].as_str()?,
                        message: commit["commit"]["message"].as_str()?,
                        url: commit["html_url"].as_str(),
                        at: commit["commit"]["author"]["date"].as_str().map(normalize_time).unwrap_or_else(now_iso),
                        author: CommitAuthor {
                            name: commit["commit"]["author"]["name"].as_str().map(String::from),
                            login: commit["author"]["login"].as_str().map(String::from),
                            email: commit["commit"]["author"]["email"].as_str().map(String::from),
                        },
                    })
                })
                .collect();
            // A backfill only links: commands in old commit messages are not replayed.
            let (issues, _, stored) = upsert_commits(tx, repo.id, full_name, &new_commits, &projects)?;

            report.commits = stored;
            touched.extend(issues);
            touched.sort_unstable();
            touched.dedup();
            report.linked_issues = touched.len() as i64;

            tx.execute(
                "UPDATE gh_repo SET default_branch = ?1, last_synced_at = ?2, sync_error = NULL, pulls_backfilled = 1 WHERE id = ?3",
                (&default_branch, &tx.now, repo.id),
            )?;
            recompute_all(tx)?;
            tx.emit("github.synced", Some(repo.project_id), None, json!({ "repo": full_name }))?;

            // What other modules were told the repository's default branch is has changed.
            if default_branch != repo.default_branch {
                tx.emit("project.repositories", Some(repo.project_id), None, json!({}))?;
            }

            Ok(report)
        })
    }
}

/// GitHub's refusal of a call as an error; nothing for a 2xx answer.
pub(crate) fn refused(method: &str, path: &str, answer: &Answer) -> ApiResult<()> {
    if (200..300).contains(&answer.status) {
        return Ok(());
    }

    let message = answer.body.get("message").and_then(Value::as_str).unwrap_or("no details");

    Err(ApiError::upstream(format!("GitHub answered {} to {method} {path}: {message}", answer.status)))
}

/// Where a sync may stop reading pull requests: nowhere until the repository's history has been
/// read once, then a while before the previous sync.
fn pulls_stop(backfilled: bool, last_synced_at: Option<&str>) -> Option<DateTime<Utc>> {
    let previous = DateTime::parse_from_rfc3339(last_synced_at.filter(|_| backfilled)?).ok()?;

    Some(previous.with_timezone(&Utc) - ChronoDuration::hours(PULL_OVERLAP_HOURS))
}

/// Whether a page of pull requests, newest update first, reaches back past `stop`: the ones on
/// the next page are older still, and the previous sync saw them.
fn page_reaches(batch: &[Value], stop: DateTime<Utc>) -> bool {
    batch
        .last()
        .and_then(|pull| pull["updated_at"].as_str())
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| at.with_timezone(&Utc) < stop)
}

/// Syncs one repository and records a failure on it instead of losing it. An organization that can
/// only be read now is none: nothing is recorded, and the poll syncs the repository once the
/// organization works again.
pub fn sync_and_record(app: &App, repo: &GithubRepo) -> ApiResult<GithubSyncReport> {
    let outcome = GithubClient::for_repo(app, repo).and_then(|client| client.sync_repo(app, repo));

    if let Some(error) = outcome.as_ref().err().filter(|error| error.code != FROZEN) {
        let _ = app.db.write(|tx| Ok(tx.execute("UPDATE gh_repo SET sync_error = ?1 WHERE id = ?2", (&error.message, repo.id))?));
    }

    outcome
}

/// The merge methods a repository allows, squash first. A repository answer without the
/// settings (a token that may not read them) allows all three, and GitHub has the last word.
fn merge_methods(repo: &Value) -> Vec<MergeMethod> {
    [("allow_squash_merge", MergeMethod::Squash), ("allow_merge_commit", MergeMethod::Merge), ("allow_rebase_merge", MergeMethod::Rebase)]
        .into_iter()
        .filter(|(setting, _)| repo[*setting].as_bool() != Some(false))
        .map(|(_, method)| method)
        .collect()
}

/// Why GitHub would refuse to merge this pull request now, from its `mergeable_state`. "unknown"
/// (GitHub has not worked it out yet) and "unstable" (only checks that are not required fail)
/// do not block: the merge call itself says no if it has to.
fn merge_blocker(pull: &Value) -> Option<String> {
    if pull["state"].as_str() != Some("open") {
        return None;
    }

    if pull["draft"].as_bool() == Some(true) {
        return Some("It is a draft; mark it ready for review on GitHub first".to_string());
    }

    match pull["mergeable_state"].as_str().unwrap_or("unknown") {
        "dirty" => Some("It conflicts with the branch it merges into".to_string()),
        "blocked" => Some("The branch rules ask for something first, such as passing checks or an approving review".to_string()),
        "behind" => Some("The branch is behind the one it merges into, and the rules want it up to date".to_string()),
        _ if pull["mergeable"].as_bool() == Some(false) => Some("GitHub says it cannot be merged".to_string()),
        _ => None,
    }
}

/// GitHub's listed files as team-hub shows them. GitHub leaves `patch` out for a binary or empty
/// file, for a rename without changes and for a diff too large to send; the counts tell them apart.
fn changed_files(listed: &[Value]) -> Vec<GithubPrFile> {
    let mut budget = MAX_PATCHES;

    listed
        .iter()
        .filter_map(|file| {
            let path = file["filename"].as_str()?.to_string();
            let additions = file["additions"].as_i64().unwrap_or(0);
            let deletions = file["deletions"].as_i64().unwrap_or(0);
            let change = match file["status"].as_str().unwrap_or_default() {
                "added" => FileChange::Added,
                "removed" => FileChange::Removed,
                "modified" => FileChange::Modified,
                "renamed" => FileChange::Renamed,
                "copied" => FileChange::Copied,
                "unchanged" => FileChange::Unchanged,
                _ => FileChange::Changed,
            };
            let (patch, omitted) = match file["patch"].as_str() {
                Some(patch) if patch.len() <= MAX_FILE_PATCH && patch.len() <= budget => {
                    budget -= patch.len();
                    (Some(patch.to_string()), None)
                }
                Some(_) => (None, Some(DiffOmission::TooLarge)),
                None if file["changes"].as_i64().unwrap_or(additions + deletions) > 0 => (None, Some(DiffOmission::TooLarge)),
                None if matches!(change, FileChange::Renamed | FileChange::Copied | FileChange::Unchanged) => {
                    (None, Some(DiffOmission::NoContentChange))
                }
                None => (None, Some(DiffOmission::NoTextChanges)),
            };

            Some(GithubPrFile {
                path,
                previous_path: file["previous_filename"].as_str().map(String::from),
                change,
                additions,
                deletions,
                patch,
                omitted,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn reviews(list: &[(&str, &str)]) -> Value {
        Value::Array(list.iter().map(|(login, state)| json!({ "user": { "login": login }, "state": state })).collect())
    }

    #[test]
    fn a_review_that_only_comments_shows_only_when_no_verdict_stands() {
        let state = |list: &[(&str, &str)]| review_state_of(&reviews(list), Some("Author"));

        assert_eq!(state(&[]), ("pending", false));
        assert_eq!(state(&[("b", "COMMENTED")]), ("commented", true), "reviewed with comments alone");
        assert_eq!(state(&[("a", "APPROVED"), ("a", "COMMENTED")]), ("approved", true), "a later comment keeps its author's approval");
        assert_eq!(state(&[("a", "APPROVED"), ("b", "COMMENTED")]), ("approved", true), "nor hides somebody else's");
        assert_eq!(state(&[("b", "COMMENTED"), ("a", "CHANGES_REQUESTED")]), ("changes_requested", true));
        assert_eq!(state(&[("a", "APPROVED"), ("b", "COMMENTED"), ("a", "DISMISSED")]), ("commented", true), "the verdict was dismissed");
        assert_eq!(state(&[("me", "PENDING")]), ("pending", false), "a review not yet submitted");
        assert_eq!(state(&[("author", "COMMENTED")]), ("pending", false), "the author's own comments are no review");
        assert_eq!(state(&[("a", "APPROVED"), ("author", "COMMENTED"), ("a", "DISMISSED")]), ("pending", false));
        assert_eq!(review_state_of(&reviews(&[("author", "COMMENTED")]), None), ("commented", true), "an unknown author: every comment counts");
    }

    #[test]
    fn a_github_address_on_the_servers_own_network_is_refused_and_not_reached() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let error = GithubClient::new(address, Some("ghp_token".to_string()), &Outbound::strict()).get("/user").unwrap_err();

        assert_eq!(error.message, outbound::INTERNAL_ADDRESS);
        assert!(listener.accept().is_err(), "nothing connected");
    }

    /// The e2e module (`scenarios::UNCONFIRMED_BY_GITHUB`) recognises this text on a pull request of
    /// files that failed: it may have been opened, so it is not opened again (TEAM-63).
    #[test]
    fn an_unconfirmed_call_says_so_in_the_words_the_e2e_module_recognises() {
        assert!(UNCONFIRMED.starts_with("GitHub did not confirm it took this, but it may have"));
    }

    #[test]
    fn the_oldest_kept_answers_go_first_when_the_cache_is_full() {
        let mut cache = AnswerCache::default();
        let key = |n: usize| ((PathBuf::from("db"), TokenIdentity::Installation(1)), format!("/page/{n}"));

        for n in 0..=MAX_CACHED_ANSWERS {
            cache.put(key(n), format!("e{n}"), json!(n), 10);
        }

        assert_eq!(cache.answers.len(), MAX_CACHED_ANSWERS);
        assert!(!cache.answers.contains_key(&key(0)) && cache.answers.contains_key(&key(1)));
        assert_eq!(cache.bytes, MAX_CACHED_ANSWERS * 10);

        cache.put(key(1), "again".to_string(), json!(1), MAX_CACHED_BYTES / 4);
        cache.put(key(2), "again".to_string(), json!(2), MAX_CACHED_BYTES / 4);
        cache.put(key(3), "again".to_string(), json!(3), MAX_CACHED_BYTES / 4);
        cache.put(key(4), "again".to_string(), json!(4), MAX_CACHED_BYTES / 4);
        assert!(cache.bytes <= MAX_CACHED_BYTES, "the bodies' size is kept down too");
        assert!(cache.answers.contains_key(&key(4)) && !cache.answers.contains_key(&key(5)), "the oldest made room");
        cache.put(key(9_999), "huge".to_string(), json!(0), MAX_CACHED_BYTES);
        assert!(!cache.answers.contains_key(&key(9_999)), "an answer too large to keep is not kept");
    }

    #[test]
    fn the_history_is_read_to_the_end_until_it_has_been_once() {
        assert_eq!(pulls_stop(false, None), None);
        assert_eq!(pulls_stop(false, Some("2026-11-12T10:00:00Z")), None, "connected before the backfill existed");
        assert_eq!(pulls_stop(true, Some("2026-11-12T10:00:00Z")), Some(at("2026-11-11T10:00:00Z")), "a day of overlap");
        assert_eq!(pulls_stop(true, Some("not a time")), None);
    }

    #[test]
    fn a_page_reaches_back_when_its_oldest_is_older_than_the_stop() {
        let page = |last: &str| vec![json!({ "updated_at": "2026-11-12T09:00:00Z" }), json!({ "updated_at": last })];
        let stop = at("2026-11-11T10:00:00Z");

        assert!(page_reaches(&page("2026-11-11T09:59:59Z"), stop));
        assert!(!page_reaches(&page("2026-11-11T10:00:00Z"), stop));
        assert!(!page_reaches(&[], stop));
    }

    #[test]
    fn a_file_without_a_diff_says_why() {
        let file = |status: &str, changes: i64, patch: Option<&str>| {
            let mut file = json!({ "filename": "src/a.rs", "status": status, "additions": changes, "deletions": 0, "changes": changes });
            if let Some(patch) = patch {
                file["patch"] = json!(patch);
            }
            file
        };
        let listed = [
            file("modified", 1, Some("@@ -1 +1,2 @@\n a\n+b")),
            file("added", 0, None),
            file("renamed", 0, None),
            file("modified", 40_000, None),
            file("modified", 1, Some(&"x".repeat(MAX_FILE_PATCH + 1))),
            file("whatever", 1, Some("@@ -1 +1 @@\n-a\n+b")),
        ];
        let shown: Vec<_> = changed_files(&listed).into_iter().map(|file| (file.change, file.patch.is_some(), file.omitted)).collect();

        assert_eq!(
            shown,
            [
                (FileChange::Modified, true, None),
                (FileChange::Added, false, Some(DiffOmission::NoTextChanges)),
                (FileChange::Renamed, false, Some(DiffOmission::NoContentChange)),
                (FileChange::Modified, false, Some(DiffOmission::TooLarge)),
                (FileChange::Modified, false, Some(DiffOmission::TooLarge)),
                (FileChange::Changed, true, None),
            ]
        );
    }

    #[test]
    fn the_merge_methods_follow_the_repository_settings() {
        assert_eq!(
            merge_methods(&json!({})),
            [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
            "settings not readable: GitHub decides"
        );
        assert_eq!(
            merge_methods(&json!({ "allow_squash_merge": false, "allow_merge_commit": true, "allow_rebase_merge": false })),
            [MergeMethod::Merge]
        );
    }

    #[test]
    fn what_blocks_a_merge_is_said_in_words() {
        let pull = |extra: Value| {
            let mut pull = json!({ "state": "open", "draft": false, "mergeable": true, "mergeable_state": "clean" });
            for (key, value) in extra.as_object().unwrap() {
                pull[key] = value.clone();
            }
            pull
        };

        assert_eq!(merge_blocker(&pull(json!({}))), None);
        assert_eq!(merge_blocker(&pull(json!({ "mergeable_state": "unstable" }))), None, "only checks that are not required fail");
        assert_eq!(merge_blocker(&pull(json!({ "mergeable_state": "unknown", "mergeable": null }))), None, "not worked out yet");
        assert!(merge_blocker(&pull(json!({ "draft": true }))).unwrap().starts_with("It is a draft"));
        assert!(merge_blocker(&pull(json!({ "mergeable_state": "dirty", "mergeable": false }))).unwrap().contains("conflicts"));
        assert!(merge_blocker(&pull(json!({ "mergeable_state": "blocked" }))).unwrap().contains("branch rules"));
        assert!(merge_blocker(&pull(json!({ "mergeable_state": "behind" }))).unwrap().contains("behind"));
        assert_eq!(merge_blocker(&pull(json!({ "state": "closed", "mergeable_state": "dirty" }))), None, "a closed one is not merged anyway");
    }

    #[test]
    fn diffs_stop_being_sent_once_the_page_has_enough() {
        let patch = "y".repeat(MAX_FILE_PATCH);
        let listed: Vec<Value> =
            (0..12).map(|n| json!({ "filename": format!("f{n}"), "status": "modified", "changes": 1, "patch": patch })).collect();
        let sent = changed_files(&listed).iter().filter(|file| file.patch.is_some()).count();

        assert_eq!(sent, MAX_PATCHES / MAX_FILE_PATCH);
    }
}
