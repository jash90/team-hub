//! Instance administration, which only the instance's administrator (its operator) does:
//! switching modules, the storage quota of each organization (TEAM-63), and the limits on what
//! costs (`services::limits`): the instance's own, and for each organization its AI and the modules
//! switched off for it. The administrator limits an organization from here, never from inside it:
//! these routes show its AI without any key, and nothing of its projects, issues or pages.

use axum::extract::{Path, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use hub_app::db::query_all;
use hub_app::services::{limits, storage};
use hub_app::{App, AuthUser};
use hub_core::{Id, InstanceLimits, InstanceStorage, OrgAiLimits, OrgLimits, OrgStorage};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/modules/{id}", put(set_module))
        .route("/admin/orgs", get(organizations))
        .route("/admin/orgs/{id}/quota", put(set_quota))
        .route("/admin/limits", get(instance_limits).put(set_instance_limits))
        .route("/admin/orgs/{id}/limits", get(org_limits))
        .route("/admin/orgs/{id}/ai", put(set_org_ai))
        .route("/admin/orgs/{id}/modules/{module}", put(set_org_module))
}

/// The instance's limits, each with its default (the environment's value) and its range, and the
/// room kept free on the disk, which only the environment sets.
async fn instance_limits(State(app): State<App>, user: AuthUser) -> Reply<InstanceLimits> {
    user.require_operator()?;
    app.run(move |app| app.read(|connection| limits::instance(connection, &app.config))).await.map(Json)
}

/// Changes the instance's limits; each holds from the next time it is read (the next agent run
/// taken, the next comparison, the next round of mail, the next upload), without a restart.
async fn set_instance_limits(State(app): State<App>, user: AuthUser, Json(input): Json<limits::InstanceLimitsInput>) -> Reply<InstanceLimits> {
    user.require_operator()?;
    app.run(move |app| {
        let saved = app.db.write(|tx| limits::set_instance(tx, &app.config, &input))?;
        tracing::info!("the administrator changed the instance's limits");

        Ok(saved)
    })
    .await
    .map(Json)
}

/// What the administrator limits in one organization, and its AI without any key.
async fn org_limits(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<OrgLimits> {
    user.require_operator()?;
    app.run(move |app| app.read(|connection| limits::org_limits(connection, app, id))).await.map(Json)
}

/// Replaces what one organization's AI may do: off altogether, its providers and models, the
/// ceiling on its monthly spending. Written to that organization's audit log.
async fn set_org_ai(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<OrgAiLimits>) -> Reply<OrgLimits> {
    user.require_operator()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| limits::set_org_ai(tx, id, &input))?;

        app.read(|connection| limits::org_limits(connection, app, id))
    })
    .await
    .map(Json)
}

/// Switches a module off for one organization alone, or on again. Written to its audit log.
async fn set_org_module(State(app): State<App>, user: AuthUser, Path((id, module)): Path<(Id, String)>, Json(request): Json<ModuleRequest>) -> Reply<OrgLimits> {
    user.require_operator()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| limits::set_org_module(tx, id, &module, request.enabled))?;

        app.read(|connection| limits::org_limits(connection, app, id))
    })
    .await
    .map(Json)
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
