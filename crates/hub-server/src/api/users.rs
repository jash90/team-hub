//! People.

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, patch};
use axum::{Json, Router};
use hub_app::services::users::{self, NewUser, UserPatch};
use hub_app::{auth, App, AuthUser};
use hub_core::{Id, OrgRole, Role, User};
use serde::Deserialize;

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new().route("/users", get(list_users).post(create_user)).route("/users/{id}", patch(update_user))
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
/// account an administrator of the instance.
async fn create_user(State(app): State<App>, user: AuthUser, Json(person): Json<NewPerson>) -> Reply<User> {
    user.require_owner()?;

    if person.new.role.is_some_and(|role| role != Role::Member) {
        user.require_operator()?;
    }

    let org_role = person.org_role.unwrap_or(OrgRole::Member);
    app.run(move |app| app.db.write(|tx| users::create_user(tx, user.org, org_role, &person.new))).await.map(Json)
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
