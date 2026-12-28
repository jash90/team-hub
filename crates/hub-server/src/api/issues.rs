//! Issues: creating, reading, changing (one or many), ranking, deleting, watching.

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hub_app::access::project_access;
use hub_app::auth::RunnerOrMember;
use hub_app::services::issues;
use hub_app::{ApiError, App, AuthUser};
use hub_core::{Id, Issue, IssuePatch, IssueRow, NewIssue};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/issues", post(create_issue))
        .route("/issues/bulk", post(bulk_update))
        .route("/issues/bulk-each", post(bulk_each))
        .route("/issues/{key}", get(get_issue).patch(update_issue).delete(delete_issue))
        .route("/issues/{key}/move", post(move_issue))
        .route("/issues/{key}/watch", put(set_watch))
}

async fn create_issue(State(app): State<App>, user: AuthUser, Json(new): Json<NewIssue>) -> Reply<IssueRow> {
    app.run_blocking(move |app| {
        app.write_creating(user.actor(), |tx| {
            project_access(tx, &user, &new.project_key)?.require_edit()?;
            let id = issues::create_issue(tx, user.org, &new)?;

            issues::row_by_id(app, tx, id)
        })
    })
    .await
    .map(Json)
}

/// Also for a runner with a credential of its own that takes agent runs.
async fn get_issue(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(key): Path<String>) -> Reply<Issue> {
    user.require_agent_runs()?;
    app.run(move |app| issues::issue_detail(app, &user, &key)).await.map(Json)
}

async fn update_issue(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(patch): Json<IssuePatch>) -> Reply<IssueRow> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let (id, access) = issues::issue_access(tx, &user, &key)?;
            access.require_edit()?;
            issues::update_issue(tx, id, &patch)?;

            issues::row_by_id(app, tx, id)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct BulkRequest {
    keys: Vec<String>,
    #[serde(default)]
    patch: IssuePatch,
    /// Labels and components added to or taken from each issue, on top of `patch`.
    #[serde(flatten)]
    sets: issues::BulkSets,
}

/// The same change on many issues, all or nothing.
async fn bulk_update(State(app): State<App>, user: AuthUser, Json(request): Json<BulkRequest>) -> Reply<Value> {
    let count = app
        .run(move |app| {
            app.write(user.actor(), |tx| {
                for key in &request.keys {
                    let (id, access) = issues::issue_access(tx, &user, key)?;
                    access.require_edit()?;
                    issues::patch_with_sets(tx, id, &request.patch, &request.sets)
                        .and_then(|patch| issues::update_issue(tx, id, &patch))
                        .map_err(|error| ApiError::new(error.status, error.code, format!("{key}: {}", error.message)))?;
                }

                Ok(request.keys.len())
            })
        })
        .await?;

    Ok(Json(json!({ "updated": count })))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum EachAction {
    Delete,
    Board,
    Backlog,
}

#[derive(Deserialize)]
struct BulkEachRequest {
    keys: Vec<String>,
    action: EachAction,
}

/// One action on many issues, each on its own: an issue that may not be deleted or moved is
/// left as it is and says why, and the others go ahead.
async fn bulk_each(State(app): State<App>, user: AuthUser, Json(request): Json<BulkEachRequest>) -> Reply<Value> {
    app.run(move |app| {
        let results: Vec<Value> = request
            .keys
            .iter()
            .map(|key| {
                let outcome = match request.action {
                    EachAction::Delete => delete_one(app, &user, key),
                    EachAction::Board | EachAction::Backlog => app.write(user.actor(), |tx| {
                        let (id, access) = issues::issue_access(tx, &user, key)?;
                        access.require_edit()?;
                        let on_board = matches!(request.action, EachAction::Board);

                        issues::move_issue(tx, id, &issues::MoveRequest { on_board: Some(on_board), ..Default::default() })
                    }),
                };

                json!({ "key": key, "error": outcome.err().map(|error| error.message) })
            })
            .collect();

        Ok(Json(json!({ "results": results })))
    })
    .await
}

/// Deletes an issue for `user`: its reporter, or a project administrator, who can edit it.
fn delete_one(app: &App, user: &AuthUser, key: &str) -> hub_app::ApiResult<()> {
    let files = app.write(user.actor(), |tx| {
        let (id, access) = issues::issue_access(tx, user, key)?;
        let reporter: Option<Id> = tx.query_row("SELECT reporter_id FROM issue WHERE id = ?1", [id], |row| row.get(0))?;

        if reporter != Some(user.id) {
            access.require_admin()?;
        }

        access.require_edit()?;

        issues::delete_issue(tx, id)
    })?;

    for file in files {
        let _ = std::fs::remove_file(app.config.attachments_dir().join(file));
    }

    Ok(())
}

async fn delete_issue(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Value> {
    app.run(move |app| delete_one(app, &user, &key)).await?;

    Ok(OK)
}

async fn move_issue(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(request): Json<issues::MoveRequest>) -> Reply<IssueRow> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let (id, access) = issues::issue_access(tx, &user, &key)?;
            access.require_edit()?;
            issues::move_issue(tx, id, &request)?;

            issues::row_by_id(app, tx, id)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct WatchRequest {
    watching: bool,
}

async fn set_watch(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(request): Json<WatchRequest>) -> Reply<Value> {
    app.run(move |app| {
        app.db.write(|tx| {
            let (id, _) = issues::issue_access(tx, &user, &key)?;

            issues::set_watching(tx, id, user.id, request.watching)
        })
    })
    .await?;

    Ok(OK)
}
