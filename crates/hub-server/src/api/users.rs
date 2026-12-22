//! People.

use axum::extract::{Path, State};
use axum::http::header::SET_COOKIE;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use hub_app::client::ClientIp;
use hub_app::services::account_deletion;
use hub_app::services::audit::Target;
use hub_app::services::invitations::{self, AddressInput, Delivery};
use hub_app::services::membership;
use hub_app::services::org_deletion;
use hub_app::services::orgs;
use hub_app::services::signup;
use hub_app::services::users::{self, NewUser, UserPatch};
use hub_app::auth::{Account, EvenFrozen};
use hub_app::{auth, ApiError, ApiResult, App, AuthUser};
use hub_core::{AccountDeletion, AuditKind, Id, OrgRole, Role, User};
use serde::Deserialize;
use serde_json::{json, Value};

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", patch(update_user))
        .route("/me", patch(update_me))
        .route("/me/deletion", get(deletion_plan).post(delete_me))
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
    /// The language of the message an invitation sends, when the address has an account already.
    #[serde(default)]
    language: String,
}

/// An owner adds somebody to their organization. Only the instance's administrator makes a new
/// account an administrator of the instance.
///
/// An address an account has already, in another organization, in none, or of somebody who left
/// this one, makes no account and is no conflict: the account is invited, joins once its owner
/// accepts, and keeps its own name and password, so a typed one is not used
/// (`invitations::invite_address`, which wins over taking a former member back as they were).
/// The answer is then the pending invitation, what the owner typed and nothing of the account;
/// it is not the account a new address gets, so this form does tell the owner that the address
/// has one (a new address becomes one of the organization's people at once, which no answer could
/// hide). The message goes out when e-mail is set up. Without it the person answers once signed in
/// if their account has proven its address; the answer carries the link for the owner to hand
/// over when the account is blank; anybody else answers through a link the operator prints
/// (`invitations::Delivery::WhenPossible`). In an organization whose owners type no password
/// (`signup::types_no_password`) the message must go out (`Delivery::Mail`): when it cannot, the
/// request fails and nothing is kept, so no link is ever handed to the owner there. An address of
/// somebody who is already one of the organization's people is a conflict.
async fn create_user(State(app): State<App>, user: AuthUser, client: ClientIp, Json(person): Json<NewPerson>) -> Reply<Value> {
    user.require_owner()?;

    if person.new.role.is_some_and(|role| role != Role::Member) {
        user.require_operator()?;
    }

    // Checked whoever the address belongs to: a password refused for a new address alone would
    // tell the owner which addresses have accounts.
    if let Some(password) = person.new.password.as_deref() {
        auth::check_password(password)?;
    }

    let org_role = person.org_role.unwrap_or(OrgRole::Member);
    app.run(move |app| {
        // A new address in such an organization is invited too, so nobody holds it before its
        // holder has read the mail (`signup::types_no_password`).
        let invites_only = app.read(|connection| signup::invites_only(connection, &user))?;

        if invites_only && person.new.password.is_some() {
            return Err(ApiError::forbidden("In this organization people set their own password: leave it empty, and the invitation mailed to them sets it"));
        }

        if invites_only || app.read(|connection| invitations::belongs_to_a_stranger(app, connection, user.org, &person.new.email))? {
            let input = AddressInput { name: person.new.name.clone(), email: person.new.email.clone(), org_role: Some(org_role), language: person.language.clone() };

            // There the message must go out: without it the owner would get the link to hand over,
            // and with it the password of an address they need not read.
            let delivery = if invites_only { Delivery::Mail } else { Delivery::WhenPossible };
            let (pending, link) = invitations::invite_address(app, &user, &input, delivery, &client)?;
            let mut answer = serde_json::to_value(pending)?;

            if let (Some(link), Some(fields)) = (link, answer.as_object_mut()) {
                fields.insert("link".to_string(), Value::String(link));
            }

            return Ok(answer);
        }

        let created = app.write(user.actor(), |tx| {
            let created = users::create_user(tx, user.org, org_role, &person.new)?;
            let mut detail = json!({ "role": org_role });

            // An account that administers the instance from the start says so, as a promotion does.
            if created.role != Role::Member {
                detail["instanceRole"] = json!(created.role);
            }

            tx.audit(user.org, AuditKind::MemberAdded, Target::new("user", Some(created.id), created.name.clone()), detail)?;

            Ok(created)
        })?;

        Ok(serde_json::to_value(created)?)
    })
    .await
    .map(Json)
}

