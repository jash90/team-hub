//! The machines that carry out agent runs and test jobs, as the modules know them, and the credentials
//! that shared ones of the organization sign in with (TEAM-221).

use axum::extract::{Path, State};
use axum::routing::{get, patch};
use axum::{Json, Router};
use chrono::Utc;
use hub_app::auth::{EvenFrozen, RunnerOrMember};
use hub_app::services::{orgs, runner_credentials, runners};
use hub_app::{ApiError, App, AuthUser};
use hub_core::runners::Runner;
use hub_core::{Id, RunnerCredential};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/runners", get(list_runners))
        .route("/runner", get(signed_in_runner))
        .route("/runner-credentials", get(list_credentials).post(create_credential))
        .route("/runner-credentials/{id}", patch(change_credential).delete(revoke_credential))
}

async fn list_runners(State(app): State<App>, user: AuthUser) -> Reply<Vec<Runner>> {
    app.run(move |app| runners::list(app, &user, Utc::now())).await.map(Json)
}

/// Who a runner with a credential of its own is, as it signs in: the `id` it goes by in every claim and
/// heartbeat, its name, whether it takes agent runs, and the organization it works for.
async fn signed_in_runner(State(app): State<App>, RunnerOrMember(caller): RunnerOrMember) -> Reply<Value> {
    let Some(runner) = caller.runner.clone() else {
        return Err(ApiError::forbidden("Only a runner that signs in with a credential of its own asks this"));
    };
    let organization = app.run(move |app| app.read(|connection| orgs::organization(connection, caller.org))).await?;

    Ok(Json(json!({
        "id": runner.id,
        "name": runner.name,
        "agentRuns": runner.agent_runs,
        "organization": { "id": organization.id, "name": organization.name },
    })))
}

async fn list_credentials(State(app): State<App>, user: AuthUser) -> Reply<Vec<RunnerCredential>> {
    app.run(move |app| app.read(|connection| runner_credentials::list(connection, &user, app.config.sso))).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewCredential {
    name: String,
    #[serde(default)]
    agent_runs: bool,
}

/// The credential in the clear, this once.
async fn create_credential(State(app): State<App>, user: AuthUser, Json(new): Json<NewCredential>) -> Reply<Value> {
    let token = app.run(move |app| app.write(user.actor(), |tx| runner_credentials::create(tx, &user, &new.name, new.agent_runs))).await?;

    Ok(Json(json!({ "token": token })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CredentialChange {
    agent_runs: bool,
}

async fn change_credential(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(change): Json<CredentialChange>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| runner_credentials::set_agent_runs(tx, &user, id, change.agent_runs))).await?;

    Ok(OK)
}

/// Takes access away, which an organization that is to be deleted allows too (TEAM-63).
async fn revoke_credential(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| runner_credentials::revoke(tx, &user, id))).await?;

    Ok(OK)
}
