//! Projects: the list, one with its configuration, and its own fields.

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get};
use axum::{Json, Router};
use hub_app::access::project_access;
use hub_app::auth::RunnerOrMember;
use hub_app::services::projects::{self, NewProject, ProjectPatch};
use hub_app::services::templates;
use hub_app::{App, AuthUser, ProjectRepository};
use hub_core::templates::{ExamplesRemoved, ProjectTemplateSummary};
use hub_core::{Project, ProjectSummary};
use serde::Deserialize;
use serde_json::Value;

use super::shared::{configure, Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/{key}", get(get_project).patch(update_project).delete(delete_project))
        .route("/projects/{key}/repositories", get(project_repositories))
        .route("/projects/{key}/examples", delete(remove_examples))
        .route("/project-templates", get(list_templates))
}

async fn list_projects(State(app): State<App>, user: AuthUser) -> Reply<Vec<ProjectSummary>> {
    app.run(move |app| app.read(|connection| projects::list_projects(connection, &user))).await.map(Json)
}

async fn create_project(State(app): State<App>, user: AuthUser, Json(new): Json<NewProject>) -> Reply<Project> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let project = projects::create_project(tx, &user, &new)?;
            projects::audit_created(tx, &user, &project, new.template.as_deref())?;

            Ok(project)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct TemplatesQuery {
    /// `en` or `pl`; none: the person's own language.
    language: Option<String>,
}

/// The built-in templates a new project can start from, written in the caller's language.
async fn list_templates(State(app): State<App>, user: AuthUser, Query(query): Query<TemplatesQuery>) -> Reply<Vec<ProjectTemplateSummary>> {
    app.run(move |app| {
        app.read(|connection| Ok(templates::list_templates(templates::template_language(connection, user.id, query.language.as_deref())?)))
    })
    .await
    .map(Json)
}

/// Removes the sample issues, pages, sprints and versions the project's template made
/// (`templates::remove_examples`); a project administrator's call, which does nothing when none
/// are left.
async fn remove_examples(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<ExamplesRemoved> {
    app.run(move |app| {
        let (removed, files) = app.write(user.actor(), |tx| {
            let access = project_access(tx, &user, &key)?;

            templates::remove_examples(tx, &user, &access)
        })?;

        for file in files {
            let _ = std::fs::remove_file(app.config.attachments_dir().join(file));
        }

        Ok(removed)
    })
    .await
    .map(Json)
}

/// Also for a runner with a credential of its own that takes agent runs.
async fn get_project(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(key): Path<String>) -> Reply<Project> {
    user.require_agent_runs()?;
    app.run(move |app| app.read(|connection| projects::get_project(connection, &user, &key))).await.map(Json)
}

/// The code repositories the project's switched-on modules connect to it, the main one first:
/// what a form offers when it asks which repository to work in.
async fn project_repositories(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Vec<ProjectRepository>> {
    app.run(move |app| {
        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;

            app.project_repositories(connection, access.id)
        })
    })
    .await
    .map(Json)
}

async fn update_project(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(patch): Json<ProjectPatch>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::update_project(tx, access, &patch)).await
}

#[derive(Deserialize)]
struct Deletion {
    /// The project's key, as the person typed it.
    confirm: String,
}

async fn delete_project(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Query(deletion): Query<Deletion>) -> Reply<Value> {
    app.run(move |app| {
        let files = app.write(user.actor(), |tx| {
            let access = project_access(tx, &user, &key)?;

            projects::delete_project(app, tx, &access, &deletion.confirm)
        })?;

        for file in files {
            let _ = std::fs::remove_file(app.config.attachments_dir().join(file));
        }

        Ok(())
    })
    .await?;

    Ok(OK)
}
