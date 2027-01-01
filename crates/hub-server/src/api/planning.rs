use super::shared::{Reply, OK};
use axum::{
    extract::{Path, State},
    routing::{get, post, put},
    Json, Router,
};
use hub_app::{services::planning, App, AuthUser};
use hub_core::Id;
use serde_json::Value;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/planning/issues", post(details))
        .route("/planning/issues/{key}", post(decide))
        .route("/planning/projects/{id}", put(calendar))
        .route("/planning/initiatives", get(updates).post(publish))
}
async fn details(State(app): State<App>, user: AuthUser, Json(keys): Json<Vec<String>>) -> Reply<Value> {
    app.run(move |app| app.read(|db| planning::details(db, &user, &keys))).await.map(Json)
}
async fn decide(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<planning::Decision>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| planning::decide(tx, &user, &key, input))).await?;
    Ok(OK)
}
async fn calendar(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(plan): Json<planning::Calendar>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| planning::set_calendar(tx, &user, id, plan))).await?;
    Ok(OK)
}
async fn updates(State(app): State<App>, user: AuthUser) -> Reply<Vec<Value>> {
    app.run(move |app| app.read(|db| planning::updates(db, &user))).await.map(Json)
}
async fn publish(State(app): State<App>, user: AuthUser, Json(update): Json<planning::Update>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| planning::publish(tx, &user, update))).await?;
    Ok(OK)
}
