//! GitHub: repositories connected to projects, pull requests, branches and commits linked to
//! issues by key, workflow rules driven by what happens to the code, commands in commit
//! messages, and drift — where an issue's status and its code disagree.

pub mod actions;
pub mod app;
pub mod app_routes;
pub mod branches;
pub mod client;
pub mod conversation;
pub mod drift;
pub mod files;
pub mod ingest;
pub mod link;
pub mod model;
pub mod replies;
pub mod routes;
mod schema;
mod seed;
mod snapshot;

use std::time::Duration;

use axum::Router;
use chrono::{DateTime, Utc};
use hub_app::db::query_all;
use hub_app::services::issues::{issue_access, row_by_id};
use hub_app::services::org_deletion;
use hub_app::services::retention::{self, Removed};
use hub_app::{AfterDeletion, ApiError, ApiResult, App, AuthUser, Event, FieldSql, Module, ModuleMeta, ProjectRepository, QueryScope, ToolSpec, Tx};
use hub_app::services::exports::{OrgTable, ORG_PROJECTS};
use hub_core::dev::DriftKind;
use hub_core::query::{Clause, ClauseOp, QueryFieldInfo, QueryValue};
use hub_core::{DemoLanguage, Id, IssueRow, User};
use rusqlite::types::Value as SqlValue;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::model::{dev_summaries, pulls_where, stored_drift};

pub struct GithubModule;

const POLL_EVERY: Duration = Duration::from_secs(600);
/// Webhooks are how a repository keeps current; polling is the fallback for when they fall
/// silent. A repository whose webhooks spoke since its last sync is still polled once this long
/// after it, for events lost on the way.
const SAFETY_WINDOW: Duration = Duration::from_secs(6 * 60 * 60);
/// A repository no webhook reached since its last sync, or whose last sync failed, is polled
/// again once its last good sync is this old: every round, give or take how long the previous
/// round took.
const QUIET_POLL_AFTER: Duration = Duration::from_secs(POLL_EVERY.as_secs() - 60);

/// What the poller knows of a repository when it decides whether to sync it.
#[derive(Clone, Copy, Debug, Default)]
pub struct PollState<'a> {
    /// The last sync that went through.
    pub last_synced_at: Option<&'a str>,
    pub last_event_at: Option<&'a str>,
    /// Its last sync failed: `sync_error` is set.
    pub failed: bool,
    /// When its installation's used-up rate limit fills up again, if that is the last thing
    /// GitHub said of it, past or not.
    pub held_until: Option<DateTime<Utc>>,
}

/// Whether the poller syncs a repository now.
///
/// - Not while its installation's rate limit is used up; at once after it fills up, if its
///   sync failed.
/// - Never synced (or a timestamp that cannot be read): yes.
/// - Last good sync older than the safety window: yes.
/// - Last sync failed: on the normal schedule, whatever webhooks arrive, since they do not
///   catch up on what the failed sync missed.
/// - Otherwise only when no webhook event came since the last sync and that sync is a round old.
pub fn needs_poll(state: PollState, now: DateTime<Utc>) -> bool {
    if state.held_until.is_some_and(|until| until > now) {
        return false;
    }

    let parse = |at: &str| DateTime::parse_from_rfc3339(at).ok().map(|at| at.with_timezone(&Utc));
    let Some(synced) = state.last_synced_at.and_then(parse) else { return true };
    let age = now.signed_duration_since(synced).to_std().unwrap_or_default();

    if state.failed && state.held_until.is_some() {
        return true;
    }

    if age >= SAFETY_WINDOW {
        return true;
    }

    if state.failed {
        return age >= QUIET_POLL_AFTER;
    }

    let heard_since = state.last_event_at.and_then(parse).is_some_and(|event| event > synced);

    !heard_since && age >= QUIET_POLL_AFTER
}
const ISSUE_PR: &str = "SELECT 1 FROM gh_ref f JOIN gh_pr p ON p.id = f.ref_id WHERE f.kind = 'pr' AND f.issue_id = i.id";

