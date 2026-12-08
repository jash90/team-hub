//! Instance administration, which only the instance's administrator (its operator) does:
//! switching modules, and the storage quota of each organization (TEAM-63).

use axum::extract::{Path, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use hub_app::db::query_all;
use hub_app::services::storage;
use hub_app::{App, AuthUser};
use hub_core::{Id, InstanceStorage, OrgStorage};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/modules/{id}", put(set_module))
        .route("/admin/orgs", get(organizations))
        .route("/admin/orgs/{id}/quota", put(set_quota))
}

/// Every organization with what its files take and its quota, and the instance's disk.
async fn organizations(State(app): State<App>, user: AuthUser) -> Reply<InstanceStorage> {
    user.require_operator()?;
    app.run(move |app| app.read(|connection| storage::instance(connection, app))).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuotaRequest {
    /// Bytes; none (`null`) for the instance's default.
    #[serde(default)]
    quota_bytes: Option<i64>,
}

/// Raises or lowers an organization's storage quota, or gives it the default again. Lowering it
/// below what the organization uses deletes nothing: its uploads are refused until enough is gone.
async fn set_quota(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<QuotaRequest>) -> Reply<OrgStorage> {
    user.require_operator()?;
    app.run(move |app| {
        let storage = app.db.write(|tx| storage::set_quota(tx, app, &user.actor(), id, request.quota_bytes))?;
        tracing::info!("the storage quota of organization {id} is now {} bytes{}", storage.quota_bytes, if storage.custom_quota { "" } else { " (the default)" });

        Ok(storage)
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct ModuleRequest {
    enabled: bool,
}

async fn set_module(State(app): State<App>, user: AuthUser, Path(id): Path<String>, Json(request): Json<ModuleRequest>) -> Reply<Value> {
    user.require_operator()?;
    app.run(move |app| {
        app.set_module_enabled(&user.actor(), &id, request.enabled)?;

        // The switch is the instance's, so every organization's open browsers load or drop the
        // module's screens.
        app.write(user.actor(), |tx| {
            let orgs: Vec<Id> = query_all(tx, "SELECT id FROM organization", [], |row| row.get(0))?;

            orgs.into_iter().try_for_each(|org| tx.emit_in(org, "instance.modules", None, json!({ "module": id, "enabled": request.enabled })))
        })
    })
    .await?;

    Ok(Json(json!({ "modules": app.module_infos() })))
}
