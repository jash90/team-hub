//! Instance administration: switching modules, which only the instance's administrator does.

use axum::extract::{Path, State};
use axum::routing::put;
use axum::{Json, Router};
use hub_app::db::query_all;
use hub_app::{App, AuthUser};
use hub_core::Id;
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new().route("/admin/modules/{id}", put(set_module))
}

#[derive(Deserialize)]
struct ModuleRequest {
    enabled: bool,
}

async fn set_module(State(app): State<App>, user: AuthUser, Path(id): Path<String>, Json(request): Json<ModuleRequest>) -> Reply<Value> {
    user.require_operator()?;
    app.run(move |app| {
        app.set_module_enabled(&id, request.enabled)?;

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
