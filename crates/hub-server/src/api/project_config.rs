//! A project's configuration: statuses, issue types, components, members, transitions, and
//! which modules are on in it. Every route answers with the project as it is afterwards, but the
//! one that adds a person by their address.

use axum::extract::{Path, Query, State};
use axum::routing::{patch, post, put};
use axum::{Json, Router};
use hub_app::client::ClientIp;
use hub_app::services::invitations::{self, ProjectInvitationInput};
use hub_app::services::project_modules;
use hub_app::services::projects::{self, ComponentInput, Part, StatusInput, TransitionInput, TypeInput};
use hub_app::{ApiError, App, AuthUser};
use hub_core::{Id, Project, ProjectRole};
use serde::Deserialize;
use serde_json::Value;

use super::invitations::{invited, INVITING_TAKES};
use super::shared::{configure, MoveTo, Reply};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/statuses", post(add_status))
        .route("/projects/{key}/statuses/{id}", patch(update_status).delete(delete_status))
        .route("/projects/{key}/types", post(add_type))
        .route("/projects/{key}/types/{id}", patch(update_type).delete(delete_type))
        .route("/projects/{key}/components", post(add_component))
        .route("/projects/{key}/components/{id}", patch(update_component).delete(delete_component))
        .route("/projects/{key}/members", post(add_member))
        .route("/projects/{key}/members/{user_id}", put(set_member))
        .route("/projects/{key}/transitions", put(replace_transitions))
        .route("/projects/{key}/modules/{id}", put(set_module))
}

async fn add_status(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<StatusInput>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_added(tx, access, Part::Status, projects::add_status(tx, access, &input)?)).await
}

async fn update_status(
    State(app): State<App>,
    user: AuthUser,
    Path((key, id)): Path<(String, Id)>,
    Json(input): Json<StatusInput>,
) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_change(tx, access, Part::Status, id, || projects::update_status(tx, access, id, &input))).await
}

async fn delete_status(State(app): State<App>, user: AuthUser, Path((key, id)): Path<(String, Id)>, Query(target): Query<MoveTo>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_change(tx, access, Part::Status, id, || projects::delete_status(tx, access, id, target.move_to))).await
}

async fn add_type(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<TypeInput>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_added(tx, access, Part::Type, projects::add_type(tx, access, &input)?)).await
}

async fn update_type(State(app): State<App>, user: AuthUser, Path((key, id)): Path<(String, Id)>, Json(input): Json<TypeInput>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_change(tx, access, Part::Type, id, || projects::update_type(tx, access, id, &input))).await
}

async fn delete_type(State(app): State<App>, user: AuthUser, Path((key, id)): Path<(String, Id)>, Query(target): Query<MoveTo>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_change(tx, access, Part::Type, id, || projects::delete_type(tx, access, id, target.move_to))).await
}

async fn add_component(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<ComponentInput>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_added(tx, access, Part::Component, projects::add_component(tx, access, &input)?)).await
}

async fn update_component(
    State(app): State<App>,
    user: AuthUser,
    Path((key, id)): Path<(String, Id)>,
    Json(input): Json<ComponentInput>,
) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_change(tx, access, Part::Component, id, || projects::update_component(tx, access, id, &input))).await
}

async fn delete_component(State(app): State<App>, user: AuthUser, Path((key, id)): Path<(String, Id)>) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::audit_change(tx, access, Part::Component, id, || projects::delete_component(tx, access, id))).await
}

#[derive(Deserialize)]
struct MemberRequest {
    role: Option<ProjectRole>,
}

async fn set_member(
    State(app): State<App>,
    user: AuthUser,
    Path((key, user_id)): Path<(String, Id)>,
    Json(request): Json<MemberRequest>,
) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::set_member(tx, access, user_id, request.role)).await
}

/// A project administrator adds whoever has an address. The answer is null when they are one of the
/// organization's people and in the project now; anybody else is invited, by an owner alone, and the
/// answer is that of `POST /api/invitations`, after the same time for every address too.
async fn add_member(
    State(app): State<App>,
    user: AuthUser,
    client: ClientIp,
    Path(key): Path<String>,
    Json(input): Json<ProjectInvitationInput>,
) -> Reply<Option<Value>> {
    let earliest = tokio::time::Instant::now() + INVITING_TAKES;
    let answer = app.run(move |app| invitations::invite_to_project(app, &user, &key, &input, &client)?.map(invited).transpose()).await;
    tokio::time::sleep_until(earliest).await;

    answer.map(Json)
}

async fn replace_transitions(
    State(app): State<App>,
    user: AuthUser,
    Path(key): Path<String>,
    Json(transitions): Json<Vec<TransitionInput>>,
) -> Reply<Project> {
    configure(app, user, key, move |tx, access| projects::replace_transitions(tx, access, &transitions)).await
}

#[derive(Deserialize)]
struct ModuleRequest {
    enabled: bool,
}

/// Switches a module on or off in this project only.
async fn set_module(
    State(app): State<App>,
    user: AuthUser,
    Path((key, id)): Path<(String, String)>,
    Json(request): Json<ModuleRequest>,
) -> Reply<Project> {
    if !app.modules.iter().any(|module| module.meta().id == id) {
        return Err(ApiError::not_found("Module"));
    }

    configure(app, user, key, move |tx, access| project_modules::set_project_module(tx, access, &id, request.enabled)).await
}
