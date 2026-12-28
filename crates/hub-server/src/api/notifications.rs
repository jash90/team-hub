//! The caller's notifications.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::services::notifications;
use hub_app::auth::EvenFrozen;
use hub_app::{App, AuthUser};
use hub_core::{Id, Notification};
use serde::Deserialize;
use serde_json::Value;

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/notifications", get(list_notifications))
        .route("/notifications/unread", get(unread_count))
        .route("/notifications/read", post(mark_read))
}

async fn list_notifications(State(app): State<App>, user: AuthUser) -> Reply<Vec<Notification>> {
    app.run(move |app| app.read(|connection| notifications::list_notifications(connection, &user, 50))).await.map(Json)
}

/// How many of them are unread, for the bell: asked for again and again while issues change.
async fn unread_count(State(app): State<App>, user: AuthUser) -> Reply<i64> {
    app.run(move |app| app.read(|connection| notifications::unread_count(connection, &user))).await.map(Json)
}

#[derive(Deserialize)]
struct ReadRequest {
    id: Option<Id>,
}

/// One notification, or all of them without an `id`. Also while the caller's organization is to be
/// deleted (TEAM-63): only when the caller read their own notifications changes, nothing else of
/// the organization.
async fn mark_read(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(request): Json<ReadRequest>) -> Reply<Value> {
    app.run(move |app| app.db.write(|tx| notifications::mark_read(tx, user.id, user.org, request.id))).await?;

    Ok(OK)
}
