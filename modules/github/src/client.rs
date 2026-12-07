//! The GitHub REST client: backfilling a repository through the API and creating branches.
//! Everything here blocks on the network, so it runs on a plain thread, never on the worker pool.

use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_app::app::get_setting;
use hub_app::db::now_iso;
use hub_app::secrets::{get_secret, secret_hint};
use hub_app::services::orgs::{project_org, FIRST_ORG};
use hub_app::{Actor, ApiError, ApiResult, App};
use hub_core::dev::CheckState;
use hub_core::Id;
use serde_json::{json, Value};

use crate::drift::recompute_all;
use crate::ingest::{normalize_time, project_keys, upsert_branch, upsert_commits, upsert_pr, CommitAuthor, NewCommit};
use crate::model::{
    DiffOmission, FileChange, GithubCheckRun, GithubPrActions, GithubPrCommit, GithubPrFile, GithubPrFiles, GithubRepo, GithubSyncReport, MergeMethod,
};

pub const DEFAULT_API_URL: &str = "https://api.github.com";
pub const API_URL_SETTING: &str = "github:api_url";
pub const TOKEN_SECRET: &str = "github.token";

/// Whether the instance's own token may call GitHub for a repository of `org_id`. It was pasted
/// before there were organizations and reaches whatever its owner can, so it serves organization
/// 1 alone until TEAM-68 replaces it with installation tokens.
pub fn instance_token_serves(org_id: Id) -> bool {
    org_id == FIRST_ORG
}

/// Whether team-hub can call GitHub for this repository: through an installation of its
/// organization that reaches it, or with the instance's token where that serves.
pub fn can_call(connection: &rusqlite::Connection, repo: &GithubRepo) -> ApiResult<bool> {
    let org_id = project_org(connection, repo.project_id)?;
    let (owner, name) = repo.full_name.split_once('/').unwrap_or_default();

    Ok(crate::app::installation_for(connection, org_id, owner, name)?.is_some()
        || (instance_token_serves(org_id) && secret_hint(connection, TOKEN_SECRET)?.is_some()))
}
pub const WEBHOOK_SECRET: &str = "github.webhook_secret";

const ATTEMPTS: u32 = 3;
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

pub struct GithubClient {
    agent: ureq::Agent,
    api_url: String,
    /// Sent as a bearer token; none for the few calls GitHub takes without one.
    token: Option<String>,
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

impl GithubClient {
    pub fn new(api_url: String, token: Option<String>) -> Self {
        let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build();

        Self { agent: ureq::Agent::new_with_config(config), api_url, token }
    }

    /// The instance's own token, pasted by an administrator.
    pub fn from_app(app: &App) -> ApiResult<Self> {
        let token = app
            .read(|connection| get_secret(connection, &app.config.secret_key, TOKEN_SECRET))?
            .ok_or_else(|| ApiError::conflict("No GitHub token is configured (Settings → GitHub)"))?;

        Ok(Self::new(api_url(app)?, Some(token)))
    }

    /// For a repository: the token of an installation of the repository's organization that
    /// reaches it, otherwise the instance's token where that serves (`instance_token_serves`).
    pub fn for_repo(app: &App, repo: &GithubRepo) -> ApiResult<Self> {
        let (owner, name) = repo.full_name.split_once('/').unwrap_or_default();
        let (org_id, installation) = app.read(|connection| {
            let org_id = project_org(connection, repo.project_id)?;

            Ok((org_id, crate::app::installation_for(connection, org_id, owner, name)?))
        })?;

        match installation {
            Some(installation) => Ok(Self::new(api_url(app)?, Some(crate::app::installation_token(app, installation)?))),
            None if instance_token_serves(org_id) => Self::from_app(app),
            None => Err(ApiError::conflict(format!("No GitHub App installation of this organization reaches {}", repo.full_name))),
        }
    }

    pub(crate) fn request(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<Value> {
        let (status, value) = self.send(method, path, body)?;

        if !(200..300).contains(&status) {
            let message = value.get("message").and_then(Value::as_str).unwrap_or("no details");

            return Err(ApiError::upstream(format!("GitHub answered {status} to {method} {path}: {message}")));
        }

        Ok(value)
    }

    /// Sends one call and returns GitHub's status and answer, whatever the status; only an
    /// unreachable GitHub, a rejected token or GitHub failing on every attempt is an error.
    pub(crate) fn send(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<(u16, Value)> {
        let url = format!("{}{path}", self.api_url);
        let authorization = self.token.as_ref().map(|token| format!("Bearer {token}"));
        let headed = |request: ureq::RequestBuilder<ureq::typestate::WithBody>| {
            let request =
                request.header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28").header("User-Agent", "team-hub");

            match &authorization {
                Some(authorization) => request.header("Authorization", authorization),
                None => request,
            }
        };
        let headed_bare = |request: ureq::RequestBuilder<ureq::typestate::WithoutBody>| {
            let request =
                request.header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28").header("User-Agent", "team-hub");

            match &authorization {
                Some(authorization) => request.header("Authorization", authorization),
                None => request,
            }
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
                Err(_) if attempt < ATTEMPTS => {
                    std::thread::sleep(Duration::from_millis(300 * u64::from(attempt)));
                    continue;
                }
                Err(error) => return Err(ApiError::upstream(format!("GitHub is unreachable: {error}"))),
            };
            let status = response.status().as_u16();

            if status == 401 {
                return Err(ApiError::upstream("GitHub rejected the token"));
            }

            if (status == 429 || status >= 500) && attempt < ATTEMPTS {
                std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
                continue;
            }

            let text = response.body_mut().read_to_string().unwrap_or_default();

            return Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)));
        }

