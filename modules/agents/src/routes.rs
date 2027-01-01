//! The routes of `docs/agent-runs.md`: for people, for runners, and the settings.

use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use hub_app::access::project_access;
use hub_app::services::audit;
use hub_app::auth::{EvenFrozen, RunnerOrMember};
use hub_app::{Actor, ApiResult, App, AuthUser};
use hub_core::Id;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::proposals::{self, Decision, Report, Settlement};
use crate::run_defaults;
use crate::runs::{self, Claim, Heartbeat, NewEvent, NewRun, RunFilter, RunPatch, AI_LABEL};
use crate::settings::{self, SettingsInput};
use crate::types::{
    AgentModel, AgentModelsRefresh, AgentProposal, AgentProposalKind, AgentProvider, AgentRun, AgentRunChanges, AgentRunChoice, AgentRunDefaults, AgentRunDetail,
    AgentRunner, AgentSettings, AgentTrust,
};

type Reply<T> = ApiResult<Json<T>>;

pub fn router() -> Router<App> {
    Router::new()
        .route("/issues/{key}/runs", get(issue_runs).post(start_run))
        .route("/runs", get(list_runs))
        .route("/runs/claim", post(claim))
        .route("/runs/{id}", get(get_run).patch(patch_run))
        .route("/runs/{id}/cancel", post(cancel))
        .route("/runs/{id}/answer", post(answer))
        .route("/runs/{id}/events", post(add_event))
        .route("/runs/{id}/git-token", post(git_token))
        .route("/runs/{id}/proposals", post(add_proposal))
        .route("/proposals/{id}/decide", post(decide))
        .route("/proposals/{id}/settle", post(settle))
        .route("/proposals/{id}/result", post(report))
        .route("/runs/{id}/changes", get(get_changes).put(put_changes))
        .route("/runners", get(runners))
        .route("/runners/heartbeat", post(heartbeat))
        .route("/settings", get(get_settings).put(put_settings))
        .route("/providers/{id}/models", get(provider_models))
        .route("/providers/{id}/models/refresh", post(refresh_provider_models))
        .route("/projects/{key}/trust", get(get_trust).put(put_trust))
        .route("/projects/{key}/runs", post(start_project_run))
        .route("/projects/{key}/source-paths", post(source_paths))
        .route("/run-defaults", get(get_run_defaults))
        .route("/run-defaults/personal", put(put_personal_run_default))
        .route("/projects/{key}/run-default", put(put_project_run_default))
}

/// What a runner does is recorded under the agent's name, so the requester hears about it.
fn agent() -> Actor {
    Actor::system(AI_LABEL)
}

// ---------- for people ----------

async fn start_run(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(new): Json<NewRun>) -> Reply<AgentRun> {
    app.run(move |app| app.write(user.actor(), |tx| runs::create(tx, &user, &key, &new))).await.map(Json)
}

async fn source_paths(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<crate::verification::Discover>) -> Reply<Value> {
    app.run(move |app| crate::verification::discover(app, &user, &key, input)).await.map(Json)
}

async fn start_project_run(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(new): Json<NewRun>) -> Reply<AgentRun> {
    app.run(move |app| app.write(user.actor(), |tx| runs::create_for_project(tx, &user, &key, &new))).await.map(Json)
}

