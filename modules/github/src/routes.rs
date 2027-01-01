use axum::extract::{Path, State};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use hmac::{Hmac, Mac};
use hub_app::access::{project_access, project_access_by_id, ProjectAccess};
use hub_app::app::set_setting;
use hub_app::auth::RunnerOrMember;
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::audit::{self, Target};
use hub_app::services::issues::{issue_access, rows_by_ids};
use hub_app::services::projects::branch_pattern;
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::dev::{CodeHost, PrState};
use hub_core::keys::branch_name;
use hub_core::templates::REVIEW_STATUS;
use hub_core::{AuditKind, Id, IssueRow};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::Sha256;

use crate::actions::run_actions;
use crate::app_routes;
use crate::client::{api_url, as_person_fits, can_call, clean_api_url, sync_and_record, GithubClient, NewPullRequest, API_URL_SETTING};
use crate::conversation;
use crate::drift::{recompute_drift, recompute_project};
use crate::ingest::{ingest, project_keys, upsert_branch, Action};
use crate::link;
use crate::replies;
use crate::model::{
    id_list, issue_branches, issue_commits, issue_pulls, partial_notes, project_repos, project_rules, pulls_where, repo_by_id, status_fixes,
    stored_drift, GithubDelivery, GithubDriftItem, GithubIssuePanel, GithubMerged, GithubPrActions, GithubPrDetail, GithubPrFiles, GithubProjectCode,
    GithubRepo, GithubRepoRef, GithubRule, GithubSettings, GithubSyncReport, GithubTrigger, MergeInput, PullStateInput,
};

type Reply<T> = ApiResult<Json<T>>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/settings", get(get_settings).put(put_settings))
        .route("/deliveries", get(deliveries))
        .route("/projects/{key}", get(project_code))
        .route("/projects/{key}/repos", post(add_repo))
        .route("/projects/{key}/repo-suggestions", get(repo_suggestions))
        .route("/projects/{key}/rules", put(set_rules))
        .route("/repos/{id}", delete(remove_repo))
        .route("/repos/{id}/sync", post(sync_repo))
        .route("/pulls/{id}", get(pull_detail))
        .route("/pulls/{id}/files", get(pull_files))
        .route("/pulls/{id}/conversation", get(conversation::pull_conversation))
        .route("/pulls/{id}/comments", post(replies::comment_on_pull))
        .route("/pulls/{id}/reviews", post(replies::review_pull))
        .route("/pulls/{id}/merge", post(merge_pull))
        .route("/pulls/{id}/state", post(set_pull_state))
        .route("/issues/{key}/branch", post(create_branch))
        .route("/issues/{key}/pull-request", post(create_pull_request))
        .route("/app", get(app_routes::get_app).delete(app_routes::remove_app))
        .route("/app/manifest", post(app_routes::create_manifest))
        .route("/app/installations/{id}/refresh", post(app_routes::refresh_installation))
        .route("/app/installations/{id}/finish", post(app_routes::finish_installation))
        .route("/app/installations/{id}", delete(app_routes::disconnect_installation))
        .route("/me/link", get(link::get_link).post(link::start_link).delete(link::remove_link))
}

pub fn hooks() -> Router<App> {
    Router::new()
        .route("/app/events", post(app_routes::app_events))
        .route("/app/created", get(app_routes::app_created))
        .route("/app/setup", get(app_routes::app_setup))
        .route("/app/authorized", get(app_routes::app_authorized))
}

fn settings(connection: &Connection) -> ApiResult<GithubSettings> {
    Ok(GithubSettings {
        api_url: hub_app::app::get_setting::<String>(connection, API_URL_SETTING)?.unwrap_or_else(|| crate::client::DEFAULT_API_URL.to_string()),
    })
}

/// The GitHub App's registration and the address of GitHub are the instance's, not an
/// organization's: only the instance's administrator changes them (TEAM-62), whichever
/// organization they act in.
pub fn require_operator(user: &AuthUser) -> ApiResult<()> {
    user.require_operator()
}

