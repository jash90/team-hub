//! A person's own GitHub account, linked through the instance's GitHub App (TEAM-68). GitHub
//! confirms whose account it is, and that login becomes the person's `github_login`: nobody
//! types one any more. Their user token is kept for work done in their name.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_app::auth::{session_hash, EvenFrozen, MaybeUser};
use hub_app::app::get_setting;
use hub_app::db::{now_iso, query_one};
use hub_app::secrets::{clear_secret, get_secret, set_secret};
use hub_app::services::oauth::host_of;
use hub_app::services::{accounts, notifications, orgs};
use hub_app::{AfterDeletion, ApiError, ApiResult, App, AuthUser, Tx, UserToken};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::app::{exchange_code, fetch_user, new_state, refresh_user_token, registration, revoke_grant, take_state, UserGrant, DEFAULT_WEB_URL, WEB_URL_SETTING};
use crate::app_routes::{authorize_url, encode, redirect};
use crate::model::GithubLink;

/// The kind of the trip to GitHub and back that links an account.
pub const LINK_STATE: &str = "link";
/// Where the person lands back: their profile, which every member can see.
const PROFILE_PAGE: &str = "/settings/profile";
/// Among the instance's secrets as `user:{id}:…`. A dot keeps them apart from the keys people
/// paste themselves (`services::personal_keys`), whose names have none.
const USER_TOKEN: &str = "github.user_token";
const REFRESH_TOKEN: &str = "github.refresh_token";
/// What `notification.kind` calls the news that joining an organization ended the link, and its text.
const UNLINKED: &str = "github_link";
const UNLINKED_TEXT: &str = "The GitHub account you linked while signed in through another organization was unlinked when you joined this one; link it again in Settings → Profile";
/// A token with less than this left is renewed before it is handed out.
const REFRESH_MARGIN_MINUTES: i64 = 10;

fn stored_as(user_id: Id, name: &str) -> String {
    format!("user:{user_id}:{name}")
}

fn back(parameter: &str, value: &str) -> Response {
    redirect(format!("{PROFILE_PAGE}?{parameter}={}", encode(value)))
}

/// A person links and unlinks their account where they signed in themselves: a leaked API token
/// should not be enough to put somebody else's GitHub account in their name. Nor is a session
/// confined to one organization, while the link serves the person in another too.
fn in_person(app: &App, user: &AuthUser) -> ApiResult<()> {
    if user.via_token {
        return Err(ApiError::forbidden("Your GitHub account is linked in the browser, signed in, not with an API token"));
    }

    app.read(|connection| orgs::refuse_shared(app, connection, user))
}

struct Stored {
    login: String,
    expires_at: Option<DateTime<Utc>>,
    token: String,
    refresh: Option<String>,
}

impl Stored {
    fn handed_out(self) -> UserToken {
        UserToken { token: self.token, expires_at: self.expires_at.map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true)), login: self.login }
    }

    fn due(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|at| at - now < ChronoDuration::minutes(REFRESH_MARGIN_MINUTES))
    }
}

fn parse(at: Option<String>) -> Option<DateTime<Utc>> {
    at.and_then(|at| DateTime::parse_from_rfc3339(&at).ok()).map(|at| at.with_timezone(&Utc))
}

