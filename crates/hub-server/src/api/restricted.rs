use super::shared::{Reply, OK};
use axum::{
    extract::{Path, State},
    routing::{delete, get},
    Json, Router,
};
use hub_app::{services::restricted, App, AuthUser};
use hub_core::Id;
use serde_json::Value;

pub fn routes() -> Router<App> {
    Router::new().route("/restricted/{project}", get(list).post(save)).route("/restricted/{project}/{id}", delete(remove))
}
async fn list(State(app): State<App>, user: AuthUser, Path(project): Path<Id>) -> Reply<Vec<Value>> {
    app.run(move |app| app.read(|db| restricted::list(db, &user, project))).await.map(Json)
}
async fn save(State(app): State<App>, user: AuthUser, Path(project): Path<Id>, Json(task): Json<restricted::Task>) -> Reply<Id> {
    app.run(move |app| app.write(user.actor(), |tx| restricted::save(tx, &user, project, task))).await.map(Json)
}
async fn remove(State(app): State<App>, user: AuthUser, Path((project, id)): Path<(Id, Id)>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| restricted::remove(tx, &user, project, id))).await?;
    Ok(OK)
}
