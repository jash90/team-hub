//! The projects of GitLab connected to projects here. A project's administrator connects whatever the
//! organization's token reaches; whoever may edit the project has it read at once.

use axum::extract::{Path, Query, State};
use axum::Json;
use hub_app::access::{project_access, project_access_by_id, ProjectAccess};
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::audit::Target;
use hub_app::services::project_modules::module_off_in_project;
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::dev::CodeHost;
use hub_core::{AuditKind, Id};
use hub_mod_github::model::{project_repos, GithubSyncReport};
use hub_mod_github::routes::{audit_code, default_rules, forget_repo, rules_by_name};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::client::{unreadable, Gitlab, Limits};
use crate::connection::{connected, Connected};
use crate::read::{self, Repo};
use crate::types::{GitlabAvailable, GitlabProjectInput, GitlabProjects, GitlabRemoved};
use crate::{webhook, ID};

fn listed(app: &App, connection: &Connection, access: &ProjectAccess, org_id: Id) -> ApiResult<GitlabProjects> {
    let known: bool =
        connection.query_row("SELECT EXISTS (SELECT 1 FROM gl_connection WHERE org_id = ?1 AND connected_at IS NOT NULL)", [org_id], |row| row.get(0))?;

    let error = connected(connection, &app.config.secret_key, org_id).err().filter(|_| known).map(|error| error.message);
    let read = known && error.is_none();

    Ok(GitlabProjects {
        connected: known,
        error,
        repos: project_repos(connection, access.id)?.into_iter().filter(|repo| repo.host == CodeHost::Gitlab).collect(),
        webhooks: if read { webhook::states(app, connection, access.id)? } else { Vec::new() },
    })
}

/// What an administrator of the project needs before GitLab is asked for them.
fn ready(app: &App, connection: &Connection, user: &AuthUser, key: &str) -> ApiResult<(ProjectAccess, Connected)> {
    let access = project_access(connection, user, key)?;
    access.require_admin()?;

    // Merge requests are shown by the GitHub module, and a project can switch that one off alone.
    if module_off_in_project(connection, access.id, "github")? {
        return Err(ApiError::conflict("The GitHub module shows merge requests too, and it is switched off in this project; switch it on first"));
    }

    Ok((access, connected(connection, &app.config.secret_key, user.org)?))
}

