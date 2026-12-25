//! Turns what GitHub reports (webhook payloads, and the same shapes read through the API)
//! into rows and links, and says what should happen to the issues involved.

use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, Utc};
use hub_app::db::{query_all, query_one};
use hub_app::services::{org_deletion, suspension};
use hub_app::{ApiError, ApiResult, Tx};
use hub_core::dev::{CodeHost, PrState};
use hub_core::keys::{extract_issue_keys, extract_issue_keys_many, KeyCase};
use hub_core::smart_commits::{closing_keys, parse_smart_commits, partial_keys, SmartCommand};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::drift::recompute_drift;
use crate::model::GithubTrigger;

/// Who wrote a commit, as far as its host told us.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommitAuthor {
    pub name: Option<String>,
    pub login: Option<String>,
    pub email: Option<String>,
}

/// Something to do to an issue because of what happened to its code. Run after the
/// ingesting transaction, each as its own change by its own actor.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Rule { issue_id: Id, trigger: GithubTrigger, closes: bool },
    Smart { issue_id: Id, command: SmartCommand, author: CommitAuthor },
}

#[derive(Debug, Default)]
pub struct Ingested {
    pub outcome: String,
    pub actions: Vec<Action>,
    /// Issues whose development information changed.
    pub touched: Vec<Id>,
}

impl Ingested {
    pub fn ignored(reason: &str) -> Self {
        Self { outcome: format!("ignored: {reason}"), ..Default::default() }
    }

    /// A delivery that changed nothing about issues, with what it did.
    pub fn noted(outcome: &str) -> Self {
        Self { outcome: outcome.to_string(), ..Default::default() }
    }

    fn touch(&mut self, issue_ids: &[Id]) {
        for issue_id in issue_ids {
            if !self.touched.contains(issue_id) {
                self.touched.push(*issue_id);
            }
        }
    }
}

fn text<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(value, |value, key| value.get(key)).and_then(Value::as_str)
}

fn owned(value: &Value, path: &[&str]) -> Option<String> {
    text(value, path).map(String::from)
}

/// Any timestamp GitHub sends, as UTC in the format the rest of the database uses.
pub fn normalize_time(text: &str) -> String {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|_| text.to_string())
}

/// A review as far as its order goes: GitHub's id and when it was submitted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ReviewMark {
    id: Option<i64>,
    at: Option<DateTime<Utc>>,
}

impl ReviewMark {
    /// Whether this review came after `recorded`, the last one applied to the pull request. The
    /// submission time decides: a review's id is given when it is started, so one started early and
    /// submitted late has the lower id. The id breaks a tie within the same instant, and decides
    /// alone when neither review says when it was submitted. When the two cannot be compared (one
    /// says when, the other does not, or an id is missing), the review applies, as it always did.
    fn supersedes(&self, recorded: &ReviewMark) -> bool {
        match (self.at, recorded.at) {
            (Some(at), Some(before)) if at != before => at > before,
            (Some(_), None) | (None, Some(_)) => true,
            _ => match (self.id, recorded.id) {
                (Some(id), Some(before)) => id > before,
                _ => true,
            },
        }
    }
}

/// An RFC 3339 time as an instant, so that `…:00Z` and `…:00.000Z` compare as the same moment.
fn instant(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|at| at.with_timezone(&Utc))
}

/// The keys of the projects of `org_id`: what a repository of that organization says is read for
/// these alone, so that `B-12` in one company's commit never names another company's issue.
pub fn project_keys(connection: &Connection, org_id: Id) -> ApiResult<HashSet<String>> {
    Ok(query_all(connection, "SELECT key FROM project WHERE org_id = ?1", [org_id], |row| row.get::<_, String>(0))?.into_iter().collect())
}

