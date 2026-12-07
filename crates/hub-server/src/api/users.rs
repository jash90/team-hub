//! People.

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use hub_app::services::membership;
use hub_app::services::orgs;
use hub_app::services::users::{self, NewUser, UserPatch};
use hub_app::{auth, App, AuthUser};
use hub_core::{Id, OrgRole, Role, User};
use serde::Deserialize;
use serde_json::Value;

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", patch(update_user))
        .route("/users/{id}/membership", delete(remove_member))
        .route("/org/leave", post(leave))
}

async fn list_users(State(app): State<App>, user: AuthUser) -> Reply<Vec<User>> {
    app.run(move |app| app.read(|connection| users::list_users(connection, user.org))).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewPerson {
    #[serde(flatten)]
    new: NewUser,
    /// A member unless the owner makes them an owner.
    #[serde(default)]
    org_role: Option<OrgRole>,
}

/// An owner adds somebody to their organization. Only the instance's administrator makes a new
/// account an administrator of the instance. Somebody who left the organization or was removed
/// from it is taken back by the address of their account, which stays as it is
/// (`membership::take_back`); any other address in use is a conflict.
async fn create_user(State(app): State<App>, user: AuthUser, Json(person): Json<NewPerson>) -> Reply<User> {
    user.require_owner()?;

    if person.new.role.is_some_and(|role| role != Role::Member) {
        user.require_operator()?;
    }

    let org_role = person.org_role.unwrap_or(OrgRole::Member);
    app.run(move |app| {
        app.db.write(|tx| match membership::take_back(tx, &user, &person.new.email, person.new.password.as_deref(), org_role)? {
            Some(id) => users::get_member(tx, user.org, id),
            None => users::create_user(tx, user.org, org_role, &person.new),
        })
    })
    .await
    .map(Json)
}

async fn update_user(State(app): State<App>, user: AuthUser, headers: HeaderMap, Path(id): Path<Id>, Json(patch): Json<UserPatch>) -> Reply<User> {
    let keep = auth::cookie_value(&headers, auth::SESSION_COOKIE);

    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let changed = users::update_user(tx, &user, id, &patch)?;

            if user.id == id && (patch.password.is_some() || !changed.email.eq_ignore_ascii_case(&user.email)) {
                users::end_other_sessions(tx, id, keep.as_deref())?;
            }

            Ok(changed)
        })
    })
    .await
    .map(Json)
}

/// An owner takes somebody out of their organization. The account stays, and so do the person's
/// other organizations; see `membership::remove` for what goes.
async fn remove_member(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    user.require_owner()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            orgs::require_member(tx, user.org, id)?;
            membership::remove(tx, user.org, id)
        })
    })
    .await?;

    Ok(OK)
}

/// The caller leaves the organization the request acts in. A session of theirs moves to another
/// organization they are active in, or ends when there is none.
async fn leave(State(app): State<App>, user: AuthUser) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| membership::remove(tx, user.org, user.id))).await?;

    Ok(OK)
}
