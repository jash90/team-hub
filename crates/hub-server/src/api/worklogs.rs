//! Time logged on issues.

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hub_app::services::{issues, timesheets};
use hub_app::{ApiError, App, AuthUser};
use hub_core::{Id, Worklog};
use serde::Deserialize;
use serde_json::Value;

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/issues/{key}/worklogs", post(add_worklog))
        .route("/worklogs/{id}", delete(delete_worklog).put(edit_worklog))
        .route("/timesheets", get(sheet).post(review))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorklogRequest {
    /// Minutes, or a duration such as "1h 30m".
    minutes: Option<i64>,
    spent: Option<String>,
    started_at: Option<String>,
    billable_minutes: Option<i64>,
    billable: Option<bool>,
    #[serde(default)]
    note: String,
}

async fn add_worklog(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(request): Json<WorklogRequest>) -> Reply<Worklog> {
    let (minutes, billable) = request.duration()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let (id, access) = issues::issue_access(tx, &user, &key)?;
            access.require_edit()?;

            let mut work = issues::add_worklog(tx, id, minutes, request.started_at.as_deref(), &request.note)?;
            if let Some(value) = billable {
                tx.execute("UPDATE worklog SET billable_minutes=?1 WHERE id=?2", (value, work.id))?;
                work.billable_minutes = value;
            }
            Ok(work)
        })
    })
    .await
    .map(Json)
}

async fn delete_worklog(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| issues::delete_worklog(tx, &user, id))).await?;

    Ok(OK)
}

impl WorklogRequest {
    fn duration(&self) -> Result<(i64, Option<i64>), ApiError> {
        let minutes = self
            .minutes
            .or_else(|| self.spent.as_deref().and_then(hub_core::text::parse_duration))
            .ok_or_else(|| ApiError::bad_request("Time spent looks like \"1h 30m\""))?;
        let billable = self.billable_minutes.or_else(|| self.billable.map(|yes| if yes { minutes } else { 0 }));
        if billable.is_some_and(|b| !(0..=minutes).contains(&b)) {
            return Err(ApiError::bad_request("Check the duration and billable minutes"));
        }
        Ok((minutes, billable))
    }
}
async fn edit_worklog(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<WorklogRequest>) -> Reply<Worklog> {
    let (minutes, billable) = request.duration()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| issues::save_worklog(tx, &user, id, minutes, request.started_at.as_deref(), &request.note, billable))
    })
    .await
    .map(Json)
}
async fn sheet(State(app): State<App>, user: AuthUser, Query(scope): Query<timesheets::Scope>) -> Reply<Value> {
    app.run(move |app| app.read(|db| timesheets::list(db, &user, scope))).await.map(Json)
}
async fn review(State(app): State<App>, user: AuthUser, Json(input): Json<timesheets::Review>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| timesheets::review(tx, &user, input))).await?;
    Ok(OK)
}