fn clause_texts(clause: &Clause) -> ApiResult<Vec<String>> {
    clause
        .values
        .iter()
        .map(|value| match value {
            QueryValue::Text(text) => Ok(text.to_lowercase().replace([' ', '-'], "_")),
            _ => Err(ApiError::bad_request(format!("\"{}\" takes a word such as open or failing", clause.field))),
        })
        .collect()
}

/// `EXISTS (...)` over the issue's pull requests, for clauses that compare one column to a list of words.
fn pr_condition(clause: &Clause, column: &str, allowed: &[&str], extra: &str) -> ApiResult<FieldSql> {
    let negation = if clause.op.is_negative() { "NOT " } else { "" };

    match clause.op {
        ClauseOp::IsEmpty | ClauseOp::IsNotEmpty => {
            let negation = if clause.op == ClauseOp::IsEmpty { "NOT " } else { "" };

            Ok(FieldSql { sql: format!("{negation}EXISTS ({ISSUE_PR}{extra} AND {column} IS NOT NULL)"), params: Vec::new() })
        }
        ClauseOp::Eq | ClauseOp::NotEq | ClauseOp::In | ClauseOp::NotIn => {
            let words = clause_texts(clause)?;

            if let Some(unknown) = words.iter().find(|word| !allowed.contains(&word.as_str())) {
                return Err(ApiError::bad_request(format!("\"{unknown}\" is not one of: {}", allowed.join(", "))));
            }

            let list = vec!["?"; words.len()].join(", ");

            Ok(FieldSql {
                sql: format!("{negation}EXISTS ({ISSUE_PR}{extra} AND {column} IN ({list}))"),
                params: words.into_iter().map(SqlValue::Text).collect(),
            })
        }
        _ => Err(ApiError::bad_request(format!("That operator cannot be used with \"{}\"", clause.field))),
    }
}