/// The organization of a connected repository: its project's.
pub fn repo_org(connection: &Connection, repo: Id) -> ApiResult<Id> {
    query_one(connection, "SELECT p.org_id FROM gh_repo r JOIN project p ON p.id = r.project_id WHERE r.id = ?1", [repo], |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Repository"))
}

/// Whose a connected repository is, and where its pages are.
struct Place {
    org_id: Id,
    host: CodeHost,
    /// The address of the repository itself.
    url: String,
}

impl Place {
    fn of(connection: &Connection, repo: Id, repo_name: &str) -> ApiResult<Self> {
        query_one(
            connection,
            "SELECT p.org_id, r.host, r.web_url FROM gh_repo r JOIN project p ON p.id = r.project_id WHERE r.id = ?1",
            [repo],
            |row| {
                let web_url: Option<String> = row.get(2)?;

                Ok(Self {
                    org_id: row.get(0)?,
                    host: CodeHost::parse(&row.get::<_, String>(1)?).unwrap_or_default(),
                    url: web_url.unwrap_or_else(|| format!("https://github.com/{repo_name}")),
                })
            },
        )?
        .ok_or_else(|| ApiError::not_found("Repository"))
    }

    fn pull(&self, number: i64) -> String {
        match self.host {
            CodeHost::Github => format!("{}/pull/{number}", self.url),
            CodeHost::Gitlab => format!("{}/-/merge_requests/{number}", self.url),
        }
    }

    fn branch(&self, name: &str) -> String {
        match self.host {
            CodeHost::Github => format!("{}/tree/{name}", self.url),
            CodeHost::Gitlab => format!("{}/-/tree/{name}", self.url),
        }
    }

    fn commit(&self, sha: &str) -> String {
        match self.host {
            CodeHost::Github => format!("{}/commit/{sha}", self.url),
            CodeHost::Gitlab => format!("{}/-/commit/{sha}", self.url),
        }
    }
}

/// The issue of `org_id` with this key, if there is one.
fn issue_by_key(connection: &Connection, org_id: Id, key: &str) -> ApiResult<Option<Id>> {
    query_one(
        connection,
        "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
        (key, org_id),
        |row| row.get(0),
    )
}

/// The repository `full_name` on GitHub connected to a project of `org_id`. A delivery about a repository
/// another organization connected is, for this one, about a repository that is not connected, and
/// one of the same name on another host is not the one GitHub speaks of.
pub fn repo_id(connection: &Connection, org_id: Id, full_name: &str) -> ApiResult<Option<Id>> {
    let Some((owner, name)) = full_name.split_once('/') else { return Ok(None) };

    // A repository of a project that has switched this module off is, for a delivery, not connected.
    let on = hub_app::services::project_modules::on_in_project("github", "r.project_id");

    query_one(
        connection,
        &format!(
            "SELECT r.id FROM gh_repo r JOIN project p ON p.id = r.project_id
             WHERE r.host = 'github' AND r.owner = ?1 AND r.name = ?2 AND p.org_id = ?3 AND {on}"
        ),
        (owner, name, org_id),
        |row| row.get(0),
    )
}

/// Replaces the issues one pull request, branch or commit of a repository of `org_id` is linked
/// to; returns the issues linked before or after.
fn set_refs(connection: &Connection, org_id: Id, kind: &str, ref_id: Id, keys: &[String]) -> ApiResult<Vec<Id>> {
    let mut affected: Vec<Id> =
        query_all(connection, "SELECT issue_id FROM gh_ref WHERE kind = ?1 AND ref_id = ?2", (kind, ref_id), |row| row.get(0))?;
    connection.execute("DELETE FROM gh_ref WHERE kind = ?1 AND ref_id = ?2", (kind, ref_id))?;

    for key in keys {
        if let Some(issue_id) = issue_by_key(connection, org_id, key)? {
            connection.execute("INSERT OR IGNORE INTO gh_ref (issue_id, kind, ref_id) VALUES (?1, ?2, ?3)", (issue_id, kind, ref_id))?;

            if !affected.contains(&issue_id) {
                affected.push(issue_id);
            }
        }
    }

    Ok(affected)
}

fn linked_issues(connection: &Connection, kind: &str, ref_id: Id) -> ApiResult<Vec<Id>> {
    query_all(connection, "SELECT issue_id FROM gh_ref WHERE kind = ?1 AND ref_id = ?2", (kind, ref_id), |row| row.get(0))
}

pub struct UpsertedPr {
    pub id: Id,
    pub issues: Vec<Id>,
    /// Issues the pull request promises to close ("Fixes WEB-12").
    pub closes: Vec<Id>,
    /// Issues the pull request says it delivers only part of: its merge does not finish them.
    pub partly: Vec<Id>,
    pub was_open: bool,
    pub is_new: bool,
    /// The last rule the pull request ran before this delivery (`gh_pr.rules_ran`).
    pub rules_ran: Option<String>,
}

/// A pull request as its host describes it, whichever host that is.
pub struct NewPull<'a> {
    pub number: i64,
    pub title: &'a str,
    pub body: &'a str,
    pub state: PrState,
    pub draft: bool,
    pub author: Option<&'a str>,
    pub head_ref: &'a str,
    pub head_sha: Option<&'a str>,
    pub base_ref: &'a str,
    /// Its page on the host; without one, the address is made from the repository's.
    pub url: Option<&'a str>,
    pub additions: Option<i64>,
    pub deletions: Option<i64>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub merged_at: Option<String>,
    pub closed_at: Option<String>,
}