async fn issue_runs(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<Vec<AgentRun>> {
    app.run(move |app| app.read(|connection| runs::list_for_issue(connection, &user, &key))).await.map(Json)
}

async fn list_runs(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Query(filter): Query<RunFilter>) -> Reply<Vec<AgentRun>> {
    app.run(move |app| app.read(|connection| runs::list(connection, &user, &filter))).await.map(Json)
}

async fn get_run(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>) -> Reply<AgentRunDetail> {
    app.run(move |app| {
        app.read(|connection| {
            runs::run_access(connection, &user, id)?;

            runs::detail(connection, id)
        })
    })
    .await
    .map(Json)
}

/// Also while the organization is to be deleted (TEAM-63): a run can always be stopped.
async fn cancel(State(app): State<App>, EvenFrozen(user): EvenFrozen, Path(id): Path<Id>) -> Reply<AgentRun> {
    app.run(move |app| app.write(user.actor(), |tx| runs::cancel(tx, &user, id))).await.map(Json)
}

#[derive(Deserialize)]
struct TextRequest {
    text: String,
}

async fn answer(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<TextRequest>) -> Reply<AgentRunDetail> {
    app.run(move |app| app.write(user.actor(), |tx| runs::answer(tx, &user, id, &request.text))).await.map(Json)
}

async fn decide(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(decision): Json<Decision>) -> Reply<AgentRunDetail> {
    app.run_blocking(move |app| proposals::decide(app, &user, id, &decision)).await.map(Json)
}

async fn runners(State(app): State<App>, user: AuthUser) -> Reply<Vec<AgentRunner>> {
    app.run(move |app| app.read(|connection| runs::runners(connection, &user, Utc::now()))).await.map(Json)
}

/// Never asks OpenRouter: a provider with a catalog lists the one kept, or its default alone.
async fn get_settings(State(app): State<App>, user: AuthUser) -> Reply<AgentSettings> {
    app.run(move |app| {
        let loaded = app.read(|connection| settings::load(app, connection, user.org, user.is_owner(), Utc::now()))?;

        Ok(settings::with_cached_catalogs(app, loaded))
    })
    .await
    .map(Json)
}

/// An OpenRouter model is checked against its catalog, fetched before the transaction opens.
async fn put_settings(State(app): State<App>, user: AuthUser, Json(input): Json<SettingsInput>) -> Reply<AgentSettings> {
    user.require_owner()?;
    app.run(move |app| {
        settings::check_addresses(app, &input)?;
        let catalog = settings::catalog_for_save(app, user.org, &input)?;
        let saved = app.db.write(|tx| {
            let before = audit::Snapshot::take(tx, user.org, "agents")?;
            settings::save(app, tx, user.org, &input, catalog.as_ref())?;
            audit::settings_changed(tx, &user.actor(), user.org, before)?;

            settings::load(app, tx, user.org, true, Utc::now())
        })?;

        Ok(settings::with_cached_catalogs(app, saved))
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct ModelsQuery {
    /// Fetch OpenRouter's catalog again now (the pickers' "refresh prices"), at most once a minute.
    #[serde(default)]
    refresh: bool,
}

/// The models of one provider, for anyone in the organization, as the settings are: the list of
/// Anthropic, OpenAI or Z.AI, OpenRouter's catalog (502 when OpenRouter cannot be reached and none is kept).
/// `?refresh=true` has the catalog fetched again, unless it was less than a minute ago.
async fn provider_models(State(app): State<App>, user: AuthUser, Path(id): Path<String>, Query(query): Query<ModelsQuery>) -> Reply<Vec<AgentModel>> {
    let provider = AgentProvider::parse(&id).ok_or_else(|| hub_app::ApiError::not_found("Provider"))?;

    app.run(move |app| settings::models(app, user.org, provider, query.refresh)).await.map(Json)
}

/// The pickers' "refresh prices" (TEAM-11, TEAM-12): the models fetched again now, at most once a
/// minute for each address, with how that went, so that the person is told why nothing changed.
async fn refresh_provider_models(State(app): State<App>, user: AuthUser, Path(id): Path<String>) -> Reply<AgentModelsRefresh> {
    let provider = AgentProvider::parse(&id).ok_or_else(|| hub_app::ApiError::not_found("Provider"))?;

    app.run(move |app| settings::refresh_models(app, user.org, provider)).await.map(Json)
}

async fn get_trust(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<AgentTrust> {
    app.run(move |app| app.read(|connection| proposals::trust(connection, project_access(connection, &user, &key)?.id))).await.map(Json)
}

async fn put_trust(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(trust): Json<AgentTrust>) -> Reply<AgentTrust> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let access = project_access(tx, &user, &key)?;
            access.require_admin()?;
            proposals::set_trust(tx, access.id, &trust)?;
            tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))?;

            proposals::trust(tx, access.id)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct DefaultsQuery {
    /// The project the run is for; absent: the caller's own default alone (their settings).
    project: Option<String>,
}

/// What the picker of a run in code starts with (TEAM-39): the caller's default, the project's,
/// the one that wins, and the pairs there are.
async fn get_run_defaults(State(app): State<App>, user: AuthUser, Query(query): Query<DefaultsQuery>) -> Reply<AgentRunDefaults> {
    app.run(move |app| app.read(|connection| run_defaults::defaults(connection, &user, query.project.as_deref()))).await.map(Json)
}

/// The caller's own default in this organization; `null` clears it.
async fn put_personal_run_default(State(app): State<App>, user: AuthUser, Json(choice): Json<Option<AgentRunChoice>>) -> Reply<AgentRunDefaults> {
    app.run(move |app| app.write(user.actor(), |tx| run_defaults::set_personal(tx, &user, choice.as_ref()))).await.map(Json)
}

/// The project's default, for its administrators; `null` clears it.
async fn put_project_run_default(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(choice): Json<Option<AgentRunChoice>>) -> Reply<AgentRunDefaults> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let saved = run_defaults::set_project(tx, &user, &key, choice.as_ref())?;
            let access = project_access(tx, &user, &key)?;
            tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))?;

            Ok(saved)
        })
    })
    .await
    .map(Json)
}