async fn get_settings(State(app): State<App>, user: AuthUser) -> Reply<GithubSettings> {
    if !user.is_owner() {
        require_operator(&user)?;
    }

    app.run(|app| app.read(settings)).await.map(Json)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SettingsInput {
    api_url: Option<String>,
}

async fn put_settings(State(app): State<App>, user: AuthUser, Json(input): Json<SettingsInput>) -> Reply<GithubSettings> {
    require_operator(&user)?;

    app.run(move |app| {
        // Checked before the transaction: it may wait for the name to be looked up.
        let api_url = input.api_url.as_deref().filter(|url| !url.trim().is_empty()).map(clean_api_url).transpose()?;

        if let Some(url) = &api_url {
            app.config.outbound.check_url(url)?;
        }

        app.db.write(|tx| {
            if let Some(url) = &api_url {
                set_setting(tx, API_URL_SETTING, url)?;
            }

            settings(tx)
        })
    })
    .await
    .map(Json)
}

/// The deliveries read for the organization. Those that belong to none (a ping, an installation
/// nobody has claimed yet) are shown to nobody; an installation's become the organization's that
/// claims it.
async fn deliveries(State(app): State<App>, user: AuthUser) -> Reply<Vec<GithubDelivery>> {
    user.require_owner()?;

    app.run(move |app| {
        app.read(|connection| {
            let sql = "SELECT id, event, repo, received_at, outcome, detail FROM gh_delivery
                       WHERE org_id = ?1 ORDER BY id DESC LIMIT 50";

            query_all(connection, sql, [user.org], |row| {
                Ok(GithubDelivery {
                    id: row.get(0)?,
                    event: row.get(1)?,
                    repo: row.get(2)?,
                    received_at: row.get(3)?,
                    outcome: row.get(4)?,
                    detail: row.get(5)?,
                })
            })
        })
    })
    .await
    .map(Json)
}

fn load_project_code(app: &App, connection: &Connection, user: &AuthUser, key: &str) -> ApiResult<GithubProjectCode> {
    let access = project_access(connection, user, key)?;
    let project_id = access.id;
    let pulls = pulls_where(
        connection,
        &format!(
            "(r.project_id = {project_id} OR p.id IN (SELECT f.ref_id FROM gh_ref f JOIN issue i ON i.id = f.issue_id
                                                       WHERE f.kind = 'pr' AND i.project_id = {project_id}))
             AND (p.state = 'open' OR p.updated_at >= datetime('now', '-30 days'))"
        ),
        200,
    )?;
    let drifting: Vec<Id> = query_all(
        connection,
        "SELECT DISTINCT d.issue_id FROM gh_drift d JOIN issue i ON i.id = d.issue_id WHERE i.project_id = ?1",
        [project_id],
        |row| row.get(0),
    )?;
    let kinds = stored_drift(connection, &drifting)?;
    let mut remaining = partial_notes(connection, &drifting)?;
    let mut fixes = status_fixes(connection, &drifting)?;
    let rows: Vec<IssueRow> = rows_by_ids(app, connection, &drifting)?;

    let repos = project_repos(connection, project_id)?;
    let can_sync = repos.iter().map(|repo| can_call(connection, repo)).collect::<ApiResult<Vec<_>>>()?.contains(&true);

    Ok(GithubProjectCode {
        repos,
        rules: project_rules(connection, project_id)?,
        pulls,
        drift: rows
            .into_iter()
            .map(|issue| GithubDriftItem {
                kinds: kinds.get(&issue.id).cloned().unwrap_or_default(),
                remaining: remaining.remove(&issue.id).unwrap_or_default(),
                fix: fixes.remove(&issue.id),
                issue,
            })
            .collect(),
        can_admin: access.require_admin().is_ok(),
        can_sync,
    })
}

async fn project_code(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(key): Path<String>) -> Reply<GithubProjectCode> {
    user.require_agent_runs()?;
    app.run(move |app| app.read(|connection| load_project_code(app, connection, &user, &key))).await.map(Json)
}