async fn update_user(State(app): State<App>, user: AuthUser, client: ClientIp, headers: HeaderMap, Path(id): Path<Id>, Json(patch): Json<UserPatch>) -> Reply<User> {
    let keep = auth::cookie_value(&headers, auth::SESSION_COOKIE);

    if user.id == id && users::changes_email(&user.email, &patch) {
        app.signup_limits.count_address_change(user.id, &client)?;
    }

    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let before = users::get_member(tx, user.org, id)?;
            let changed = users::update_user(tx, &user, id, &patch)?;
            users::audit_changes(tx, &user, &before, &changed)?;

            if user.id == id && (patch.password.is_some() || !changed.email.eq_ignore_ascii_case(&user.email)) {
                users::end_other_sessions(tx, id, keep.as_deref())?;
            }

            Ok(changed)
        })
    })
    .await
    .map(Json)
}

/// The caller changes their own account: what `PATCH /users/{id}` does with their own id, and the
/// way a newcomer in no organization yet changes theirs (`users::change_newcomer`).
///
/// Changes of the address are counted (`signup::SignupLimits::count_address_change`), here and
/// there: an address in use is refused, which tells that somebody has it.
async fn update_me(State(app): State<App>, caller: Account, client: ClientIp, headers: HeaderMap, Json(patch): Json<UserPatch>) -> Reply<User> {
    let keep = auth::cookie_value(&headers, auth::SESSION_COOKIE);
    let current = match &caller {
        Account::Member(user) => &user.email,
        Account::Newcomer(newcomer) => &newcomer.email,
    };

    if users::changes_email(current, &patch) {
        app.signup_limits.count_address_change(caller.id(), &client)?;
    }

    app.run(move |app| {
        app.write(caller.actor(), |tx| {
            let (before, changed) = match &caller {
                Account::Member(user) => {
                    // An owner changes their own role or activity here as well as by their id, and
                    // the administrator of the instance their own role: the log says so either way.
                    let member = users::get_member(tx, user.org, user.id)?;

                    // Their role and whether they are active belong to the organization, which can
                    // only be read while it is to be deleted (TEAM-63); their account does not. A
                    // form that sends them as they are changes nothing of the organization.
                    let changes_org = patch.org_role.is_some_and(|role| Some(role) != member.org_role)
                        || patch.active.is_some_and(|active| active != member.active)
                        || patch.role.is_some_and(|role| role != member.role);

                    if changes_org {
                        org_deletion::refuse_if_frozen(tx, user.org)?;
                    }

                    let changed = users::update_user(tx, user, user.id, &patch)?;
                    users::audit_changes(tx, user, &member, &changed)?;

                    (user.email.clone(), changed)
                }
                Account::Newcomer(newcomer) => (newcomer.email.clone(), users::change_newcomer(tx, newcomer.id, &patch)?),
            };

            if patch.password.is_some() || !changed.email.eq_ignore_ascii_case(&before) {
                users::end_other_sessions(tx, caller.id(), keep.as_deref())?;
            }

            Ok(changed)
        })
    })
    .await
    .map(Json)
}

/// What deleting the caller's account does to each of their organizations, and what refuses it for now
/// (`account_deletion::plan`).
async fn deletion_plan(State(app): State<App>, caller: Account) -> Reply<AccountDeletion> {
    app.run(move |app| app.read(|connection| account_deletion::own_plan(app, connection, &caller))).await.map(Json)
}

#[derive(Deserialize)]
struct DeletionRequest {
    #[serde(default)]
    password: String,
    /// The organizations the caller read would go with the account; another one refuses it.
    #[serde(default)]
    organizations: Vec<Id>,
}

/// The caller deletes their account (`account_deletion::delete_own`), a newcomer in no organization too,
/// and one whose organization can only be read. The browser is signed out with it.
async fn delete_me(State(app): State<App>, caller: Account, client: ClientIp, Json(request): Json<DeletionRequest>) -> ApiResult<Response> {
    app.run_blocking(move |app| account_deletion::delete_own(app, &caller, &request.password, &request.organizations, &client)).await?;

    Ok(([(SET_COOKIE, auth::clear_session_cookie())], OK).into_response())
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
/// organization they are active in, or ends when there is none. Also while the organization is to
/// be deleted (TEAM-63): nobody has to wait for the deletion to be out of it, and its last owner
/// still stays (`membership::may_depart`), who can take the deletion back.
async fn leave(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> Reply<Value> {
    app.run(move |app| app.write(user.actor(), |tx| membership::remove(tx, user.org, user.id))).await?;

    Ok(OK)
}
