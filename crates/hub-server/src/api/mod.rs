//! The core REST API, one file per resource. Handlers are thin: they move the request onto
//! the worker pool, check access, and call a service.

mod admin;
mod atlassian;
mod attachments;
mod boards;
mod comments;
mod filters;
mod invitations;
mod issues;
mod joining;
mod keys;
mod links;
mod mail;
mod notifications;
mod oauth;
mod orgs;
mod overview;
mod pairing;
mod planning;
mod project_config;
mod projects;
mod restricted;
mod runners;
mod search;
mod session;
mod shared;
mod sprints;
mod sso;
mod stream;
mod tasks;
mod users;
mod versions;
mod worklogs;

use axum::http::StatusCode;
use axum::{Json, Router};
use hub_app::App;
use serde_json::{json, Value};

/// Without the routes of single sign-on unless `sso`: while the instance has it off they are no routes.
pub fn router(sso: bool) -> Router<App> {
    let router = Router::new()
        .merge(session::routes())
        .merge(users::routes())
        .merge(invitations::routes())
        .merge(joining::routes())
        .merge(orgs::routes())
        .merge(projects::routes())
        .merge(project_config::routes())
        .merge(boards::routes())
        .merge(sprints::routes())
        .merge(versions::routes())
        .merge(issues::routes())
        .merge(comments::routes())
        .merge(links::routes())
        .merge(attachments::routes())
        .merge(worklogs::routes())
        .merge(search::routes())
        .merge(filters::routes())
        .merge(overview::routes())
        .merge(notifications::routes())
        .merge(mail::routes())
        .merge(restricted::routes())
        .merge(runners::routes())
        .merge(keys::routes())
        .merge(pairing::routes())
        .merge(planning::routes())
        .merge(oauth::routes())
        .merge(tasks::routes())
        .merge(stream::routes())
        .merge(admin::routes())
        .merge(atlassian::routes());

    if sso {
        router.merge(sso::routes())
    } else {
        router
    }
}

pub async fn not_found() -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "error": { "code": "not_found", "message": "No such endpoint" } })))
}