        Err(ApiError::upstream("GitHub kept failing"))
    }

    pub(crate) fn get(&self, path: &str) -> ApiResult<Value> {
        self.request("GET", path, None)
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

    fn review_state(&self, full_name: &str, number: i64) -> ApiResult<&'static str> {
        let reviews = self.get(&format!("/repos/{full_name}/pulls/{number}/reviews?per_page=100"))?;
        let mut latest: Vec<(String, String)> = Vec::new();

        for review in reviews.as_array().into_iter().flatten() {
            let (Some(login), Some(state)) = (review["user"]["login"].as_str(), review["state"].as_str()) else { continue };

            if state != "APPROVED" && state != "CHANGES_REQUESTED" && state != "DISMISSED" {
                continue;
            }

            latest.retain(|(user, _)| user != login);
            latest.push((login.to_string(), state.to_string()));
        }

        Ok(if latest.iter().any(|(_, state)| state == "CHANGES_REQUESTED") {
            "changes_requested"
        } else if latest.iter().any(|(_, state)| state == "APPROVED") {
            "approved"
        } else {
            "pending"
        })
    }

    fn check_state(&self, full_name: &str, sha: &str) -> ApiResult<Option<&'static str>> {
        let runs = self.get(&format!("/repos/{full_name}/commits/{sha}/check-runs?per_page=100"))?;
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

        let (status, answer) = self.send("PUT", &format!("/repos/{full_name}/pulls/{number}/merge"), Some(&body))?;
        let said = answer["message"].as_str().unwrap_or("no details").to_string();

        match status {
            200..=299 => Ok(answer["sha"].as_str().unwrap_or_default().to_string()),
            409 => Err(ApiError::conflict("The pull request got new commits since the page was loaded; look at them first")),
            405 | 422 => Err(ApiError::bad_request(format!("GitHub will not merge it: {said}"))),
            403 => Err(ApiError::upstream("GitHub does not let team-hub merge in this repository; the GitHub App or token needs write access")),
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
        let (status, answer) = self.send(method, &path, None)?;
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
        let details = self.get(&format!("/repos/{full_name}"))?;
        let default_branch = details["default_branch"].as_str().unwrap_or("main").to_string();
        let backfilled = app.read(|connection| {
            Ok(connection.query_row("SELECT pulls_backfilled FROM gh_repo WHERE id = ?1", [repo.id], |row| row.get::<_, bool>(0))?)
        })?;
        let stop_before = pulls_stop(backfilled, repo.last_synced_at.as_deref());
        let mut pulls: Vec<Value> = Vec::new();

        // Newest update first: a sync reads until the pull requests are older than what the
        // previous one saw, or, until the repository's history has been read once, to the end.
        for page in 1..=MAX_PULL_PAGES {
            let batch = self.get(&format!("/repos/{full_name}/pulls?state=all&sort=updated&direction=desc&per_page=100&page={page}"))?;
            let batch = batch.as_array().cloned().unwrap_or_default();
            let last = batch.len() < 100 || stop_before.is_some_and(|stop| page_reaches(&batch, stop));
            pulls.extend(batch);

            if last {
                break;
            }
        }

        let mut verdicts: Vec<(i64, &'static str, Option<&'static str>)> = Vec::new();

        for pull in pulls.iter().filter(|pull| pull["state"].as_str() == Some("open")) {
            let Some(number) = pull["number"].as_i64() else { continue };
            let checks = match pull["head"]["sha"].as_str() {
                Some(sha) => self.check_state(full_name, sha)?,
                None => None,
            };

            verdicts.push((number, self.review_state(full_name, number)?, checks));
        }

        let mut branches: Vec<Value> = Vec::new();

        for page in 1..=MAX_BRANCH_PAGES {
            let batch = self.get(&format!("/repos/{full_name}/branches?per_page=100&page={page}"))?.as_array().cloned().unwrap_or_default();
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
        let commits = self.get(&format!("/repos/{full_name}/commits?per_page=100&since={since}"))?;
        let commits = commits.as_array().cloned().unwrap_or_default();

        app.write(Actor::system("GitHub"), |tx| {
            let projects = project_keys(tx, crate::ingest::repo_org(tx, repo.id)?)?;
            let mut report = GithubSyncReport::default();
            let mut touched: Vec<i64> = Vec::new();

            for pull in &pulls {
                if let Some(stored) = upsert_pr(tx, repo.id, full_name, pull, &projects)? {
                    report.pulls += 1;
                    touched.extend(stored.issues);
                }
            }

            for (number, review, checks) in &verdicts {
                tx.execute(
                    "UPDATE gh_pr SET review = ?1, checks = coalesce(?2, checks) WHERE repo_id = ?3 AND number = ?4",
                    (review, checks, repo.id, number),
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

/// Syncs one repository and records a failure on it instead of losing it.
pub fn sync_and_record(app: &App, repo: &GithubRepo) -> ApiResult<GithubSyncReport> {
    let outcome = GithubClient::for_repo(app, repo).and_then(|client| client.sync_repo(app, repo));

    if let Err(error) = &outcome {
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