impl<'a> NewPull<'a> {
    /// As GitHub's API and its webhooks write it; nothing when the number or the title is missing.
    pub fn from_github(pr: &'a Value) -> Option<Self> {
        let merged = pr.get("merged").and_then(Value::as_bool).unwrap_or(false) || text(pr, &["merged_at"]).is_some();
        let time = |path: &[&str]| text(pr, path).map(normalize_time);

        Some(Self {
            number: pr.get("number").and_then(Value::as_i64)?,
            title: text(pr, &["title"])?,
            body: text(pr, &["body"]).unwrap_or(""),
            state: match (merged, text(pr, &["state"])) {
                (true, _) => PrState::Merged,
                (false, Some("closed")) => PrState::Closed,
                _ => PrState::Open,
            },
            draft: pr.get("draft").and_then(Value::as_bool).unwrap_or(false),
            author: text(pr, &["user", "login"]),
            head_ref: text(pr, &["head", "ref"]).unwrap_or(""),
            head_sha: text(pr, &["head", "sha"]),
            base_ref: text(pr, &["base", "ref"]).unwrap_or(""),
            url: text(pr, &["html_url"]),
            additions: pr.get("additions").and_then(Value::as_i64),
            deletions: pr.get("deletions").and_then(Value::as_i64),
            created_at: time(&["created_at"]),
            updated_at: time(&["updated_at"]),
            merged_at: time(&["merged_at"]),
            closed_at: time(&["closed_at"]),
        })
    }
}

