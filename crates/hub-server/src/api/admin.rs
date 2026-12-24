//! Instance administration, which only the instance's administrator (its operator) does:
//! switching modules, the storage quota of each organization (TEAM-63), the limits on what costs
//! (`services::limits`): the instance's own, and for each organization its AI and the modules
//! switched off for it; and suspending an organization (`services::suspension`, TEAM-178) or an
//! account (`services::accounts`, TEAM-181) and restoring it, and deleting the account of somebody who
//! cannot sign in to do it (`services::account_deletion`, TEAM-184); and asking everybody to load the
//! page again (TEAM-195). The administrator limits an
//! organization from here, never from inside it: these routes show its AI without any key, the names
//! and addresses of its owners and how many people it has, and nothing of its projects, issues or
//! pages.
//!
//! `/admin/orgs` is what the Storage and Limits tabs read and set. `/admin/organizations` is the
//! Organizations tab's: the list with the owners, and what is done to an organization as a whole,
//! each a `POST` that says what it does. Nothing under either deletes an organization, which only its
//! owners ask for (`/org/deletion`). `/admin/accounts` is the same tab's: an account is looked for,
//! and suspended, by its exact address, which goes in the body so that no log of requests keeps it.
//! `/admin/terms` is the text of the terms such an account accepted (TEAM-198). `/admin/messages` are the
//! administrator's messages to every account or to owners (`services::messages`, TEAM-200).

use axum::extract::{Path, State};
use axum::http::header::{CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hub_app::auth::EvenFrozen;
use hub_app::db::query_all;
use hub_app::services::messages::{self, InstanceMessageInput};
use hub_app::services::{account_deletion, accounts, audit, limits, storage, suspension};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::{
    Id, InstanceAccount, InstanceLimits, InstanceMessage, InstanceOrganization, InstanceStorage, MessagePreview, OrgAiLimits, OrgLimits, OrgStorage,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;
use super::stream::RELOAD;
use crate::landing::POLICY;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/accounts/delete", post(delete_account))
        .route("/admin/accounts/find", post(find_account))
        .route("/admin/accounts/suspend", post(suspend_account))
        .route("/admin/accounts/suspended", get(suspended_accounts))
        .route("/admin/accounts/{id}/restore", post(restore_account))
        .route("/admin/messages", get(sent_messages).post(send_message))
        .route("/admin/messages/preview", post(preview_message))
        .route("/admin/modules/{id}", put(set_module))
        .route("/admin/organizations", get(organizations))
        .route("/admin/organizations/{id}/suspend", post(suspend))
        .route("/admin/organizations/{id}/restore", post(restore))
        .route("/admin/reload", post(ask_to_reload))
        .route("/admin/orgs", get(instance_storage))
        .route("/admin/orgs/{id}/quota", put(set_quota))
        .route("/admin/limits", get(instance_limits).put(set_instance_limits))
        .route("/admin/orgs/{id}/limits", get(org_limits).put(set_org_counts))
        .route("/admin/orgs/{id}/ai", put(set_org_ai))
        .route("/admin/orgs/{id}/modules/{module}", put(set_org_module))
        .route("/admin/terms/{version}/{language}", get(terms_text))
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

/// Sets how many people and projects one organization may have, or gives it the instance's default
/// again. Written to that organization's audit log.
async fn set_org_counts(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<limits::OrgCountsInput>) -> Reply<OrgLimits> {
    user.require_operator()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| limits::set_org_counts(tx, id, &input))?;

        app.read(|connection| limits::org_limits(connection, app, id))
    })
    .await
    .map(Json)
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

