//! | Route (`/api/m/fields`) | |
//! |---|---|
//! | `GET /projects/{key}/fields` | the project's fields with their options, archived ones too |
//! | `POST /projects/{key}/fields` | adds one; a project administrator, as for every change below |
//! | `PATCH /projects/{key}/fields/{id}` | its name, its options as a whole list, archived or not |
//! | `DELETE /projects/{key}/fields/{id}` | deletes an archived one with its values |
//! | `PUT /projects/{key}/order` | the ids of all the project's fields, in their new order |
//!
//! Each answers the project's fields as they are now. Values go with the issue itself (`values`).

use axum::extract::{Path, State};
use axum::routing::{get, patch, put};
use axum::{Json, Router};
use hub_app::access::project_access;
use hub_app::services::audit::{self, Target};
use hub_app::{ApiResult, App, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use serde_json::json;

use crate::definitions;
use crate::types::{CustomField, FieldPatch, NewField};

type Reply = ApiResult<Json<Vec<CustomField>>>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/fields", get(list).post(add))
        .route("/projects/{key}/fields/{id}", patch(update).delete(remove))
        .route("/projects/{key}/order", put(order))
}

/// Runs `change` on the fields of the project for one of its administrators. What came of it goes to
/// the audit log and tells the open pages to read the project again; nothing does when nothing changed.
async fn define(app: App, user: AuthUser, key: String, change: impl FnOnce(&Tx, Id) -> ApiResult<()> + Send + 'static) -> Reply {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let access = project_access(tx, &user, &key)?;
            access.require_admin()?;
            let before = definitions::state(tx, access.id)?;
            change(tx, access.id)?;
            let changes = audit::differences(&before, &definitions::state(tx, access.id)?);

            if !changes.is_empty() {
                let target = Target::in_project(&access, "settings", None, crate::ID);
                tx.audit_project(&access, AuditKind::SettingsChanged, target, json!({ "changes": changes }))?;
                tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))?;
            }

            definitions::listed(tx, access.id)
        })
    })
    .await
    .map(Json)
}

async fn list(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply {
    app.run(move |app| app.read(|connection| definitions::listed(connection, project_access(connection, &user, &key)?.id))).await.map(Json)
}

async fn add(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(new): Json<NewField>) -> Reply {
    define(app, user, key, move |tx, project_id| definitions::add(tx, project_id, &new)).await
}

async fn update(State(app): State<App>, user: AuthUser, Path((key, id)): Path<(String, Id)>, Json(patch): Json<FieldPatch>) -> Reply {
    define(app, user, key, move |tx, project_id| definitions::update(tx, project_id, id, &patch)).await
}

async fn remove(State(app): State<App>, user: AuthUser, Path((key, id)): Path<(String, Id)>) -> Reply {
    define(app, user, key, move |tx, project_id| definitions::delete(tx, project_id, id)).await
}

async fn order(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(ids): Json<Vec<Id>>) -> Reply {
    define(app, user, key, move |tx, project_id| definitions::order(tx, project_id, &ids)).await
}