/// Stores a pull request as its host describes it and links it to the issues
/// named in its title, its branch, or a closing phrase in its description. A `Partial: KEY — …`
/// line in the description links the issue too and records that only part of it is delivered.
pub fn upsert_pr(connection: &Connection, repo: Id, repo_name: &str, pr: &NewPull, projects: &HashSet<String>) -> ApiResult<UpsertedPr> {
    let NewPull { number, title, body, head_ref, .. } = *pr;
    let place = Place::of(connection, repo, repo_name)?;
    let url = pr.url.map(String::from).unwrap_or_else(|| place.pull(number));
    let previous: Option<(Id, String, Option<String>)> =
        query_one(connection, "SELECT id, state, rules_ran FROM gh_pr WHERE repo_id = ?1 AND number = ?2", (repo, number), |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;

    connection.execute(
        "INSERT INTO gh_pr (repo_id, number, title, body, state, draft, author, head_ref, head_sha, base_ref, url, additions, deletions,
                            created_at, updated_at, merged_at, closed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT (repo_id, number) DO UPDATE SET
            title = excluded.title, body = excluded.body, state = excluded.state, draft = excluded.draft,
            author = coalesce(excluded.author, gh_pr.author), head_ref = excluded.head_ref, base_ref = excluded.base_ref, url = excluded.url,
            checks = CASE WHEN excluded.head_sha IS NOT NULL AND gh_pr.head_sha IS NOT excluded.head_sha THEN NULL ELSE gh_pr.checks END,
            head_sha = coalesce(excluded.head_sha, gh_pr.head_sha),
            additions = coalesce(excluded.additions, gh_pr.additions), deletions = coalesce(excluded.deletions, gh_pr.deletions),
            created_at = coalesce(excluded.created_at, gh_pr.created_at), updated_at = excluded.updated_at,
            merged_at = excluded.merged_at, closed_at = excluded.closed_at",
        rusqlite::params![
            repo,
            number,
            title,
            body,
            pr.state.as_str(),
            pr.draft,
            pr.author,
            head_ref,
            pr.head_sha,
            pr.base_ref,
            url,
            pr.additions,
            pr.deletions,
            pr.created_at,
            pr.updated_at.clone().unwrap_or_else(hub_app::db::now_iso),
            pr.merged_at,
            pr.closed_at,
        ],
    )?;
    let id: Id = connection.query_row("SELECT id FROM gh_pr WHERE repo_id = ?1 AND number = ?2", (repo, number), |row| row.get(0))?;

    let partial = partial_keys(body, projects);
    // A pull request that says it delivers only part of an issue does not close it.
    let closing: Vec<String> =
        closing_keys(&format!("{title}\n{body}"), projects).into_iter().filter(|key| !partial.iter().any(|(known, _)| known == key)).collect();
    let mut keys = extract_issue_keys(title, projects, KeyCase::Exact);

    for key in extract_issue_keys(head_ref, projects, KeyCase::Any)
        .into_iter()
        .chain(closing.iter().cloned())
        .chain(partial.iter().map(|(key, _)| key.clone()))
    {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }

    let issues = set_refs(connection, place.org_id, "pr", id, &keys)?;
    let mut partly = Vec::new();

    for (key, left) in &partial {
        if let Some(issue_id) = issue_by_key(connection, place.org_id, key)? {
            connection.execute("UPDATE gh_ref SET partial = ?3 WHERE kind = 'pr' AND ref_id = ?1 AND issue_id = ?2", (id, issue_id, left))?;
            partly.push(issue_id);
        }
    }

    let mut closes = Vec::new();

    for key in &closing {
        if let Some(issue_id) = issue_by_key(connection, place.org_id, key)? {
            closes.push(issue_id);
        }
    }

    // Closed without merging, however it is learned (a webhook or a sync): a reopening runs the
    // opening rule again.
    connection.execute("UPDATE gh_pr SET rules_ran = NULL WHERE id = ?1 AND state = 'closed'", [id])?;

    Ok(UpsertedPr {
        id,
        issues,
        closes,
        partly,
        was_open: previous.as_ref().is_some_and(|(_, state, _)| state == "open"),
        is_new: previous.is_none(),
        rules_ran: previous.and_then(|(_, _, ran)| ran),
    })
}

/// Stores a branch and links it to the issues its name mentions. Returns the linked issues
/// and whether the branch is new.
pub fn upsert_branch(
    connection: &Connection,
    repo: Id,
    repo_name: &str,
    name: &str,
    sha: Option<&str>,
    at: &str,
    projects: &HashSet<String>,
) -> ApiResult<(Vec<Id>, bool)> {
    let existing: Option<(Id, bool)> =
        query_one(connection, "SELECT id, deleted FROM gh_branch WHERE repo_id = ?1 AND name = ?2", (repo, name), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let place = Place::of(connection, repo, repo_name)?;

    connection.execute(
        "INSERT INTO gh_branch (repo_id, name, sha, url, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (repo_id, name) DO UPDATE SET sha = coalesce(excluded.sha, gh_branch.sha), updated_at = excluded.updated_at, deleted = 0",
        (repo, name, sha, place.branch(name), at),
    )?;
    let id: Id = connection.query_row("SELECT id FROM gh_branch WHERE repo_id = ?1 AND name = ?2", (repo, name), |row| row.get(0))?;
    let issues = set_refs(connection, place.org_id, "branch", id, &extract_issue_keys(name, projects, KeyCase::Any))?;

    Ok((issues, existing.is_none_or(|(_, deleted)| deleted)))
}

pub struct NewCommit<'a> {
    pub sha: &'a str,
    pub message: &'a str,
    pub url: Option<&'a str>,
    pub at: String,
    pub author: CommitAuthor,
}

/// Stores commits and links them to the issues their messages mention. Keys are extracted
/// for all messages at once. Returns the linked issues and, for commits not seen before, the
/// commands their messages carry.
pub fn upsert_commits(
    connection: &Connection,
    repo: Id,
    repo_name: &str,
    commits: &[NewCommit],
    projects: &HashSet<String>,
) -> ApiResult<(Vec<Id>, Vec<Action>, i64)> {
    let messages: Vec<&str> = commits.iter().map(|commit| commit.message).collect();
    let keys = extract_issue_keys_many(&messages, projects, KeyCase::Exact);
    let place = Place::of(connection, repo, repo_name)?;
    let mut touched = Vec::new();
    let mut actions = Vec::new();
    let mut stored = 0;

    for (commit, keys) in commits.iter().zip(keys) {
        if keys.is_empty() {
            continue;
        }

        let known: Option<Id> =
            query_one(connection, "SELECT id FROM gh_commit WHERE repo_id = ?1 AND sha = ?2", (repo, commit.sha), |row| row.get(0))?;
        let url = commit.url.map(String::from).unwrap_or_else(|| place.commit(commit.sha));

        connection.execute(
            "INSERT OR IGNORE INTO gh_commit (repo_id, sha, message, author_name, author_login, author_email, url, committed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (repo, commit.sha, commit.message, &commit.author.name, &commit.author.login, &commit.author.email, url, &commit.at),
        )?;
        let id: Id = connection.query_row("SELECT id FROM gh_commit WHERE repo_id = ?1 AND sha = ?2", (repo, commit.sha), |row| row.get(0))?;

        for issue_id in set_refs(connection, place.org_id, "commit", id, &keys)? {
            if !touched.contains(&issue_id) {
                touched.push(issue_id);
            }
        }

        if known.is_some() {
            continue;
        }

        stored += 1;

        let commands = parse_smart_commits(commit.message, projects);

        if commands.is_empty() || mirrored(connection, repo, place.org_id, commit.sha)? {
            continue;
        }

        for smart in commands {
            let Some(issue_id) = issue_by_key(connection, place.org_id, &smart.key)? else { continue };

            for command in smart.commands {
                actions.push(Action::Smart { issue_id, command, author: commit.author.clone() });
            }
        }
    }

    Ok((touched, actions, stored))
}

/// Whether a commit came to another repository of the organization first, where its commands ran. Between two
/// repositories on GitHub that is not asked.
fn mirrored(connection: &Connection, repo: Id, org_id: Id, sha: &str) -> ApiResult<bool> {
    let found = query_one(
        connection,
        "SELECT 1 FROM gh_repo here, gh_repo r JOIN project p ON p.id = r.project_id JOIN gh_commit c ON c.repo_id = r.id AND c.sha = ?2
         WHERE here.id = ?1 AND r.id != here.id AND p.org_id = ?3 AND 'gitlab' IN (here.host, r.host) LIMIT 1",
        (repo, sha, org_id),
        |_| Ok(()),
    )?;

    Ok(found.is_some())
}

fn check_state(status: Option<&str>, conclusion: Option<&str>) -> Option<&'static str> {
    match (status, conclusion) {
        (_, Some("success" | "neutral" | "skipped")) => Some("passing"),
        (_, Some("failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure" | "error")) => Some("failing"),
        (Some("queued" | "in_progress" | "requested" | "waiting" | "pending"), _) => Some("running"),
        _ => None,
    }
}