/// The administrator, in the browser: an API token that leaked, or a runner's, suspends nobody, looks
/// for nobody's account and does not read the owners' addresses.
fn in_person(user: &AuthUser) -> ApiResult<()> {
    user.require_operator()?;

    if user.via_token {
        return Err(ApiError::forbidden("Organizations and accounts are looked up, suspended and restored in the browser, not with an API token"));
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

#[derive(Deserialize)]
struct AccountRequest {
    #[serde(default)]
    email: String,
}

/// The account with this exact address, or `null`. Asked for as a write is, but it changes nothing, so
/// it is answered also while the administrator's own organization can only be read.
async fn find_account(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(request): Json<AccountRequest>) -> Reply<Option<InstanceAccount>> {
    in_person(&user)?;
    app.run(move |app| app.read(|connection| accounts::find(app, connection, &request.email))).await.map(Json)
}

/// The accounts that are suspended, for restoring them.
async fn suspended_accounts(State(app): State<App>, user: AuthUser) -> Reply<Vec<InstanceAccount>> {
    in_person(&user)?;
    app.run(move |app| app.read(|connection| accounts::suspended(app, connection))).await.map(Json)
}

#[derive(Deserialize)]
struct SuspendAccountRequest {
    #[serde(default)]
    email: String,
    /// Why, for the administrators to read and the person to be mailed.
    #[serde(default)]
    reason: String,
}

/// Suspends the account with this exact address: from now on nobody acts as it. Written, without the
/// reason, to the audit log of each of the person's organizations.
async fn suspend_account(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(request): Json<SuspendAccountRequest>) -> Reply<Value> {
    in_person(&user)?;
    app.run(move |app| accounts::suspend(app, &user.actor(), &request.email, &request.reason)).await?;

    Ok(Json(json!({ "ok": true })))
}

/// Restores a suspended account. Written to the same logs.
async fn restore_account(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>) -> Reply<Value> {
    in_person(&user)?;
    app.run(move |app| accounts::restore(app, &user.actor(), id)).await?;

    Ok(Json(json!({ "ok": true })))
}

/// The page of the terms an account accepted, as it was then (`InstanceAccount::terms`).
async fn terms_text(State(app): State<App>, user: AuthUser, Path((version, language)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    in_person(&user)?;
    let text = app.run(move |app| app.read(|connection| accounts::terms_text(connection, &version, &language))).await?;

    Ok(([(CONTENT_TYPE, "text/html; charset=utf-8"), (CONTENT_SECURITY_POLICY, POLICY)], text))
}

/// The messages sent, each with how many accounts it went to and how many it did not reach.
async fn sent_messages(State(app): State<App>, user: AuthUser) -> Reply<Vec<InstanceMessage>> {
    in_person(&user)?;
    app.run(move |app| app.read(messages::list)).await.map(Json)
}

/// How many accounts would get a message, and the letter they would read. It changes nothing.
async fn preview_message(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(input): Json<InstanceMessageInput>) -> Reply<MessagePreview> {
    in_person(&user)?;
    app.run(move |app| app.read(|connection| messages::preview(app, connection, input))).await.map(Json)
}

/// Queues a message for everybody it is for. The same key again answers with the message there is.
async fn send_message(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(input): Json<InstanceMessageInput>) -> Reply<InstanceMessage> {
    in_person(&user)?;
    app.run(move |app| app.write(user.actor(), |tx| messages::send(tx, input))).await.map(Json)
}

#[derive(Deserialize)]
struct DeleteAccountRequest {
    #[serde(default)]
    email: String,
    /// The organizations the administrator read would go with the account; another one refuses it.
    #[serde(default)]
    organizations: Vec<Id>,
}

/// Deletes the account with this exact address for its person, who cannot sign in and has asked for it
/// (`account_deletion::delete_for`); refused for somebody who can.
async fn delete_account(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(request): Json<DeleteAccountRequest>) -> Reply<Value> {
    in_person(&user)?;
    app.run_blocking(move |app| account_deletion::delete_for(app, &request.email, &request.organizations)).await?;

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

/// Asks everybody who has the web interface open, in every organization, to load the page again
/// (TEAM-195). Said once: a tab that is not connected at that moment does not hear it. It is one event,
/// which the live stream passes to all of them: one for each would push the first out of the stream on an
/// instance with many. Written as the instance, for nobody is told which account asked.
async fn ask_to_reload(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> Reply<Value> {
    user.require_operator()?;

    if user.via_token {
        return Err(ApiError::forbidden("Everybody is asked to reload the page from the browser, not with an API token"));
    }

    app.run(move |app| app.write(Actor::system(audit::INSTANCE), |tx| tx.emit_in(user.org, RELOAD, None, json!({})))).await?;

    Ok(Json(json!({ "ok": true })))
}
