//! Routes under `/api/m/automation`. Handlers are thin: the work runs on the worker pool.

use axum::extract::{Path, State};
use axum::routing::{get, patch};
use axum::{Json, Router};
use hub_app::access::project_access;
use hub_app::{ApiResult, App, AuthUser};
use hub_core::Id;
use serde_json::Value;

use crate::rules;
use crate::types::{AutomationRule, AutomationRuleInput, AutomationRun};

type Reply<T> = ApiResult<Json<T>>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/rules", get(list_rules).post(create_rule))
        .route("/rules/{id}", patch(update_rule).delete(delete_rule))
        .route("/rules/{id}/runs", get(list_runs))
}

async fn list_rules(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Vec<AutomationRule>> {
    app.run(move |app| app.read(|connection| rules::list(connection, project_access(connection, &user, &key)?.id))).await.map(Json)
}

async fn create_rule(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<AutomationRuleInput>) -> Reply<AutomationRule> {
    app.run(move |app| app.write(user.actor(), |tx| rules::create(tx, &user, &project_access(tx, &user, &key)?, &input))).await.map(Json)
}

async fn update_rule(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<AutomationRuleInput>) -> Reply<AutomationRule> {
    app.run(move |app| app.write(user.actor(), |tx| rules::update(tx, &user, id, &input))).await.map(Json)
}

async fn delete_rule(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| rules::delete(tx, &user, id))).await?;

    Ok(Json(Value::Null))
}

async fn list_runs(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Vec<AutomationRun>> {
    app.run(move |app| app.read(|connection| rules::runs(connection, &rules::rule_access(connection, &user, id)?.0))).await.map(Json)
}