pub async fn list(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> ApiResult<Json<GitlabProjects>> {
    app.run(move |app| {
        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;
            access.require_admin()?;

            listed(app, connection, &access, user.org)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    search: String,
}

pub async fn available(
    State(app): State<App>,
    user: AuthUser,
    Path(key): Path<String>,
    Query(Search { search }): Query<Search>,
) -> ApiResult<Json<Vec<GitlabAvailable>>> {
    app.run_blocking(move |app| {
        let (_, connected) = app.read(|connection| ready(app, connection, &user, &key))?;
        let go_on = || Ok(app.module_enabled(ID));
        let gitlab = Gitlab::new(&connected.base_url, connected.token.clone(), &app.config.outbound, Limits::SHORT, &go_on)?;
        let found = read::confirmed(app, user.org, &connected.stamp, &gitlab, gitlab.projects(search.trim()))?;
        let taken: Vec<i64> =
            app.read(|connection| query_all(connection, "SELECT remote_id FROM gl_project WHERE org_id = ?1", [user.org], |row| row.get(0)))?;

        Ok(found
            .into_iter()
            .map(|project| GitlabAvailable { remote_id: project.id, path: project.path_with_namespace, connected: taken.contains(&project.id) })
            .collect())
    })
    .await
    .map(Json)
}

/// Connects a project of GitLab and starts reading it. The first read of a big one takes minutes, so nobody
/// waits for it here: the pages load again once it is done.
pub async fn add(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<GitlabProjectInput>) -> ApiResult<Json<GitlabProjects>> {
    app.run_blocking(move |app| {
        let (_, connected) = app.read(|connection| ready(app, connection, &user, &key))?;
        let go_on = || Ok(app.module_enabled(ID));
        let gitlab = Gitlab::new(&connected.base_url, connected.token.clone(), &app.config.outbound, Limits::SHORT, &go_on)?;
        let about = read::confirmed(app, user.org, &connected.stamp, &gitlab, gitlab.project(input.remote_id))?;
        let place = read::place(&about, &connected.base_url).ok_or_else(unreadable)?;

        let answer = app.write(user.actor(), |tx| {
            let (access, now) = ready(app, tx, &user, &key)?;

            if now.stamp != connected.stamp {
                return Err(ApiError::conflict("GitLab was connected anew meanwhile; try again"));
            }

            let taken: Option<(Id, String)> = query_one(
                tx,
                "SELECT p.id, p.key FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id JOIN project p ON p.id = r.project_id
                 WHERE l.org_id = ?1 AND l.remote_id = ?2",
                (user.org, input.remote_id),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;

            if let Some((other, project)) = taken {
                // The other project is named only to someone who may open it.
                let visible = project_access_by_id(tx, &user, other).is_ok();
                let (owner, name) = (&place.owner, &place.name);

                return Err(ApiError::conflict(match visible {
                    true => format!("{owner}/{name} is already connected to project {project}"),
                    false => format!("{owner}/{name} is already connected to another project"),
                }));
            }

            tx.execute(
                "INSERT INTO gh_repo (project_id, owner, name, default_branch, created_at, host, web_url) VALUES (?1, ?2, ?3, ?4, ?5, 'gitlab', ?6)",
                (access.id, &place.owner, &place.name, &place.default_branch, now_iso(), &place.url),
            )?;
            let id = tx.last_insert_rowid();
            tx.execute("INSERT INTO gl_project (repo_id, org_id, remote_id) VALUES (?1, ?2, ?3)", (id, user.org, input.remote_id))?;
            announce(tx, &access, "added", &format!("{}/{}", place.owner, place.name))?;
            let rules = rules_by_name(tx, access.id)?;
            default_rules(tx, access.id)?;
            audit_code(tx, &access, None, &rules)?;

            listed(app, tx, &access, user.org)
        })?;

        read::start_first(app, user.org);

        Ok(answer)
    })
    .await
    .map(Json)
}

/// The GitLab project `id` connected to a project the caller may open; any other is not found, whatever
/// it is instead.
fn of_caller(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<(Repo, ProjectAccess)> {
    let missing = || ApiError::not_found("Repository");
    let repo = read::repo(connection, id)?.ok_or_else(missing)?;
    let access = project_access_by_id(connection, user, repo.project_id).map_err(|_| missing())?;

    Ok((repo, access))
}

/// Tells the project's audit log and its open pages which GitLab project came or went.
fn announce(tx: &Tx, access: &ProjectAccess, what: &str, full_name: &str) -> ApiResult<()> {
    tx.audit_project(
        access,
        AuditKind::SettingsChanged,
        Target::in_project(access, "settings", None, ID),
        json!({ "changes": { "repositories": { what: [full_name] } } }),
    )?;

    tx.emit("github.synced", Some(access.id), None, json!({ "repo": full_name }))
}

/// Disconnects a project. Its webhook goes from GitLab first, as far as GitLab lets it; the project goes
/// either way, and the answer says when the webhook may have stayed.
pub async fn remove(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> ApiResult<Json<GitlabRemoved>> {
    app.run_blocking(move |app| {
        app.read(|connection| of_caller(connection, &user, id)?.1.require_admin())?;
        let gone = webhook::take_down(app, user.org, "repo_id", id)?;

        app.write(user.actor(), |tx| {
            let (repo, access) = of_caller(tx, &user, id)?;
            access.require_admin()?;
            let webhook_left = !webhook::left(tx, "repo_id", id, &gone)?.is_empty();
            forget_repo(tx, id)?;
            announce(tx, &access, "removed", &repo.full_name)?;

            Ok(GitlabRemoved { webhook_left })
        })
    })
    .await
    .map(Json)
}

pub async fn sync(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> ApiResult<Json<GithubSyncReport>> {
    app.run_blocking(move |app| {
        app.read(|connection| of_caller(connection, &user, id)?.1.require_edit())?;

        read::by_hand(app, user.org, id)
    })
    .await
    .map(Json)
}