fn after(now: DateTime<Utc>, seconds: Option<i64>) -> Option<String> {
    seconds.map(|seconds| (now + ChronoDuration::seconds(seconds)).to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn stored(app: &App, user_id: Id) -> ApiResult<Option<Stored>> {
    app.read(|connection| {
        let link: Option<(String, Option<String>)> =
            query_one(connection, "SELECT login, expires_at FROM gh_user_link WHERE user_id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let Some((login, expires_at)) = link else { return Ok(None) };
        let key = &app.config.secret_key;
        let Some(token) = get_secret(connection, key, &stored_as(user_id, USER_TOKEN))? else { return Ok(None) };

        Ok(Some(Stored { login, expires_at: parse(expires_at), token, refresh: get_secret(connection, key, &stored_as(user_id, REFRESH_TOKEN))? }))
    })
}

/// Forgets a person's GitHub account: the link, its tokens and their login.
pub fn unlink(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM gh_user_link WHERE user_id = ?1", [user_id])?;
    clear_secret(connection, &stored_as(user_id, USER_TOKEN))?;
    clear_secret(connection, &stored_as(user_id, REFRESH_TOKEN))?;
    connection.execute("UPDATE user SET github_login = NULL WHERE id = ?1", [user_id])?;

    Ok(())
}

fn store_tokens(app: &App, connection: &Connection, user_id: Id, grant: &UserGrant) -> ApiResult<()> {
    let key = &app.config.secret_key;
    set_secret(connection, key, &stored_as(user_id, USER_TOKEN), &grant.access_token)?;

    match &grant.refresh_token {
        Some(refresh) => set_secret(connection, key, &stored_as(user_id, REFRESH_TOKEN), refresh),
        None => clear_secret(connection, &stored_as(user_id, REFRESH_TOKEN)),
    }
}

/// Links the GitHub account `github_user_id` (`login`) to the person, unless another person on the
/// instance has it. One linked in a confined session is marked with its organization
/// ([`member_joined`]).
fn link(app: &App, connection: &Connection, user: &AuthUser, github_user_id: i64, login: &str, grant: &UserGrant) -> ApiResult<()> {
    let user_id = user.id;
    let holder: Option<Id> = query_one(
        connection,
        "SELECT id FROM user WHERE github_login = ?1 AND id != ?2
         UNION SELECT user_id FROM gh_user_link WHERE github_user_id = ?3 AND user_id != ?2",
        (login, user_id, github_user_id),
        |row| row.get(0),
    )?;

    if holder.is_some() {
        return Err(ApiError::conflict("Another person on this instance has linked this GitHub account"));
    }

    let now = Utc::now();
    connection.execute(
        "INSERT INTO gh_user_link (user_id, github_user_id, login, expires_at, refresh_expires_at, linked_at, confined_to) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (user_id) DO UPDATE SET github_user_id = excluded.github_user_id, login = excluded.login,
             expires_at = excluded.expires_at, refresh_expires_at = excluded.refresh_expires_at, linked_at = excluded.linked_at,
             confined_to = excluded.confined_to",
        (user_id, github_user_id, login, after(now, grant.expires_in), after(now, grant.refresh_token_expires_in), now_iso(), user.only_org()),
    )?;
    store_tokens(app, connection, user_id, grant)?;
    connection.execute("UPDATE user SET github_login = ?1 WHERE id = ?2", (login, user_id))?;

    Ok(())
}

/// The people whose token is being renewed right now, per database. GitHub hands out a new refresh
/// token with each renewal and takes the old one only once, so two renewals at the same time would
/// see the second refused, and the person unlinked for nothing.
type Renewals = HashMap<(PathBuf, Id), Arc<Mutex<()>>>;
static RENEWING: LazyLock<Mutex<Renewals>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn renewal_lock(app: &App, user_id: Id) -> ApiResult<Arc<Mutex<()>>> {
    let mut locks = RENEWING.lock().map_err(|_| ApiError::internal("the renewal locks are poisoned"))?;

    Ok(locks.entry((app.config.database_path(), user_id)).or_default().clone())
}

/// The noreply address GitHub gives the account the person linked
/// (https://docs.github.com/en/account-and-profile/reference/email-addresses-reference): commits with it
/// are shown as theirs, and it gives no mailbox away.
pub fn commit_email(connection: &Connection, user_id: Id) -> ApiResult<Option<String>> {
    let linked: Option<(i64, String)> =
        query_one(connection, "SELECT github_user_id, login FROM gh_user_link WHERE user_id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let Some((id, login)) = linked else { return Ok(None) };
    let web = get_setting::<String>(connection, WEB_URL_SETTING)?.unwrap_or_else(|| DEFAULT_WEB_URL.to_string());

    Ok(Some(format!("{id}+{login}@users.noreply.{}", host_of(&web))))
}

/// The person's user token, renewed first when less than ten minutes are left. `None` when they
/// linked no account, or when GitHub no longer renews it: the link goes then, and they link again.
/// GitHub is asked outside any write.
pub fn user_token(app: &App, user_id: Id) -> ApiResult<Option<UserToken>> {
    let Some(found) = stored(app, user_id)? else { return Ok(None) };

    if !found.due(Utc::now()) {
        return Ok(Some(found.handed_out()));
    }

    let lock = renewal_lock(app, user_id)?;
    let _renewing = lock.lock().map_err(|_| ApiError::internal("a renewal lock is poisoned"))?;
    // Another request may have renewed it, or the person unlinked, while this one waited.
    let Some(found) = stored(app, user_id)? else { return Ok(None) };
    let now = Utc::now();

    if !found.due(now) {
        return Ok(Some(found.handed_out()));
    }

    let Some(refresh) = found.refresh.clone() else {
        // Nothing renews it: still good for a few minutes, then of no use.
        if found.expires_at.is_some_and(|at| at <= now) {
            app.db.write(|tx| unlink(tx, user_id))?;

            return Ok(None);
        }

        return Ok(Some(found.handed_out()));
    };

    let Some(grant) = refresh_user_token(app, &refresh)? else {
        app.db.write(|tx| {
            // Only the refresh token GitHub refused ends the link, not one stored since.
            if get_secret(tx, &app.config.secret_key, &stored_as(user_id, REFRESH_TOKEN))?.as_deref() == Some(refresh.as_str()) {
                unlink(tx, user_id)?;
            }

            Ok(())
        })?;

        return Ok(None);
    };

    let renewed = app.db.write(|tx| {
        let changed = tx.execute(
            "UPDATE gh_user_link SET expires_at = ?2, refresh_expires_at = coalesce(?3, refresh_expires_at) WHERE user_id = ?1",
            (user_id, after(now, grant.expires_in), after(now, grant.refresh_token_expires_in)),
        )?;

        if changed == 0 {
            return Ok(false);
        }

        store_tokens(app, tx, user_id, &grant)?;

        Ok(true)
    })?;

    Ok(renewed.then(|| UserToken { token: grant.access_token, expires_at: after(now, grant.expires_in), login: found.login }))
}

/// The GitHub login the person linked, if they linked one. Only what is stored: GitHub is not
/// asked, and the token is not renewed.
pub fn linked_login(connection: &Connection, user_id: Id) -> ApiResult<Option<String>> {
    query_one(connection, "SELECT login FROM gh_user_link WHERE user_id = ?1", [user_id], |row| row.get(0))
}

/// GitHub's number of the account the person linked, if they linked one. Only what is stored.
pub fn linked_github_id(connection: &Connection, user_id: Id) -> ApiResult<Option<i64>> {
    query_one(connection, "SELECT github_user_id FROM gh_user_link WHERE user_id = ?1", [user_id], |row| row.get(0))
}

fn link_state(connection: &Connection, user_id: Id) -> ApiResult<GithubLink> {
    let login = linked_login(connection, user_id)?;

    Ok(GithubLink { linked: login.is_some(), login, app_ready: registration(connection)?.is_some() })
}

pub async fn get_link(State(app): State<App>, user: AuthUser) -> ApiResult<Json<GithubLink>> {
    app.run(move |app| app.read(|connection| link_state(connection, user.id))).await.map(Json)
}

/// Where the browser goes to link the person's GitHub account. Also while their organization is to
/// be deleted (TEAM-63), as the way back from GitHub ([`authorized`]) is: the link is the account's.
pub async fn start_link(State(app): State<App>, EvenFrozen(user): EvenFrozen, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let session = session_hash(&headers);

    app.run(move |app| {
        in_person(app, &user)?;
        let registration = app.read(registration)?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))?;
        let state = app.db.write(|tx| new_state(tx, &user, session.as_deref(), LINK_STATE, None, &now_iso()))?;

        Ok(json!({ "url": authorize_url(app, &registration.client_id, &state)? }))
    })
    .await
    .map(Json)
}

/// Also while the person's organization is to be deleted (TEAM-63): unlinking takes access away, as
/// revoking an API token does.
pub async fn remove_link(State(app): State<App>, EvenFrozen(user): EvenFrozen) -> ApiResult<Json<GithubLink>> {
    app.run_blocking(move |app| {
        in_person(app, &user)?;
        // Read before the link goes: GitHub is asked only once nothing is held.
        let token = stored(app, user.id)?.map(|found| found.token);
        let state = app.db.write(|tx| {
            unlink(tx, user.id)?;

            link_state(tx, user.id)
        })?;

        if let Some(token) = token {
            revoke(app, user.id, &token);
        }

        Ok(state)
    })
    .await
    .map(Json)
}

fn revoke(app: &App, user_id: Id, token: &str) {
    if let Err(error) = revoke_grant(app, token) {
        tracing::warn!("the GitHub grant of user {user_id} was not revoked: {}", error.message);
    }
}

/// Forgets the GitHub account of `user_id`, whose account here is being deleted, and answers ending the
/// app's grant at GitHub, for when that has committed (`Module::account_deleting`).
pub fn account_deleting(tx: &Tx, user_id: Id) -> ApiResult<Option<AfterDeletion>> {
    let token = get_secret(tx, &tx.app().config.secret_key, &stored_as(user_id, USER_TOKEN))?;
    unlink(tx, user_id)?;
    tx.execute("DELETE FROM gh_oauth_state WHERE user_id = ?1", [user_id])?;

    Ok(token.map(|token| Box::new(move |app: &App| revoke(app, user_id, &token)) as AfterDeletion))
}

/// Ends the link of `user_id` that a session confined to another organization made, now that they are
/// in `org_id` as well, and tells them there (`Module::member_joined`): whoever runs the identity
/// provider of that other one may have chosen the account. The grant at GitHub stays until they end
/// it there; its tokens are gone from here.
pub fn member_joined(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    let elsewhere: Option<Id> =
        query_one(tx, "SELECT confined_to FROM gh_user_link WHERE user_id = ?1 AND confined_to != ?2", (user_id, org_id), |row| row.get(0))?;

    if elsewhere.is_some() {
        unlink(tx, user_id)?;
        notifications::notify_in_org(tx, user_id, org_id, UNLINKED, UNLINKED_TEXT)?;
    }

    Ok(())
}

/// Ends the link of whoever linked GitHub account `github_user_id`, when they revoked the app's
/// grant on GitHub (`github_app_authorization`): the tokens no longer work. True when somebody had.
pub fn unlink_github_user(connection: &Connection, github_user_id: i64) -> ApiResult<bool> {
    let linked: Option<Id> = query_one(connection, "SELECT user_id FROM gh_user_link WHERE github_user_id = ?1", [github_user_id], |row| row.get(0))?;
    let Some(user_id) = linked else { return Ok(false) };

    unlink(connection, user_id)?;

    Ok(true)
}

/// Ends every link, when the app is removed: their tokens were the app's.
pub fn unlink_everyone(connection: &Connection) -> ApiResult<()> {
    let linked: Vec<Id> = hub_app::db::query_all(connection, "SELECT user_id FROM gh_user_link", [], |row| row.get(0))?;

    for user_id in linked {
        unlink(connection, user_id)?;
    }

    Ok(())
}

/// GitHub sends the person back here, through the app's one callback address, once they have
/// authorized the app to link their account. It neither makes nor claims an installation.
pub async fn authorized(app: App, user: MaybeUser, session: Option<String>, query: HashMap<String, String>) -> Response {
    app.run(move |app| {
        let user = user.user.ok_or_else(|| ApiError::forbidden("Sign in to TeamHub, then link your GitHub account again"))?;
        in_person(app, &user)?;
        let given = query.get("state").ok_or_else(|| ApiError::bad_request("GitHub did not send the sign-in back"))?;

        if app.db.write(|tx| take_state(tx, given, &user, session.as_deref(), LINK_STATE))?.is_none() {
            return Err(ApiError::forbidden("This link did not start here, or took over an hour; link your account again"));
        }

        if query.contains_key("error") {
            return Err(ApiError::forbidden("The authorization was declined on GitHub"));
        }

        let code = query.get("code").ok_or_else(|| ApiError::bad_request("GitHub did not send an authorization code"))?;
        let grant = exchange_code(app, code)?;
        let (github_user_id, login) = fetch_user(app, &grant.access_token)?;

        app.db.write(|tx| {
            // The account may have been suspended or deleted while GitHub was asked.
            accounts::refuse_work(tx, user.id)?;
            // Or have joined another organization, which a confined session's link must not reach.
            orgs::refuse_shared(app, tx, &user)?;

            link(app, tx, &user, github_user_id, &login, &grant)
        })?;

        Ok(back("github", "linked"))
    })
    .await
    .unwrap_or_else(|error| back("error", &error.message))
}

/// Whether a value handed to GitHub is the one of a link, so that its return is told apart from
/// an installation's on the callback address both share.
pub fn is_link(connection: &Connection, state: Option<&str>) -> ApiResult<bool> {
    let Some(state) = state else { return Ok(false) };
    let kind: Option<String> = query_one(connection, "SELECT kind FROM gh_oauth_state WHERE state = ?1", [state], |row| row.get(0))?;

    Ok(kind.as_deref() == Some(LINK_STATE))
}