/// One pull request with its description, and its commits and check runs read from GitHub.
/// Whoever sees the project of its repository sees it. When GitHub cannot be asked (no installation
/// reaches the repository, unreachable), the stored part comes back with `commitsError` and `checksError` saying why.
async fn pull_detail(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<GithubPrDetail> {
    let (mut detail, repo, head_sha, can_edit) = app
        .run(move |app| {
            app.read(|connection| {
                let stored: Option<(Id, String, Option<String>)> =
                    query_one(connection, "SELECT repo_id, body, head_sha FROM gh_pr WHERE id = ?1", [id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?;
                let (repo_id, body, head_sha) = stored.ok_or_else(|| ApiError::not_found("Pull request"))?;
                let repo = repo_by_id(connection, repo_id)?.ok_or_else(|| ApiError::not_found("Pull request"))?;
                let can_edit =
                    project_access_by_id(connection, &user, repo.project_id).map_err(|_| ApiError::not_found("Pull request"))?.require_edit().is_ok();
                let pr = pulls_where(connection, &format!("p.id = {id}"), 1)?.pop().ok_or_else(|| ApiError::not_found("Pull request"))?;
                let detail = GithubPrDetail {
                    pr,
                    body,
                    commits: Vec::new(),
                    check_runs: Vec::new(),
                    commits_error: None,
                    checks_error: None,
                    actions: None,
                    head_sha: head_sha.clone(),
                };

                Ok((detail, repo, head_sha, can_edit))
            })
        })
        .await?;

    let worker = app.clone();
    let number = detail.pr.number;
    let merged = detail.pr.state == PrState::Merged;
    // Each part on its own: commits that loaded are shown even when the checks did not.
    let (commits, runs, actions) = tokio::task::spawn_blocking(move || match GithubClient::for_repo(&worker, &repo) {
        Ok(client) => {
            let commits = client.pull_commits(&repo.full_name, number);
            let runs = match head_sha {
                Some(sha) => client.check_runs(&repo.full_name, &sha),
                None => Ok(Vec::new()),
            };
            // A merged pull request has nothing left to do.
            let actions = if merged { None } else { client.pull_actions(&repo.full_name, number).ok() };

            (commits, runs, actions)
        }
        Err(error) => (Err(error.clone()), Err(error), None),
    })
    .await
    .map_err(|_| ApiError::internal("reading the pull request was interrupted"))?;

    match commits {
        Ok(commits) => detail.commits = commits,
        Err(error) => detail.commits_error = Some(error.message),
    }

    match runs {
        Ok(runs) => detail.check_runs = runs,
        Err(error) => detail.checks_error = Some(error.message),
    }

    detail.actions = actions.map(|actions| GithubPrActions { allowed: can_edit, ..actions });

    Ok(Json(detail))
}

/// The files a pull request changes, with their diffs, read from GitHub for whoever sees the
/// pull request. Its own call, so the rest of the page does not wait for a large diff.
async fn pull_files(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<GithubPrFiles> {
    let (repo, number) = app.run(move |app| app.read(|connection| pull_for_reading(connection, &user, id))).await?;

    let worker = app.clone();
    tokio::task::spawn_blocking(move || GithubClient::for_repo(&worker, &repo)?.pull_files(&repo.full_name, number))
        .await
        .map_err(|_| ApiError::internal("reading the pull request was interrupted"))?
        .map(Json)
}

/// The repository and number of pull request `id`, for someone who sees the project of its
/// repository; to anybody else it does not exist.
pub(crate) fn pull_for_reading(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<(GithubRepo, i64)> {
    let stored: Option<(Id, i64)> =
        query_one(connection, "SELECT repo_id, number FROM gh_pr WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let (repo_id, number) = stored.ok_or_else(|| ApiError::not_found("Pull request"))?;
    let repo = repo_by_id(connection, repo_id)?.ok_or_else(|| ApiError::not_found("Pull request"))?;
    project_access_by_id(connection, user, repo.project_id).map_err(|_| ApiError::not_found("Pull request"))?;

    Ok((repo, number))
}

/// A pull request as stored, for someone about to act on it.
pub(crate) struct StoredPull {
    pub(crate) repo: GithubRepo,
    pub(crate) number: i64,
    title: String,
    body: String,
    /// open, closed or merged.
    pub(crate) state: String,
    /// The GitHub login of who opened it.
    pub(crate) author: Option<String>,
    head_ref: String,
    base_ref: String,
    url: String,
}

impl StoredPull {
    /// The pull request merged, described the way GitHub would: for recording a merge when GitHub
    /// did not answer the question that follows it.
    fn merged(&self) -> Value {
        json!({ "number": self.number, "title": self.title, "body": self.body, "state": "closed", "merged": true, "merged_at": now_iso(),
                "user": { "login": self.author }, "head": { "ref": self.head_ref }, "base": { "ref": self.base_ref }, "html_url": self.url })
    }
}

/// The pull request `id` for someone about to act on it, once it is sure they may edit the
/// project's issues.
pub(crate) fn pull_for_action(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<StoredPull> {
    let stored =
        query_one(connection, "SELECT repo_id, number, title, body, state, author, head_ref, base_ref, url FROM gh_pr WHERE id = ?1", [id], |row| {
            Ok((row.get::<_, Id>(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?))
        })?;
    let (repo_id, number, title, body, state, author, head_ref, base_ref, url) = stored.ok_or_else(|| ApiError::not_found("Pull request"))?;
    let repo = repo_by_id(connection, repo_id)?.ok_or_else(|| ApiError::not_found("Pull request"))?;
    project_access_by_id(connection, user, repo.project_id).map_err(|_| ApiError::not_found("Pull request"))?.require_edit()?;

    Ok(StoredPull { repo, number, title, body, state, author, head_ref, base_ref, url })
}

/// Stores the pull request as GitHub describes it after an action, the way its webhook would,
/// so the page and the issue follow at once; the webhook that comes after changes nothing more.
pub(crate) fn record_pull(app: &App, user: &AuthUser, repo: &GithubRepo, action: &str, pull: Value) -> ApiResult<()> {
    let delivery = json!({ "action": action, "repository": { "full_name": repo.full_name }, "pull_request": pull });
    let ingested = app.write(user.actor(), |tx| ingest(tx, user.org, "pull_request", &delivery))?;

    run_actions(app, CodeHost::Github, ingested.actions);

    Ok(())
}

/// Merges an open pull request from team-hub, as the method asked for, only if its head is still
/// the commit the page showed; then deletes its branch when asked and it lives in the same repository.
async fn merge_pull(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<MergeInput>) -> Reply<GithubMerged> {
    let reader = user.clone();
    let stored = app.run(move |app| app.read(|connection| pull_for_action(connection, &reader, id))).await?;

    if stored.state != "open" {
        return Err(ApiError::bad_request("Only an open pull request can be merged"));
    }

    let worker = app.clone();
    let (sha, pull, branch, stored) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
        let target = &stored.repo;
        let client = GithubClient::for_repo(&worker, target)?;
        let sha = client.merge_pull(&target.full_name, stored.number, &stored.title, input.method, input.head_sha.as_deref())?;
        // Merged: nothing after this may make it look as if it was not.
        let pull = client.pull(&target.full_name, stored.number).ok();
        let same_repo =
            pull.as_ref().map(|pull| pull["head"]["repo"]["full_name"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(&target.full_name)));
        let branch = match (input.delete_branch, same_repo) {
            (false, _) => None,
            (true, None) => Some(Err("GitHub did not say where the branch lives, so it was kept".to_string())),
            (true, Some(false)) => Some(Err("The branch is in a fork, which team-hub does not touch".to_string())),
            (true, Some(true)) if stored.head_ref == target.default_branch => Some(Err("The default branch is never deleted".to_string())),
            (true, Some(true)) => Some(client.delete_branch(&target.full_name, &stored.head_ref).map_err(|error| error.message)),
        };

        Ok((sha, pull, branch, stored))
    })
    .await
    .map_err(|_| ApiError::internal("merging the pull request was interrupted"))??;

    app.run(move |app| {
        let pull = pull.unwrap_or_else(|| stored.merged());
        record_pull(app, &user, &stored.repo, "closed", pull)?;

        Ok(GithubMerged {
            sha,
            branch_deleted: matches!(branch, Some(Ok(()))),
            branch_error: match branch {
                Some(Err(error)) => Some(error),
                _ => None,
            },
        })
    })
    .await
    .map(Json)
}

/// Closes an open pull request without merging it, or reopens a closed one.
async fn set_pull_state(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<PullStateInput>) -> Reply<Value> {
    let reader = user.clone();
    let StoredPull { repo, number, state, .. } = app.run(move |app| app.read(|connection| pull_for_action(connection, &reader, id))).await?;

    match (state.as_str(), input.open) {
        ("merged", _) => return Err(ApiError::bad_request("A merged pull request cannot be closed or reopened")),
        ("open", true) | ("closed", false) => return Ok(Json(json!({ "state": state }))),
        _ => {}
    }

    let worker = app.clone();
    let target = repo.clone();
    let pull = tokio::task::spawn_blocking(move || GithubClient::for_repo(&worker, &target)?.set_pull_state(&target.full_name, number, input.open))
        .await
        .map_err(|_| ApiError::internal("changing the pull request was interrupted"))??;

    app.run(move |app| {
        record_pull(app, &user, &repo, if input.open { "reopened" } else { "closed" }, pull)?;

        Ok(json!({ "state": if input.open { "open" } else { "closed" } }))
    })
    .await
    .map(Json)
}

/// Repositories to suggest where somebody in this project types `owner/name`: the project's
/// own first, then every one the GitHub App reaches.
async fn repo_suggestions(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Vec<String>> {
    app.run(move |app| {
        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;
            let mut names: Vec<String> = query_all(
                connection,
                "SELECT owner || '/' || name FROM gh_repo WHERE project_id = ?1 AND host = 'github'
                 ORDER BY owner COLLATE NOCASE, name COLLATE NOCASE",
                [access.id],
                |row| row.get(0),
            )?;

            for name in crate::app::reachable_repos(connection, user.org)? {
                if !names.iter().any(|known| known.eq_ignore_ascii_case(&name)) {
                    names.push(name);
                }
            }

            Ok(names)
        })
    })
    .await
    .map(Json)
}

/// Rules a project starts with when its first repository is connected: a branch starts the
/// work, a pull request puts it in review, a merge finishes it.
pub fn default_rules(connection: &Connection, project_id: Id) -> ApiResult<()> {
    let existing: i64 = connection.query_row("SELECT count(*) FROM gh_rule WHERE project_id = ?1", [project_id], |row| row.get(0))?;

    if existing > 0 {
        return Ok(());
    }

    let pick = |sql: &str| -> ApiResult<Option<Id>> { query_one(connection, sql, [project_id], |row| row.get(0)) };
    let rules = [
        (
            GithubTrigger::BranchCreated,
            pick("SELECT id FROM status WHERE project_id = ?1 AND category = 'in_progress' ORDER BY name = 'In Progress' DESC, position LIMIT 1")?,
        ),
        (
            GithubTrigger::PrOpened,
            query_one(
                connection,
                "SELECT id FROM status WHERE project_id = ?1 AND name IN ('In Review', 'Review', 'Code Review', ?2) LIMIT 1",
                (project_id, REVIEW_STATUS.pl),
                |row| row.get(0),
            )?,
        ),
        (GithubTrigger::PrMerged, pick("SELECT id FROM status WHERE project_id = ?1 AND category = 'done' ORDER BY position LIMIT 1")?),
    ];

    for (trigger, status_id) in rules {
        if let Some(status_id) = status_id {
            connection
                .execute("INSERT INTO gh_rule (project_id, trigger, status_id) VALUES (?1, ?2, ?3)", (project_id, trigger.as_str(), status_id))?;
        }
    }

    Ok(())
}

/// Connects `owner/name` on GitHub to a project. A repository belongs to one project; when it is taken,
/// the other project is named only to someone who may open it.
pub fn connect_repo(connection: &Connection, user: Option<&AuthUser>, project_id: Id, full_name: &str) -> ApiResult<Id> {
    let valid_part = |part: &str| !part.is_empty() && part.chars().all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character));
    let (owner, name) = full_name
        .trim()
        .split_once('/')
        .filter(|(owner, name)| valid_part(owner) && valid_part(name))
        .ok_or_else(|| ApiError::bad_request("A repository is written owner/name, for example acme/web-shop"))?;
    let taken: Option<(Id, String)> = query_one(
        connection,
        "SELECT p.id, p.key FROM gh_repo r JOIN project p ON p.id = r.project_id WHERE r.host = 'github' AND r.owner = ?1 AND r.name = ?2",
        (owner, name),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    if let Some((other, project)) = taken {
        let visible = user.is_none_or(|user| project_access_by_id(connection, user, other).is_ok());

        return Err(ApiError::conflict(match visible {
            true => format!("{owner}/{name} is already connected to project {project}"),
            false => format!("{owner}/{name} is already connected to another project"),
        }));
    }

    connection.execute("INSERT INTO gh_repo (project_id, owner, name, created_at) VALUES (?1, ?2, ?3, ?4)", (project_id, owner, name, now_iso()))?;
    let id = connection.last_insert_rowid();
    default_rules(connection, project_id)?;

    Ok(id)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoInput {
    full_name: String,
}

/// Connects a repository and, when team-hub can call GitHub for it, reads it at once: its
/// default branch and pull requests are there before the answer, not after the next poll. A
/// failed read leaves the repository connected with the reason, as the Sync button would.
async fn add_repo(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<RepoInput>) -> Reply<GithubProjectCode> {
    let (repo, reachable, key) = app
        .run({
            let user = user.clone();

            move |app| {
                app.write(user.actor(), |tx| {
                    let access = project_access(tx, &user, &key)?;
                    access.require_admin()?;
                    let rules = rules_by_name(tx, access.id)?;
                    let id = connect_repo(tx, Some(&user), access.id, &input.full_name)?;
                    tx.emit("github.synced", Some(access.id), None, json!({ "repo": input.full_name }))?;
                    tx.emit("project.repositories", Some(access.id), None, json!({ "key": access.key }))?;
                    let repo = repo_by_id(tx, id)?.ok_or_else(|| ApiError::not_found("Repository"))?;
                    audit_code(tx, &access, Some(("added", &repo.full_name)), &rules)?;
                    let reachable = can_call(tx, &repo)?;

                    Ok((repo, reachable, access.key))
                })
            }
        })
        .await?;

    if reachable {
        let worker = app.clone();
        let synced = repo.clone();
        // The reason of a failure is kept on the repository; the connection stands either way.
        let _ = tokio::task::spawn_blocking(move || sync_and_record(&worker, &synced)).await;
    }

    app.run(move |app| app.read(|connection| load_project_code(app, connection, &user, &key))).await.map(Json)
}

/// Takes a repository of either host out, with everything read from it: its pull requests, branches and
/// commits, their links to issues, and what those said about the issues' statuses. The caller has
/// checked who asks and announces it.
pub fn forget_repo(tx: &Tx, id: Id) -> ApiResult<()> {
    let issues: Vec<Id> = query_all(
        tx,
        "SELECT DISTINCT issue_id FROM gh_ref WHERE (kind = 'pr' AND ref_id IN (SELECT id FROM gh_pr WHERE repo_id = ?1))
            OR (kind = 'branch' AND ref_id IN (SELECT id FROM gh_branch WHERE repo_id = ?1))
            OR (kind = 'commit' AND ref_id IN (SELECT id FROM gh_commit WHERE repo_id = ?1))",
        [id],
        |row| row.get(0),
    )?;

    for (kind, table) in [("pr", "gh_pr"), ("branch", "gh_branch"), ("commit", "gh_commit")] {
        tx.execute(&format!("DELETE FROM gh_ref WHERE kind = ?1 AND ref_id IN (SELECT id FROM {table} WHERE repo_id = ?2)"), (kind, id))?;
    }

    tx.execute("DELETE FROM gh_repo WHERE id = ?1", [id])?;
    tx.execute(&format!("DELETE FROM gh_drift WHERE issue_id IN ({})", id_list(&issues)), [])?;

    recompute_drift(tx, &issues)
}

async fn remove_repo(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let repo = repo_by_id(tx, id)?.ok_or_else(|| ApiError::not_found("Repository"))?;
            let access = project_access_by_id(tx, &user, repo.project_id).map_err(|_| ApiError::not_found("Repository"))?;
            access.require_admin()?;
            let rules = rules_by_name(tx, access.id)?;

            forget_repo(tx, id)?;
            audit_code(tx, &access, Some(("removed", &repo.full_name)), &rules)?;
            tx.emit("github.synced", Some(repo.project_id), None, json!({ "repo": repo.full_name }))?;
            tx.emit("project.repositories", Some(repo.project_id), None, json!({}))
        })
    })
    .await?;

    Ok(Json(Value::Null))
}

async fn set_rules(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(rules): Json<Vec<GithubRule>>) -> Reply<GithubProjectCode> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let access = project_access(tx, &user, &key)?;
            access.require_admin()?;
            let before = rules_by_name(tx, access.id)?;
            tx.execute("DELETE FROM gh_rule WHERE project_id = ?1", [access.id])?;

            for rule in &rules {
                let Some(status_id) = rule.status_id else { continue };
                let owned: Option<Id> =
                    query_one(tx, "SELECT id FROM status WHERE id = ?1 AND project_id = ?2", (status_id, access.id), |row| row.get(0))?;

                if owned.is_none() {
                    return Err(ApiError::bad_request("That status does not belong to this project"));
                }

                tx.execute(
                    "INSERT OR REPLACE INTO gh_rule (project_id, trigger, status_id) VALUES (?1, ?2, ?3)",
                    (access.id, rule.trigger.as_str(), status_id),
                )?;
            }

            // Which status is for review comes from the rules.
            recompute_project(tx, access.id)?;
            audit_code(tx, &access, None, &before)?;
            load_project_code(app, tx, &user, &key)
        })
    })
    .await
    .map(Json)
}