// ---------- for runners ----------

async fn heartbeat(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Json(beat): Json<Heartbeat>) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| runs::heartbeat(tx, &user, &beat))).await?;

    Ok(Json(json!({ "ok": true })))
}

/// The claimed run as `AgentRunDetail`, and for a runner nobody sits at `credentials`: what
/// it works on the run with (`docs/runners.md`). `null` when nothing is queued for the caller.
/// A run the runner can be given nothing for ends with the reason, which the runner is told.
async fn claim(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Json(wanted): Json<Claim>) -> Reply<Value> {
    app.run_blocking(move |app| {
        let claimed = app.write(agent(), |tx| {
            let Some(id) = runs::claim(tx, &user, &wanted)? else { return Ok(None) };

            Ok(Some((id, serde_json::to_value(runs::detail(tx, id)?).map_err(|error| hub_app::ApiError::internal(error.to_string()))?)))
        })?;
        let Some((id, mut claimed)) = claimed else { return Ok(Value::Null) };

        match runs::credentials(app, id) {
            Ok(Some(credentials)) => claimed["credentials"] = credentials,
            Ok(None) => {}
            Err(error) => {
                app.write(agent(), |tx| runs::refuse(tx, id, &error.message))?;

                return Err(error);
            }
        }

        Ok(claimed)
    })
    .await
    .map(Json)
}

/// A new `githubToken` for the runner holding the run, before the one it claimed with expires
/// or after it restarted (`docs/runners.md`).
async fn git_token(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>) -> Reply<Value> {
    app.run_blocking(move |app| {
        app.write(agent(), |tx| runs::held(tx, &user, id).map(|_| ()))?;

        runs::renewed_git_token(app, id)
    })
    .await
    .map(Json)
}

async fn add_event(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(event): Json<NewEvent>) -> Reply<Value> {
    let event_id = app.run(move |app| app.write(agent(), |tx| runs::record(tx, &runs::held(tx, &user, id)?, &event))).await?;

    Ok(Json(json!({ "id": event_id })))
}

#[derive(Deserialize)]
struct NewProposal {
    kind: AgentProposalKind,
    payload: Value,
}

async fn add_proposal(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(new): Json<NewProposal>) -> Reply<AgentProposal> {
    app.run_blocking(move |app| {
        app.write(agent(), |tx| runs::held(tx, &user, id).map(|_| ()))?;

        proposals::submit(app, agent(), id, new.kind, &new.payload)
    })
    .await
    .map(Json)
}

async fn settle(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(settlement): Json<Settlement>) -> Reply<AgentRunDetail> {
    app.run(move |app| app.write(Actor::user_via(user.id, AI_LABEL), |tx| proposals::settle(tx, &user, id, &settlement))).await.map(Json)
}

async fn report(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(report): Json<Report>) -> Reply<AgentRunDetail> {
    app.run(move |app| app.write(agent(), |tx| proposals::report(tx, &user, id, &report))).await.map(Json)
}

async fn get_changes(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>) -> Reply<AgentRunChanges> {
    app.run(move |app| app.read(|connection| runs::changes(connection, &user, id))).await.map(Json)
}

async fn put_changes(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(changes): Json<AgentRunChanges>) -> Reply<AgentRun> {
    app.run(move |app| app.write(agent(), |tx| runs::put_changes(tx, &user, id, &changes))).await.map(Json)
}

async fn patch_run(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(patch): Json<RunPatch>) -> Reply<AgentRun> {
    app.run(move |app| app.write(agent(), |tx| runs::report(tx, &user, id, &patch))).await.map(Json)
}
