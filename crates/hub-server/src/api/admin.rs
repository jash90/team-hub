//! Instance administration, which only the instance's administrator (its operator) does:
//! switching modules, the storage quota of each organization (TEAM-63), the limits on what costs
//! (`services::limits`): the instance's own, and for each organization its AI and the modules
//! switched off for it; and suspending an organization and restoring it (`services::suspension`,
//! TEAM-178). The administrator limits an organization from here, never from inside it: these routes
//! show its AI without any key, the names and addresses of its owners and how many people it has, and
//! nothing of its projects, issues or pages.
//!
//! `/admin/orgs` is what the Storage and Limits tabs read and set. `/admin/organizations` is the
//! Organizations tab's: the list with the owners, and what is done to an organization as a whole,
//! each a `POST` that says what it does. Nothing under either deletes an organization, which only its
//! owners ask for (`/org/deletion`).

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hub_app::auth::EvenFrozen;
use hub_app::db::query_all;
use hub_app::services::{limits, storage, suspension};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{Id, InstanceLimits, InstanceOrganization, InstanceStorage, OrgAiLimits, OrgLimits, OrgStorage};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/modules/{id}", put(set_module))
        .route("/admin/organizations", get(organizations))
        .route("/admin/organizations/{id}/suspend", post(suspend))
        .route("/admin/organizations/{id}/restore", post(restore))
        .route("/admin/orgs", get(instance_storage))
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

/// Every organization with its owners, their addresses among them, how many people it has, what its
/// files take, and whether it is suspended or to be deleted.
async fn organizations(State(app): State<App>, user: AuthUser) -> Reply<Vec<InstanceOrganization>> {
    in_person(&user)?;
    app.run(move |app| app.read(|connection| suspension::organizations(connection, app))).await.map(Json)
}

/// The administrator, in the browser: an API token that leaked, or a runner's, suspends nobody and
/// does not read the owners' addresses.
fn in_person(user: &AuthUser) -> ApiResult<()> {
    user.require_operator()?;

    if user.via_token {
        return Err(ApiError::forbidden("Organizations are listed, suspended and restored in the browser, not with an API token"));
    }

    Ok(())
}

#[derive(Deserialize)]
struct SuspendRequest {
    /// Why, for the organization's people to read.
    #[serde(default)]
    reason: String,
}

/// Suspends an organization: from now on its data can only be read. Written to its audit log.
async fn suspend(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>, Json(request): Json<SuspendRequest>) -> Reply<Value> {
    in_person(&user)?;
    app.run(move |app| suspension::suspend(app, &user.actor(), id, &request.reason)).await?;

    Ok(Json(json!({ "ok": true })))
}

/// Restores a suspended organization, also when it is the one the administrator's own session acts
/// in. Written to its audit log.
async fn restore(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>) -> Reply<Value> {
    in_person(&user)?;
    app.run(move |app| suspension::restore(app, &user.actor(), id)).await?;

    Ok(Json(json!({ "ok": true })))
}

/// Every organization with what its files take and its quota, and the instance's disk.
async fn instance_storage(State(app): State<App>, user: AuthUser) -> Reply<InstanceStorage> {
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