/// A project's rules as its audit log names them: each trigger with the name of its status.
pub fn rules_by_name(connection: &Connection, project_id: Id) -> ApiResult<Value> {
    audit::row(
        connection,
        "SELECT json_group_object('rule:' || r.trigger, s.name) FROM gh_rule r JOIN status s ON s.id = r.status_id WHERE r.project_id = ?1",
        project_id,
    )
}

/// Writes what a project administrator changed of the project's GitHub settings to the audit log
/// of its organization (TEAM-63): the repository connected or removed, and each rule whose status
/// is not what it was in `rules`. Nothing when nothing changed.
pub fn audit_code(tx: &Tx, access: &ProjectAccess, repository: Option<(&str, &str)>, rules: &Value) -> ApiResult<()> {
    let mut changes: Map<String, Value> = audit::differences(rules, &rules_by_name(tx, access.id)?);

    if let Some((what, name)) = repository {
        changes.insert("repositories".to_string(), json!({ what: [name] }));
    }

    if changes.is_empty() {
        return Ok(());
    }

    tx.audit_project(access, AuditKind::SettingsChanged, Target::in_project(access, "settings", None, "github"), json!({ "changes": changes }))
}

async fn sync_repo(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<GithubSyncReport> {
    let repo = app
        .run(move |app| {
            app.read(|connection| {
                let repo = repo_by_id(connection, id)?.ok_or_else(|| ApiError::not_found("Repository"))?;
                project_access_by_id(connection, &user, repo.project_id).map_err(|_| ApiError::not_found("Repository"))?.require_edit()?;

                Ok(repo)
            })
        })
        .await?;
    let worker = app.clone();

    tokio::task::spawn_blocking(move || sync_and_record(&worker, &repo)).await.map_err(|_| ApiError::internal("the sync was interrupted"))?.map(Json)
}

pub fn issue_panel(app: &App, connection: &Connection, issue: &IssueRow) -> ApiResult<Option<GithubIssuePanel>> {
    let repos = project_repos(connection, issue.project_id)?;
    let branches = issue_branches(connection, issue.id)?;
    let commits = issue_commits(connection, issue.id)?;
    let prs = issue_pulls(connection, issue.id)?;

    if repos.is_empty() && branches.is_empty() && commits.is_empty() && prs.is_empty() {
        return Ok(None);
    }

    let type_name: String = connection.query_row("SELECT name FROM issue_type WHERE id = ?1", [issue.type_id], |row| row.get(0))?;
    // `project_repos` puts those on GitHub first.
    let mut hosts: Vec<_> = repos.iter().map(|repo| repo.host).collect();
    hosts.dedup();
    // What the panel offers to do goes through GitHub.
    let repos: Vec<_> = repos.into_iter().filter(|repo| repo.host == CodeHost::Github).collect();
    let can_create_branch = repos.iter().map(|repo| can_call(connection, repo)).collect::<ApiResult<Vec<_>>>()?.contains(&true);
    let _ = app;

    Ok(Some(GithubIssuePanel {
        drift: stored_drift(connection, &[issue.id])?.remove(&issue.id).unwrap_or_default(),
        remaining: partial_notes(connection, &[issue.id])?.remove(&issue.id).unwrap_or_default(),
        fix: status_fixes(connection, &[issue.id])?.remove(&issue.id),
        suggested_branch: branch_name(&branch_pattern(connection, issue.project_id)?, &issue.key, &issue.summary, &type_name),
        can_create_branch,
        hosts,
        repos: repos.into_iter().map(|repo| GithubRepoRef { id: repo.id, full_name: repo.full_name }).collect(),
        branches,
        commits,
        prs,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchInput {
    repo_id: Id,
    name: Option<String>,
}

pub(crate) fn valid_branch_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name.chars().all(|character| character.is_ascii_alphanumeric() || "-_./".contains(character))
        && !name.contains("..")
        && !name.starts_with(['/', '-', '.'])
        && !name.ends_with(['/', '.'])
}

/// Creates a branch for the issue on GitHub, from the tip of the default branch.
async fn create_branch(
    State(app): State<App>,
    user: AuthUser,
    Path(key): Path<String>,
    Json(input): Json<BranchInput>,
) -> Reply<Option<GithubIssuePanel>> {
    let reader = user.clone();
    let (issue, repo, name) = app
        .run(move |app| {
            app.read(|connection| {
                let (issue_id, access) = issue_access(connection, &reader, &key)?;
                access.require_edit()?;
                let issue = hub_app::services::issues::row_by_id(app, connection, issue_id)?;
                let repo = repo_by_id(connection, input.repo_id)?
                    .filter(|repo| repo.project_id == issue.project_id)
                    .ok_or_else(|| ApiError::bad_request("That repository is not connected to this issue's project"))?;
                let type_name: String = connection.query_row("SELECT name FROM issue_type WHERE id = ?1", [issue.type_id], |row| row.get(0))?;
                let pattern = branch_pattern(connection, issue.project_id)?;
                let name = input
                    .name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| branch_name(&pattern, &issue.key, &issue.summary, &type_name));

                if !valid_branch_name(name.trim()) {
                    return Err(ApiError::bad_request("A branch name may contain letters, digits, dashes, dots, underscores and slashes"));
                }

                Ok((issue, repo, name.trim().to_string()))
            })
        })
        .await?;

    let worker = app.clone();
    let (target, branch) = (repo.clone(), name.clone());
    let sha = tokio::task::spawn_blocking(move || {
        GithubClient::for_repo(&worker, &target)?.create_branch(&target.full_name, &target.default_branch, &branch)
    })
    .await
    .map_err(|_| ApiError::internal("creating the branch was interrupted"))??;

    app.run(move |app| {
        let created = app.write(user.actor(), |tx| {
            let projects = project_keys(tx, crate::ingest::repo_org(tx, repo.id)?)?;
            let (issues, is_new) = upsert_branch(tx, repo.id, &repo.full_name, &name, Some(&sha), &tx.now, &projects)?;

            // A name without the key still belongs to the issue it was created from.
            let branch_id: Id = tx.query_row("SELECT id FROM gh_branch WHERE repo_id = ?1 AND name = ?2", (repo.id, &name), |row| row.get(0))?;
            tx.execute("INSERT OR IGNORE INTO gh_ref (issue_id, kind, ref_id) VALUES (?1, 'branch', ?2)", (issue.id, branch_id))?;
            recompute_drift(tx, &[issue.id])?;
            tx.emit("github.updated", Some(issue.project_id), Some(issue.id), json!({ "repo": repo.full_name, "branch": name }))?;
            let _ = issues;

            Ok(is_new)
        })?;

        if created {
            run_actions(app, CodeHost::Github, vec![Action::Rule { issue_id: issue.id, trigger: GithubTrigger::BranchCreated, closes: false }]);
        }

        app.read(|connection| issue_panel(app, connection, &issue))
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestInput {
    repo_id: Id,
    /// The branch with the work; it has to be on GitHub already.
    head: String,
    title: Option<String>,
    #[serde(default)]
    body: String,
    /// The branch to merge into; the repository's default one when left out.
    base: Option<String>,
    #[serde(default)]
    draft: bool,
    /// The agent run whose work it is, when its runner opens it: the pull request is then the
    /// requester's (`App::run_requester`).
    run_id: Option<Id>,
}

/// Who opens a pull request: the requester of agent run `run_id`, when the caller is that
/// requester, owns the runner holding it for this issue, and linked their GitHub account; the
/// GitHub App otherwise, also for a run of somebody else's that the caller's runner holds, and for a
/// confined run or caller where no installation reaches (`as_person_fits`). GitHub refusing the requester
/// is an answer: it is not retried as the App. A runner with a credential of its own opens one only for a
/// run it holds (`App::holds_run`), and always as the App.
fn pull_request_client(app: &App, caller: &AuthUser, run_id: Option<Id>, issue_id: Id, repo: &crate::model::GithubRepo) -> ApiResult<GithubClient> {
    if caller.runner.is_some() {
        let held = match run_id {
            Some(run_id) => app.holds_run(caller, run_id, issue_id, &repo.full_name)?,
            None => false,
        };

        if !held {
            return Err(ApiError::forbidden("A runner opens a pull request only for a run it holds, in the run's repository: name the run with \"runId\""));
        }

        return GithubClient::for_repo(app, repo);
    }

    if let Some(run_id) = run_id {
        if let Some(requester) = app.run_requester(caller, run_id, issue_id)? {
            if as_person_fits(app, requester.confined, repo)? {
                if let Some(token) = app.user_token(requester.user_id)? {
                    return GithubClient::for_user(app, requester.user_id, token.token);
                }
            }
        }
    }

    GithubClient::for_repo(app, repo)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenedPullRequest {
    number: i64,
    url: String,
    title: String,
    panel: Option<GithubIssuePanel>,
}

/// Opens a pull request for the issue: for whoever has pushed a branch and has no GitHub client
/// of their own at hand (the desktop app, an agent's runner). For an agent run (`runId`) that the
/// caller requested and their own runner holds, it is opened as them, with the GitHub account
/// they linked (`pull_request_client`); otherwise with the GitHub App. What GitHub
/// answers is taken in like a delivery, so the pull request is on the issue, and the project's
/// rules have run, before the webhook says the same.
async fn create_pull_request(
    State(app): State<App>,
    RunnerOrMember(user): RunnerOrMember,
    Path(key): Path<String>,
    Json(input): Json<PullRequestInput>,
) -> Reply<OpenedPullRequest> {
    let reader = user.clone();
    let input_run_id = input.run_id;
    let (issue, repo, new) = app
        .run(move |app| {
            app.read(|connection| {
                let (issue_id, access) = issue_access(connection, &reader, &key)?;
                access.require_edit()?;
                let issue = hub_app::services::issues::row_by_id(app, connection, issue_id)?;
                let repo = repo_by_id(connection, input.repo_id)?
                    .filter(|repo| repo.project_id == issue.project_id)
                    .ok_or_else(|| ApiError::bad_request("That repository is not connected to this issue's project"))?;
                let head = input.head.trim().to_string();
                let base = input.base.as_deref().map(str::trim).filter(|base| !base.is_empty()).unwrap_or(&repo.default_branch).to_string();

                if !valid_branch_name(&head) || !valid_branch_name(&base) {
                    return Err(ApiError::bad_request("A branch name may contain letters, digits, dashes, dots, underscores and slashes"));
                }

                if head == base {
                    return Err(ApiError::bad_request("A pull request needs a branch other than the one it merges into"));
                }

                let title = input.title.as_deref().map(str::trim).filter(|title| !title.is_empty()).unwrap_or(&issue.summary).to_string();

                if title.chars().count() > 250 || input.body.len() > 60_000 {
                    return Err(ApiError::bad_request("The title or the description is too long"));
                }

                // A pull request belongs to the issues its title or its branch names. One
                // that names neither would not stay on this issue, so the title gets the key.
                let names_issue = |text: &str| text.to_uppercase().contains(&issue.key.to_uppercase());
                let title = if names_issue(&title) || names_issue(&head) { title } else { format!("{} {title}", issue.key) };

                Ok((issue, repo, NewPullRequest { title, body: input.body.clone(), head, base, draft: input.draft }))
            })
        })
        .await?;

    let worker = app.clone();
    let target = repo.clone();
    let opener = user.clone();
    let (run_id, issue_id) = (input_run_id, issue.id);
    let opened = tokio::task::spawn_blocking(move || {
        pull_request_client(&worker, &opener, run_id, issue_id, &target)?.create_pull_request(&target.full_name, &new)
    })
    .await
    .map_err(|_| ApiError::internal("opening the pull request was interrupted"))??;
    let number = opened["number"].as_i64().ok_or_else(|| ApiError::upstream("GitHub did not say which pull request it opened"))?;
    let url = opened["html_url"].as_str().map(String::from).unwrap_or_else(|| format!("https://github.com/{}/pull/{number}", repo.full_name));
    let title = opened["title"].as_str().unwrap_or_default().to_string();

    app.run(move |app| {
        let delivery = json!({ "action": "opened", "repository": { "full_name": repo.full_name }, "pull_request": opened });
        let ingested = app.write(user.actor(), |tx| ingest(tx, user.org, "pull_request", &delivery))?;

        run_actions(app, CodeHost::Github, ingested.actions);

        let panel = app.read(|connection| issue_panel(app, connection, &issue))?;

        Ok(OpenedPullRequest { number, url, title, panel })
    })
    .await
    .map(Json)
}

pub(crate) fn signature_matches(secret: &str, body: &[u8], header: Option<&str>) -> bool {
    let Some(sent) = header.and_then(|header| header.strip_prefix("sha256=")).and_then(|hex_text| hex::decode(hex_text).ok()) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    mac.update(body);

    mac.verify_slice(&sent).is_ok()
}

pub fn configured_api_url(app: &App) -> ApiResult<String> {
    api_url(app)
}