impl Module for GithubModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: "github",
            name: "GitHub",
            description: "Pull requests, branches and commits on issues; workflow rules driven by code; drift between status and code.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        schema::MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        let repos = format!("SELECT id FROM gh_repo WHERE project_id IN ({ORG_PROJECTS})");

        vec![
            OrgTable::of_projects("gh_repo"),
            OrgTable::rows("gh_pr", format!("SELECT * FROM gh_pr WHERE repo_id IN ({repos})")),
            OrgTable::rows("gh_branch", format!("SELECT * FROM gh_branch WHERE repo_id IN ({repos})")),
            OrgTable::rows("gh_commit", format!("SELECT * FROM gh_commit WHERE repo_id IN ({repos})")),
            OrgTable::of_issues("gh_ref"),
            OrgTable::of_issues("gh_drift"),
            OrgTable::of_projects("gh_rule"),
            OrgTable::of_org("gh_delivery"),
            OrgTable::of_org("gh_installation"),
            OrgTable::rows("gh_installation_repo", "SELECT * FROM gh_installation_repo WHERE installation_id IN (SELECT id FROM gh_installation WHERE org_id = ?1)"),
            OrgTable::of_org("gh_unfinished_installation"),
            OrgTable::left("gh_oauth_state", "trips to GitHub under way: credentials"),
            OrgTable::left("gh_user_link", "the GitHub account each person linked: their account's, not the organization's"),
        ]
    }

    /// The organization's log of deliveries, once older than `GITHUB_DELIVERY_DAYS`, and its
    /// installations that are disconnected or uninstalled, once GitHub has said nothing of them for
    /// `GITHUB_INSTALLATION_DAYS`; with `None`, those of installations nobody has claimed. One that
    /// went comes back when GitHub reports it again or somebody connects it.
    fn clean_up(&self, app: &App, org_id: Option<Id>, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
        let before = retention::cutoff(now, retention::GITHUB_DELIVERY_DAYS);
        let rows = retention::in_batches(app, |tx| {
            Ok(tx.execute(
                "DELETE FROM gh_delivery WHERE id IN (
                     SELECT id FROM gh_delivery WHERE org_id IS ?1 AND received_at < ?2 ORDER BY id LIMIT ?3)",
                (org_id, &before, retention::BATCH as i64),
            )?)
        })?;

        let before = retention::cutoff(now, retention::GITHUB_INSTALLATION_DAYS);
        let installations = retention::in_batches(app, |tx| {
            Ok(tx.execute(
                "DELETE FROM gh_installation WHERE id IN (
                     SELECT id FROM gh_installation
                     WHERE org_id IS ?1 AND (claimed_by IS NULL OR removed_at IS NOT NULL) AND updated_at < ?2 ORDER BY id LIMIT ?3)",
                (org_id, &before, retention::BATCH as i64),
            )?)
        })?;

        Ok(vec![Removed::rows("GitHub deliveries", rows), Removed::rows("GitHub installations nobody connected", installations)])
    }

    /// What an organization that is being deleted kept of GitHub (TEAM-63): its log of deliveries,
    /// a batch at a time, and its installations, which are only forgotten here, with the tokens
    /// held for them. They stay installed on GitHub until somebody removes them there; nothing is
    /// asked of GitHub.
    fn org_deleting(&self, app: &App, org_id: Id) -> ApiResult<Vec<Removed>> {
        // The pull requests, branches and commits of its repositories, a batch at a time, before
        // the repositories go with their projects.
        let repos_of = "SELECT r.id FROM gh_repo r JOIN project p ON p.id = r.project_id WHERE p.org_id = ?1";
        let mut removed = Vec::new();

        for (what, table) in [("GitHub commits", "gh_commit"), ("GitHub branches", "gh_branch"), ("GitHub pull requests", "gh_pr")] {
            let rows = org_deletion::in_batches(app, |tx| {
                Ok(tx.execute(
                    &format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE repo_id IN ({repos_of}) LIMIT ?2)"),
                    (org_id, retention::BATCH as i64),
                )?)
            })?;
            removed.push(Removed::rows(what, rows));
        }

        let deliveries = org_deletion::in_batches(app, |tx| {
            Ok(tx.execute(
                "DELETE FROM gh_delivery WHERE id IN (SELECT id FROM gh_delivery WHERE org_id = ?1 ORDER BY id LIMIT ?2)",
                (org_id, retention::BATCH as i64),
            )?)
        })?;
        let installations: Vec<Id> =
            app.read(|connection| query_all(connection, "SELECT id FROM gh_installation WHERE org_id = ?1 ORDER BY id", [org_id], |row| row.get(0)))?;
        app.db.write(|tx| Ok(tx.execute("DELETE FROM gh_installation WHERE org_id = ?1", [org_id])?))?;

        for installation in &installations {
            app::forget_installation_token(app, *installation);
        }

        removed.push(Removed::rows("GitHub deliveries", deliveries));
        removed.push(Removed::rows("GitHub installations", installations.len() as u64));

        Ok(removed)
    }

    /// The GitHub account they linked in a session confined to another organization.
    fn member_joined(&self, tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
        link::member_joined(tx, org_id, user_id)
    }

    /// The GitHub account they linked, whose grant GitHub is asked to end afterwards, and a trip there
    /// they started. An installation they claimed stays the organization's.
    fn account_deleting(&self, tx: &Tx, person: &User) -> ApiResult<Option<AfterDeletion>> {
        link::account_deleting(tx, person.id)
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::routes())
    }

    /// The repositories on GitHub connected in the project's settings, in the order they were,
    /// with the address the app was made on (as `git_base` gives runners) when there is one.
    fn project_repositories(&self, connection: &Connection, project_id: Id) -> ApiResult<Vec<ProjectRepository>> {
        let git_base = hub_app::app::get_setting::<String>(connection, app::WEB_URL_SETTING)?;

        query_all(
            connection,
            "SELECT owner || '/' || name, default_branch FROM gh_repo WHERE project_id = ?1 AND host = 'github' ORDER BY id",
            [project_id],
            |row| Ok(ProjectRepository { full_name: row.get(0)?, default_branch: row.get(1)?, git_base: git_base.clone() }),
        )
    }

    fn repository_token(&self, app: &App, project_id: Id, repo: &str) -> Option<ApiResult<hub_app::RepositoryToken>> {
        app::repository_token(app, project_id, repo).transpose()
    }

    /// Connected to the project and reached by an installation of its organization: what
    /// `repository_token` gives a token for, from the stored rows alone.
    fn repository_reachable(&self, connection: &Connection, project_id: Id, repo: &str) -> Option<ApiResult<bool>> {
        Some(app::reaching_installation(connection, project_id, repo).map(|found| found.is_some()))
    }

    fn repository_source_paths(
        &self, app: &App, user: &AuthUser, project_id: Id, repo: &str, branch: &str,
    ) -> ApiResult<Option<(String, Vec<String>)>> {
        snapshot::source_paths(app, user, project_id, repo, branch)
    }

    fn repository_snapshot(
        &self, app: &App, user: &AuthUser, project_id: Id, repo: &str, branch: &str, paths: &[String],
    ) -> ApiResult<Option<hub_app::module::RepositorySnapshot>> {
        snapshot::read(app, user, project_id, repo, branch, paths)
    }

    fn repository_branches(&self, app: &App, project_id: Id, repo: &str) -> Option<ApiResult<hub_app::RepositoryBranches>> {
        branches::list(app, project_id, repo)
    }

    fn open_files_pull_request(&self, app: &App, project_id: Id, request: &hub_app::FilesPullRequest) -> Option<ApiResult<hub_app::OpenedFilesPullRequest>> {
        files::open(app, project_id, request)
    }

    /// The token of the GitHub account the person linked through the app.
    fn user_token(&self, app: &App, user_id: Id) -> Option<ApiResult<Option<hub_app::UserToken>>> {
        Some(link::user_token(app, user_id))
    }

    /// GitHub's own noreply address of the account the person linked.
    fn commit_email(&self, connection: &Connection, user_id: Id) -> ApiResult<Option<String>> {
        link::commit_email(connection, user_id)
    }

    /// Only the address the app was made on: an instance without one says nothing, and the
    /// runner keeps to the address it was set up with.
    fn git_base(&self, app: &App, _project_id: Id) -> Option<ApiResult<String>> {
        app.read(|connection| hub_app::app::get_setting::<String>(connection, app::WEB_URL_SETTING)).transpose()
    }

    fn hooks(&self) -> Option<Router<App>> {
        Some(routes::hooks())
    }

    /// An issue that changed status may have just come into, or out of, disagreement with its
    /// code; so may every issue of a project whose statuses changed what they mean
    /// (`statusMeaning`: a category or "review after merge" changed, or a status went).
    fn on_event(&self, app: &App, event: &Event) {
        match (event.kind.as_str(), event.issue_id, event.project_id) {
            ("issue.transitioned", Some(issue_id), _) => {
                if let Err(error) = app.db.write(|tx| drift::recompute_drift(tx, &[issue_id])) {
                    tracing::warn!("drift for issue {issue_id}: {}", error.message);
                }
            }
            ("project.updated", _, Some(project_id)) if event.payload["statusMeaning"] == true => {
                if let Err(error) = app.db.write(|tx| drift::recompute_project(tx, project_id)) {
                    tracing::warn!("drift for project {project_id}: {}", error.message);
                }
            }
            _ => {}
        }
    }

    fn query_fields(&self) -> Vec<QueryFieldInfo> {
        vec![
            QueryFieldInfo::new("pr", &["pullRequest"], "module", "pr = open"),
            QueryFieldInfo::new("checks", &[], "module", "checks = failing"),
            QueryFieldInfo::new("review", &[], "module", "review = changes_requested"),
            QueryFieldInfo::new("drift", &[], "module", "drift is not empty"),
        ]
    }

    fn compile_field(&self, _connection: &Connection, clause: &Clause, _scope: &QueryScope) -> Option<ApiResult<FieldSql>> {
        match clause.field.to_lowercase().as_str() {
            "pr" | "pullrequest" => Some((|| {
                if matches!(clause.op, ClauseOp::IsEmpty | ClauseOp::IsNotEmpty) {
                    let negation = if clause.op == ClauseOp::IsEmpty { "NOT " } else { "" };

                    return Ok(FieldSql { sql: format!("{negation}EXISTS ({ISSUE_PR})"), params: Vec::new() });
                }

                let words = clause_texts(clause)?;

                if words.iter().any(|word| word == "none") {
                    let negation = if clause.op.is_negative() { "" } else { "NOT " };

                    return Ok(FieldSql { sql: format!("{negation}EXISTS ({ISSUE_PR})"), params: Vec::new() });
                }

                if words.iter().any(|word| word == "draft") {
                    let negation = if clause.op.is_negative() { "NOT " } else { "" };

                    return Ok(FieldSql { sql: format!("{negation}EXISTS ({ISSUE_PR} AND p.state = 'open' AND p.draft = 1)"), params: Vec::new() });
                }

                pr_condition(clause, "p.state", &["open", "merged", "closed"], "")
            })()),
            "checks" => Some(pr_condition(clause, "p.checks", &["passing", "failing", "running"], " AND p.state = 'open'")),
            "review" => Some(pr_condition(clause, "p.review", &["approved", "changes_requested", "commented", "pending"], " AND p.state = 'open'")),
            "drift" => Some((|| {
                let any = "SELECT 1 FROM gh_drift d WHERE d.issue_id = i.id";

                match clause.op {
                    ClauseOp::IsEmpty => Ok(FieldSql { sql: format!("NOT EXISTS ({any})"), params: Vec::new() }),
                    ClauseOp::IsNotEmpty => Ok(FieldSql { sql: format!("EXISTS ({any})"), params: Vec::new() }),
                    ClauseOp::Eq | ClauseOp::NotEq | ClauseOp::In | ClauseOp::NotIn => {
                        let words = clause_texts(clause)?;

                        if let Some(unknown) = words.iter().find(|word| DriftKind::parse(word).is_none()) {
                            let kinds: Vec<&str> = DriftKind::ALL.iter().map(|kind| kind.as_str()).collect();

                            return Err(ApiError::bad_request(format!("\"{unknown}\" is not a kind of drift ({})", kinds.join(", "))));
                        }

                        let negation = if clause.op.is_negative() { "NOT " } else { "" };
                        let list = vec!["?"; words.len()].join(", ");

                        Ok(FieldSql {
                            sql: format!("{negation}EXISTS ({any} AND d.kind IN ({list}))"),
                            params: words.into_iter().map(SqlValue::Text).collect(),
                        })
                    }
                    _ => Err(ApiError::bad_request("That operator cannot be used with \"drift\"")),
                }
            })()),
            _ => None,
        }
    }

    fn decorate_issues(&self, connection: &Connection, rows: &mut [IssueRow]) -> ApiResult<()> {
        let ids: Vec<Id> = rows.iter().map(|row| row.id).collect();
        let mut summaries = dev_summaries(connection, &ids)?;
        let mut drift = stored_drift(connection, &ids)?;

        for row in rows {
            let summary = summaries.remove(&row.id);
            let kinds = drift.remove(&row.id);

            if summary.is_none() && kinds.is_none() {
                continue;
            }

            let mut summary = summary.unwrap_or_default();
            summary.drift = kinds.unwrap_or_default();
            row.ext.insert("github".to_string(), serde_json::to_value(summary)?);
        }

        Ok(())
    }

    fn issue_panel(&self, app: &App, connection: &Connection, issue: &IssueRow, _viewer: &AuthUser) -> ApiResult<Option<Value>> {
        Ok(routes::issue_panel(app, connection, issue)?.map(serde_json::to_value).transpose()?)
    }

    /// My open pull requests, and my issues whose status disagrees with their code.
    fn dashboard(&self, connection: &Connection, viewer: &AuthUser) -> ApiResult<Option<Value>> {
        // Archived projects, those that have this module switched off, and those of another of the
        // person's organizations stay out of the section.
        let org = viewer.org;
        let on = |column: &str| {
            format!(
                "{} AND {} AND {column} IN (SELECT id FROM project WHERE org_id = {org})",
                hub_app::services::project_modules::on_in_project("github", column),
                hub_app::access::not_archived(column)
            )
        };
        let login: Option<String> = connection.query_row("SELECT github_login FROM user WHERE id = ?1", [viewer.id], |row| row.get(0))?;
        let pulls = match login.filter(|login| login.chars().all(|character| character.is_ascii_alphanumeric() || character == '-')) {
            Some(login) => {
                // The same login on another host may be somebody else.
                let mine = format!("p.state = 'open' AND r.host = 'github' AND p.author = '{login}' COLLATE NOCASE AND {}", on("r.project_id"));

                pulls_where(connection, &mine, 20)?
            }
            None => Vec::new(),
        };
        let drifting = query_all(
            connection,
            &format!(
                "SELECT i.key, i.summary, group_concat(d.kind), i.id FROM gh_drift d JOIN issue i ON i.id = d.issue_id
                 WHERE i.assignee_id = ?1 AND {} GROUP BY i.id ORDER BY i.updated_at DESC LIMIT 20",
                on("i.project_id")
            ),
            [viewer.id],
            |row| {
                let kinds: String = row.get(2)?;

                Ok((
                    row.get::<_, Id>(3)?,
                    json!({ "key": row.get::<_, String>(0)?, "summary": row.get::<_, String>(1)?, "kinds": kinds.split(',').collect::<Vec<_>>() }),
                ))
            },
        )?;
        let mut remaining = model::partial_notes(connection, &drifting.iter().map(|(id, _)| *id).collect::<Vec<_>>())?;
        let drifting: Vec<Value> = drifting
            .into_iter()
            .map(|(id, mut item)| {
                item["remaining"] = json!(remaining.remove(&id).unwrap_or_default());
                item
            })
            .collect();

        if pulls.is_empty() && drifting.is_empty() {
            return Ok(None);
        }

        Ok(Some(json!({ "pulls": pulls, "drift": drifting })))
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "get_issue_development",
            description: "Branches, commits and pull requests linked to an issue (with review and check state), the branch name suggested for it, and any drift between its status and its code.",
            input_schema: json!({ "type": "object", "properties": { "key": { "type": "string", "description": "Issue key, e.g. WEB-12" } }, "required": ["key"] }),
            read_only: true,
        }]
    }

    fn call_tool(&self, app: &App, user: &AuthUser, name: &str, arguments: &Value) -> Option<ApiResult<Value>> {
        if name != "get_issue_development" {
            return None;
        }

        Some(app.read(|connection| {
            let key = arguments["key"].as_str().ok_or_else(|| ApiError::bad_request("\"key\" is required"))?;
            let (issue_id, _) = issue_access(connection, user, key)?;
            let issue = row_by_id(app, connection, issue_id)?;

            Ok(serde_json::to_value(routes::issue_panel(app, connection, &issue)?)?)
        }))
    }

    /// Every ten minutes: catch up through the API on the repositories whose webhooks have
    /// fallen silent (see `needs_poll`), and re-judge drift, some of which appears just by time
    /// passing. An installation whose rate limit is used up is left alone until it fills up.
    fn start(&self, app: &App) {
        let app = app.clone();

        let spawned = std::thread::Builder::new().name("github-poll".to_string()).spawn(move || loop {
            std::thread::sleep(POLL_EVERY);

            if !app.module_enabled("github") {
                continue;
            }

            if app.read(app::any_active_installation).unwrap_or(false) {
                let now = Utc::now();

                for repo in app.read(model::repos_to_poll).unwrap_or_default() {
                    let off =
                        app.read(|connection| hub_app::services::project_modules::disabled_modules(connection, repo.project_id)).unwrap_or_default();

                    if off.iter().any(|id| id == "github") {
                        continue;
                    }

                    // Only a repository its own organization's installation reaches can be read.
                    let Some(installation) = app.read(|connection| client::installation_of(connection, &repo)).unwrap_or(None) else { continue };
                    // While the installation's rate limit is used up, its repositories wait; the
                    // one that ran into it has it in its sync error.
                    let state = PollState {
                        last_synced_at: repo.last_synced_at.as_deref(),
                        last_event_at: repo.last_event_at.as_deref(),
                        failed: repo.sync_error.is_some(),
                        held_until: client::rate_limit_hold(&app, &client::TokenIdentity::Installation(installation)),
                    };

                    if !needs_poll(state, now) {
                        continue;
                    }

                    if let Err(error) = client::sync_and_record(&app, &repo) {
                        tracing::warn!("sync of {}: {}", repo.full_name, error.message);
                    }
                }
            }

            if let Err(error) = app.db.write(|tx| drift::recompute_all(tx)) {
                tracing::warn!("drift: {}", error.message);
            }
        });

        if let Err(error) = spawned {
            tracing::error!("could not start the GitHub poller: {error}");
        }
    }

    fn seed_demo(&self, app: &App, language: DemoLanguage) -> ApiResult<()> {
        seed::seed_demo(app, language)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-07T12:00:00.000Z".parse().unwrap()
    }

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    /// A repository last synced at `synced` and last heard from at `event`, its sync fine.
    fn poll<'a>(synced: Option<&'a str>, event: Option<&'a str>) -> PollState<'a> {
        PollState { last_synced_at: synced, last_event_at: event, ..PollState::default() }
    }

    #[test]
    fn a_repository_never_synced_is_polled() {
        assert!(needs_poll(poll(None, None), now()));
        assert!(needs_poll(poll(None, Some("2026-12-07T11:59:00.000Z")), now()), "an event alone has not caught up on the history");
        assert!(needs_poll(poll(Some("not a time"), Some("2026-12-07T11:59:00.000Z")), now()));
    }

    #[test]
    fn a_repository_whose_webhooks_are_silent_is_polled_every_round() {
        assert!(needs_poll(poll(Some("2026-12-07T11:50:00.000Z"), None), now()), "ten minutes since the last sync");
        assert!(
            needs_poll(poll(Some("2026-12-07T11:51:00.000Z"), Some("2026-12-07T09:00:00.000Z")), now()),
            "nine minutes, the event before the sync"
        );
        assert!(!needs_poll(poll(Some("2026-12-07T11:55:00.000Z"), None), now()), "synced five minutes ago, by hand");
    }

    #[test]
    fn a_repository_whose_webhooks_speak_is_left_to_them_for_the_safety_window() {
        assert!(!needs_poll(poll(Some("2026-12-07T11:00:00.000Z"), Some("2026-12-07T11:30:00.000Z")), now()));
        assert!(!needs_poll(poll(Some("2026-12-07T06:00:01.000Z"), Some("2026-12-07T06:05:00.000Z")), now()), "just under six hours");
        assert!(needs_poll(poll(Some("2026-12-07T06:00:00.000Z"), Some("2026-12-07T11:59:00.000Z")), now()), "six hours: polled whatever came since");
        assert!(needs_poll(poll(Some("2026-12-07T11:00:00.000Z"), Some("garbled")), now()), "an unreadable event is no event");
    }

    #[test]
    fn a_repository_whose_sync_failed_is_retried_every_round_whatever_webhooks_arrive() {
        let failed = |synced| PollState { failed: true, ..poll(Some(synced), Some("2026-12-07T11:58:00.000Z")) };

        assert!(needs_poll(failed("2026-12-07T11:00:00.000Z"), now()), "an hour since the last good sync, events since");
        assert!(needs_poll(failed("2026-12-07T11:51:00.000Z"), now()), "a round");
        assert!(!needs_poll(failed("2026-12-07T11:55:00.000Z"), now()), "not twice in a round");
        assert!(!needs_poll(poll(Some("2026-12-07T11:00:00.000Z"), Some("2026-12-07T11:58:00.000Z")), now()), "the same without the failure waits");
    }

    #[test]
    fn a_rate_limited_repository_waits_for_the_reset_and_is_retried_right_after() {
        let held = |until: &str, failed| PollState { failed, held_until: Some(at(until)), ..poll(Some("2026-12-07T11:58:00.000Z"), None) };

        assert!(!needs_poll(held("2026-12-07T12:30:00.000Z", true), now()), "the limit fills up in half an hour");
        assert!(!needs_poll(PollState { held_until: Some(at("2026-12-07T12:30:00.000Z")), ..poll(None, None) }, now()), "even never synced");
        assert!(needs_poll(held("2026-12-07T11:59:00.000Z", true), now()), "it filled up a minute ago: retried though synced two minutes ago");
        assert!(!needs_poll(held("2026-12-07T11:59:00.000Z", false), now()), "one that did not fail goes by the usual rules");
    }
}