/// Sets the check state of the open pull requests whose head is `sha`. A failure is not
/// overwritten by a later success of another suite on the same commit.
fn set_checks(connection: &Connection, repo: Id, sha: &str, state: &str) -> ApiResult<Vec<Id>> {
    let pulls: Vec<(Id, Option<String>)> =
        query_all(connection, "SELECT id, checks FROM gh_pr WHERE repo_id = ?1 AND head_sha = ?2", (repo, sha), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let mut issues = Vec::new();

    for (id, current) in pulls {
        if current.as_deref() == Some("failing") && state == "passing" {
            continue;
        }

        connection.execute("UPDATE gh_pr SET checks = ?1 WHERE id = ?2", (state, id))?;
        issues.extend(linked_issues(connection, "pr", id)?);
    }

    Ok(issues)
}

fn announce(tx: &Tx, issue_id: Id, action: &str, repo_name: &str, pr: &Value) -> ApiResult<()> {
    let project_id: Id = tx.query_row("SELECT project_id FROM issue WHERE id = ?1", [issue_id], |row| row.get(0))?;

    tx.emit(
        "github.pr",
        Some(project_id),
        Some(issue_id),
        json!({ "action": action, "repo": repo_name, "number": pr.get("number"), "title": pr.get("title"), "url": pr.get("html_url") }),
    )
}

/// Handles one webhook delivery for `org_id`: the organization of the installation it came
/// through, or of the person whose action it repeats. Everything it stores is idempotent, so a
/// redelivery changes nothing.
pub fn ingest(tx: &Tx, org_id: Id, event: &str, payload: &Value) -> ApiResult<Ingested> {
    // An organization that is to be deleted (TEAM-63) or suspended (TEAM-178) can only be read.
    if org_deletion::is_frozen(tx, org_id)? {
        let suspended = suspension::of(tx, org_id)?.is_some();

        return Ok(Ingested::ignored(if suspended { "the organization is suspended" } else { "the organization is to be deleted" }));
    }

    if event == "ping" {
        return Ok(Ingested { outcome: "pong".to_string(), ..Default::default() });
    }

    let Some(repo_name) = text(payload, &["repository", "full_name"]) else { return Ok(Ingested::ignored("no repository in the payload")) };
    let Some(repo) = repo_id(tx, org_id, repo_name)? else { return Ok(Ingested::ignored("this repository is not connected to a project")) };
    let projects = project_keys(tx, org_id)?;
    let mut result = Ingested::default();

    tx.execute("UPDATE gh_repo SET last_event_at = ?1 WHERE id = ?2", (&tx.now, repo))?;

    match event {
        "push" => {
            let Some(branch) = text(payload, &["ref"]).and_then(|name| name.strip_prefix("refs/heads/")) else {
                return Ok(Ingested::ignored("not a branch push"));
            };

            if payload.get("deleted").and_then(Value::as_bool).unwrap_or(false) {
                tx.execute("UPDATE gh_branch SET deleted = 1, updated_at = ?1 WHERE repo_id = ?2 AND name = ?3", (&tx.now, repo, branch))?;
                let id: Option<Id> = query_one(tx, "SELECT id FROM gh_branch WHERE repo_id = ?1 AND name = ?2", (repo, branch), |row| row.get(0))?;

                if let Some(id) = id {
                    result.touch(&linked_issues(tx, "branch", id)?);
                }

                result.outcome = format!("branch {branch} deleted");
            } else {
                let (issues, is_new) = upsert_branch(tx, repo, repo_name, branch, text(payload, &["after"]), &tx.now, &projects)?;

                if is_new {
                    result.actions.extend(issues.iter().map(|issue_id| Action::Rule {
                        issue_id: *issue_id,
                        trigger: GithubTrigger::BranchCreated,
                        closes: false,
                    }));
                }

                result.touch(&issues);

                let empty = Vec::new();
                let commits: Vec<NewCommit> = payload
                    .get("commits")
                    .and_then(Value::as_array)
                    .unwrap_or(&empty)
                    .iter()
                    .filter_map(|commit| {
                        Some(NewCommit {
                            sha: text(commit, &["id"])?,
                            message: text(commit, &["message"])?,
                            url: text(commit, &["url"]),
                            at: text(commit, &["timestamp"]).map(normalize_time).unwrap_or_else(|| tx.now.clone()),
                            author: CommitAuthor {
                                name: owned(commit, &["author", "name"]),
                                login: owned(commit, &["author", "username"]),
                                email: owned(commit, &["author", "email"]),
                            },
                        })
                    })
                    .collect();
                let (issues, actions, stored) = upsert_commits(tx, repo, repo_name, &commits, &projects)?;

                result.touch(&issues);
                result.actions.extend(actions);
                result.outcome = format!("branch {branch}: {stored} new commits linked");
            }
        }
        "create" | "delete" => {
            if text(payload, &["ref_type"]) != Some("branch") {
                return Ok(Ingested::ignored("not a branch"));
            }

            let Some(branch) = text(payload, &["ref"]) else { return Ok(Ingested::ignored("no branch name")) };

            if event == "create" {
                let (issues, is_new) = upsert_branch(tx, repo, repo_name, branch, None, &tx.now, &projects)?;

                if is_new {
                    result.actions.extend(issues.iter().map(|issue_id| Action::Rule {
                        issue_id: *issue_id,
                        trigger: GithubTrigger::BranchCreated,
                        closes: false,
                    }));
                }

                result.touch(&issues);
                result.outcome = format!("branch {branch} created");
            } else {
                tx.execute("UPDATE gh_branch SET deleted = 1, updated_at = ?1 WHERE repo_id = ?2 AND name = ?3", (&tx.now, repo, branch))?;
                let id: Option<Id> = query_one(tx, "SELECT id FROM gh_branch WHERE repo_id = ?1 AND name = ?2", (repo, branch), |row| row.get(0))?;

                if let Some(id) = id {
                    result.touch(&linked_issues(tx, "branch", id)?);
                }

                result.outcome = format!("branch {branch} deleted");
            }
        }
        "pull_request" => {
            let action = text(payload, &["action"]).unwrap_or("");
            let Some(pr) = payload.get("pull_request") else { return Ok(Ingested::ignored("no pull request in the payload")) };
            let Some(new) = NewPull::from_github(pr) else { return Ok(Ingested::ignored("incomplete pull request")) };
            let stored = upsert_pr(tx, repo, repo_name, &new, &projects)?;
            let merged = pr.get("merged").and_then(Value::as_bool).unwrap_or(false);
            let draft = pr.get("draft").and_then(Value::as_bool).unwrap_or(false);
            // A rule runs once per opening and once per merge: team-hub records what it did itself
            // on GitHub (opening, merging, reopening) before GitHub's own webhook about it arrives.
            // A sync that stored the new state first runs no rule, so it does not count.
            let ran = stored.rules_ran.as_deref();
            let trigger = match action {
                "opened" | "reopened" if !draft && ran != Some("opened") => Some(GithubTrigger::PrOpened),
                "ready_for_review" => Some(GithubTrigger::PrOpened),
                "closed" if merged && ran != Some("merged") => Some(GithubTrigger::PrMerged),
                _ => None,
            };

            match trigger {
                Some(GithubTrigger::PrOpened) => tx.execute("UPDATE gh_pr SET rules_ran = 'opened' WHERE id = ?1", [stored.id])?,
                Some(GithubTrigger::PrMerged) => tx.execute("UPDATE gh_pr SET rules_ran = 'merged' WHERE id = ?1", [stored.id])?,
                _ => 0,
            };

            if action == "converted_to_draft" || action == "synchronize" {
                // New commits invalidate an earlier verdict only on GitHub's say-so; leave the review as it is.
            }

            if let Some(trigger) = trigger {
                for issue_id in &stored.issues {
                    if trigger != GithubTrigger::PrMerged || !stored.partly.contains(issue_id) {
                        result.actions.push(Action::Rule { issue_id: *issue_id, trigger, closes: stored.closes.contains(issue_id) });
                    }

                    announce(tx, *issue_id, if trigger == GithubTrigger::PrMerged { "merged" } else { "opened" }, repo_name, pr)?;
                }
            }

            result.touch(&stored.issues);
            result.outcome = format!("pull request #{} {action}", pr.get("number").and_then(Value::as_i64).unwrap_or(0));
        }
        "pull_request_review" => {
            let Some(pr) = payload.get("pull_request") else { return Ok(Ingested::ignored("no pull request in the payload")) };
            let Some(new) = NewPull::from_github(pr) else { return Ok(Ingested::ignored("incomplete pull request")) };
            let stored = upsert_pr(tx, repo, repo_name, &new, &projects)?;
            result.touch(&stored.issues);
            result.outcome = "review recorded".to_string();

            let verdict = match (text(payload, &["action"]), text(payload, &["review", "state"]).map(str::to_lowercase).as_deref()) {
                (Some("submitted"), Some("approved")) => Some(("approved", GithubTrigger::PrApproved)),
                (Some("submitted"), Some("changes_requested")) => Some(("changes_requested", GithubTrigger::ChangesRequested)),
                (Some("submitted"), Some("commented")) => {
                    // A review that only comments is no verdict (TEAM-127): it shows only while no
                    // verdict is recorded, runs no rule, and leaves the recorded review's id and
                    // time alone, so a verdict submitted before it but delivered after it still
                    // applies, and dismissing that verdict still finds it. Kept in `commented` even
                    // under a verdict, so the pull request shows it once that verdict is dismissed.
                    // The author commenting on their own pull request is no review at all.
                    let reviewer = text(payload, &["review", "user", "login"]);
                    let author = text(pr, &["user", "login"]);

                    if reviewer.is_some_and(|reviewer| author.is_some_and(|author| author.eq_ignore_ascii_case(reviewer))) {
                        result.outcome = "the author's own comments".to_string();
                    } else {
                        tx.execute(
                            "UPDATE gh_pr SET commented = 1, review = CASE WHEN review IS NULL OR review = 'pending' THEN 'commented' ELSE review END WHERE id = ?1",
                            [stored.id],
                        )?;
                    }

                    None
                }
                (Some("dismissed"), _) => {
                    // Only dismissing the review whose verdict is recorded takes that verdict away; a
                    // late dismissal of an older review leaves a newer one alone.
                    let recorded: Option<i64> = query_one(tx, "SELECT review_id FROM gh_pr WHERE id = ?1", [stored.id], |row| row.get(0))?.flatten();

                    match (payload["review"]["id"].as_i64(), recorded) {
                        (Some(dismissed), Some(recorded)) if dismissed != recorded => result.outcome = "another review dismissed".to_string(),
                        _ => {
                            // Only a verdict can be dismissed: a comment review seen on the pull request, before
                            // the verdict or under it, shows again.
                            tx.execute(
                                "UPDATE gh_pr SET review = CASE WHEN commented OR review = 'commented' THEN 'commented' ELSE 'pending' END WHERE id = ?1",
                                [stored.id],
                            )?;
                        }
                    }

                    None
                }
                _ => None,
            };

            if let Some((review, trigger)) = verdict {
                let incoming = ReviewMark { id: payload["review"]["id"].as_i64(), at: text(payload, &["review", "submitted_at"]).and_then(instant) };
                let (recorded_id, recorded_at): (Option<i64>, Option<String>) =
                    query_one(tx, "SELECT review_id, review_at FROM gh_pr WHERE id = ?1", [stored.id], |row| Ok((row.get(0)?, row.get(1)?)))?
                        .unwrap_or_default();
                let recorded = ReviewMark { id: recorded_id, at: recorded_at.as_deref().and_then(instant) };

                // The same review again (team-hub took it in when it was sent, or a redelivery)
                // changes nothing, and a review older than the one recorded does not overwrite it.
                let repeated = incoming.id.is_some() && incoming.id == recorded.id;

                if !repeated && !incoming.supersedes(&recorded) {
                    result.outcome = "older review ignored".to_string();
                } else if !repeated {
                    let at = incoming.at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true));
                    tx.execute("UPDATE gh_pr SET review = ?1, review_id = ?3, review_at = ?4 WHERE id = ?2", (review, stored.id, incoming.id, at))?;
                    result.actions.extend(stored.issues.iter().map(|issue_id| Action::Rule { issue_id: *issue_id, trigger, closes: false }));
                }
            }
        }
        "check_suite" | "workflow_run" | "check_run" => {
            let subject = &payload[event];
            let Some(sha) = text(subject, &["head_sha"]) else { return Ok(Ingested::ignored("no commit in the payload")) };

            match check_state(text(subject, &["status"]), text(subject, &["conclusion"])) {
                Some(state) => {
                    result.touched = set_checks(tx, repo, sha, state)?;
                    result.outcome = format!("checks {state}");
                }
                None => return Ok(Ingested::ignored("check state not understood")),
            }
        }
        "status" => {
            let Some(sha) = text(payload, &["sha"]) else { return Ok(Ingested::ignored("no commit in the payload")) };
            let state = match text(payload, &["state"]) {
                Some("success") => "passing",
                Some("failure" | "error") => "failing",
                _ => "running",
            };

            result.touched = set_checks(tx, repo, sha, state)?;
            result.outcome = format!("checks {state}");
        }
        _ => return Ok(Ingested::ignored("event not handled")),
    }

    recompute_drift(tx, &result.touched)?;

    for issue_id in &result.touched {
        let project_id: Id = tx.query_row("SELECT project_id FROM issue WHERE id = ?1", [issue_id], |row| row.get(0))?;
        tx.emit("github.updated", Some(project_id), Some(*issue_id), json!({ "repo": repo_name }))?;
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(id: Option<i64>, at: Option<&str>) -> ReviewMark {
        ReviewMark { id, at: at.and_then(instant) }
    }

    #[test]
    fn a_review_supersedes_the_recorded_one_only_when_it_came_later() {
        let recorded = mark(Some(10), Some("2026-12-08T10:00:00Z"));

        assert!(mark(Some(11), Some("2026-12-08T10:00:05Z")).supersedes(&recorded));
        assert!(!mark(Some(9), Some("2026-12-08T09:59:00Z")).supersedes(&recorded), "submitted earlier, delivered later");
        assert!(mark(Some(4), Some("2026-12-08T10:01:00Z")).supersedes(&recorded), "started early, submitted later: the time decides, not the id");
        assert!(!mark(Some(40), Some("2026-12-08T09:00:00Z")).supersedes(&recorded), "started later, submitted earlier");
        assert!(mark(Some(11), Some("2026-12-08T10:00:00.000Z")).supersedes(&recorded), "the same instant written another way: the id breaks the tie");
        assert!(!mark(Some(9), Some("2026-12-08T12:00:00+02:00")).supersedes(&recorded), "the same instant in another zone");
    }

    #[test]
    fn a_review_that_cannot_be_compared_applies_as_before() {
        assert!(mark(Some(1), Some("2026-12-08T10:00:00Z")).supersedes(&ReviewMark::default()), "nothing recorded yet");
        assert!(mark(Some(1), Some("2026-12-08T10:00:00Z")).supersedes(&mark(Some(50), None)), "recorded before the time was kept");
        assert!(mark(Some(1), None).supersedes(&mark(Some(50), Some("2026-12-08T10:00:00Z"))));
        assert!(mark(None, None).supersedes(&mark(Some(50), None)), "no id and no time");
        assert!(mark(Some(51), None).supersedes(&mark(Some(50), None)), "without times the id decides");
        assert!(!mark(Some(49), None).supersedes(&mark(Some(50), None)));
    }
}
