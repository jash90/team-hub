//! The GitLab of an organization: its address and its token, which only an owner sets, changes or removes.
//! The token is sealed among the organization's secrets and never leaves in an answer, an error or a log.

use axum::extract::State;
use axum::Json;
use chrono::{Duration, SecondsFormat, Utc};
use hub_app::db::{now_iso, query_one};
use hub_app::secrets::{clear_org_secret, get_org_secret, org_secret_hint, set_org_secret};
use hub_app::services::audit::{self, Target};
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde_json::json;

use crate::client::{clean_base_url, Fault, Gitlab, Limits, TOKEN_REJECTED};
use crate::types::{GitlabConnection, GitlabConnectionInput};
use crate::{webhook, ID};

const TOKEN_SECRET: &str = "gitlab.token";
const DEFAULT_BASE_URL: &str = "https://gitlab.com";
const SCOPE: &str = "The token needs the scope read_api (or api) to read merge requests";

/// What the organization's GitLab is read with.
pub struct Connected {
    pub base_url: String,
    pub token: String,
    /// When this token was set. A read that began with another one writes nothing.
    pub stamp: String,
}

/// The organization's connection, or why there is none to read with: not connected, a rejected token, or
/// GitLab asked to wait.
pub fn connected(connection: &Connection, key: &[u8; 32], org_id: Id) -> ApiResult<Connected> {
    let missing = || ApiError::conflict("GitLab is not connected; an owner of the organization connects it in Settings → GitLab");
    let (base_url, stamp, error, held_until): (String, String, Option<String>, Option<String>) = query_one(
        connection,
        "SELECT base_url, connected_at, error, held_until FROM gl_connection WHERE org_id = ?1 AND connected_at IS NOT NULL",
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?
    .ok_or_else(missing)?;

    if let Some(error) = error {
        return Err(ApiError::upstream(error));
    }

    if held_until.is_some_and(|until| until > now_iso()) {
        return Err(Fault::Held(Default::default()).into());
    }

    let token = get_org_secret(connection, key, org_id, TOKEN_SECRET)?.ok_or_else(missing)?;

    Ok(Connected { base_url, token, stamp })
}

/// Stops the reading of an organization's GitLab until an owner sets a new token; every project read with
/// this one says why.
pub fn reject(tx: &Tx, org_id: Id, stamp: &str) -> ApiResult<()> {
    if tx.execute("UPDATE gl_connection SET error = ?1 WHERE org_id = ?2 AND connected_at = ?3", (TOKEN_REJECTED, org_id, stamp))? > 0 {
        projects_failed(tx, org_id, Some(TOKEN_REJECTED))?;
    }

    Ok(())
}

fn projects_failed(tx: &Tx, org_id: Id, error: Option<&str>) -> ApiResult<()> {
    tx.execute("UPDATE gh_repo SET sync_error = ?1 WHERE id IN (SELECT repo_id FROM gl_project WHERE org_id = ?2)", (error, org_id))?;

    Ok(())
}

/// Leaves the organization's GitLab alone for as long as it asked.
pub fn hold(tx: &Tx, org_id: Id, stamp: &str, wait: std::time::Duration) -> ApiResult<()> {
    // A day at most, whatever the header says.
    let wait = Duration::from_std(wait).unwrap_or(Duration::MAX).min(Duration::days(1));
    let until = (Utc::now() + wait).to_rfc3339_opts(SecondsFormat::Millis, true);
    tx.execute("UPDATE gl_connection SET held_until = ?1 WHERE org_id = ?2 AND connected_at = ?3", (until, org_id, stamp))?;

    Ok(())
}

fn read_connection(connection: &Connection, org_id: Id) -> ApiResult<GitlabConnection> {
    let projects = connection.query_row("SELECT count(*) FROM gl_project WHERE org_id = ?1", [org_id], |row| row.get(0))?;
    let token_hint = org_secret_hint(connection, org_id, TOKEN_SECRET)?;
    let now = now_iso();
    let stored = query_one(
        connection,
        "SELECT base_url, connected_at IS NOT NULL, username, expires_at, error, held_until FROM gl_connection WHERE org_id = ?1",
        [org_id],
        |row| {
            Ok(GitlabConnection {
                base_url: row.get(0)?,
                connected: row.get(1)?,
                token_hint: token_hint.clone(),
                username: row.get(2)?,
                expires_at: row.get(3)?,
                error: row.get(4)?,
                held_until: row.get::<_, Option<String>>(5)?.filter(|until| *until > now),
                projects,
                webhooks_left: Vec::new(),
            })
        },
    )?;

    Ok(stored.unwrap_or_else(|| GitlabConnection {
        base_url: DEFAULT_BASE_URL.to_string(),
        connected: false,
        token_hint: None,
        username: None,
        expires_at: None,
        error: None,
        held_until: None,
        projects,
        webhooks_left: Vec::new(),
    }))
}

/// The address `org_id` has now; refused when `base_url` is another one while projects are connected, since
/// their numbers mean nothing on another GitLab.
fn address_now(connection: &Connection, org_id: Id, base_url: &str) -> ApiResult<Option<String>> {
    let stored: Option<String> = query_one(connection, "SELECT base_url FROM gl_connection WHERE org_id = ?1", [org_id], |row| row.get(0))?;
    let projects: bool = connection.query_row("SELECT EXISTS (SELECT 1 FROM gl_project WHERE org_id = ?1)", [org_id], |row| row.get(0))?;

    if projects && stored.as_deref().is_some_and(|stored| stored != base_url) {
        return Err(ApiError::conflict("Projects of the GitLab at the current address are connected; disconnect them before you change the address"));
    }

    Ok(stored)
}

fn audit_address(tx: &Tx, org_id: Id, before: Option<&str>, after: Option<&str>) -> ApiResult<()> {
    if before == after {
        return Ok(());
    }

    tx.audit(
        org_id,
        AuditKind::SettingsChanged,
        Target::new("settings", None, ID),
        json!({ "changes": { "gitlab:base_url": audit::change(json!(before), json!(after)) } }),
    )
}

pub async fn get_connection(State(app): State<App>, user: AuthUser) -> ApiResult<Json<GitlabConnection>> {
    user.require_owner()?;

    app.run(move |app| app.read(|connection| read_connection(connection, user.org))).await.map(Json)
}

/// Connects the organization to a GitLab, or gives the connection a new token. GitLab is asked first whose
/// token it is, so that a wrong one is refused here and not at the first read.
pub async fn put_connection(State(app): State<App>, user: AuthUser, Json(input): Json<GitlabConnectionInput>) -> ApiResult<Json<GitlabConnection>> {
    user.require_owner()?;

    app.run_blocking(move |app| {
        let base_url = clean_base_url(&input.base_url)?;
        let token = input.token.trim().to_string();

        // Anything else could not be sent in a header either.
        if token.is_empty() || !token.chars().all(|character| character.is_ascii_graphic()) {
            return Err(ApiError::bad_request("Enter an access token from GitLab"));
        }

        app.config.outbound.check_url(&base_url)?;
        app.read(|connection| address_now(connection, user.org, &base_url))?;

        let go_on = || Ok(app.module_enabled(ID));
        let gitlab = Gitlab::new(&base_url, token.clone(), &app.config.outbound, Limits::SHORT, &go_on)?;
        let account = gitlab.user().map_err(|fault| match fault {
            Fault::Rejected => ApiError::bad_request(TOKEN_REJECTED),
            Fault::Forbidden => ApiError::bad_request(SCOPE),
            Fault::Missing => ApiError::bad_request("There is no GitLab at this address"),
            other => other.into(),
        })?;
        let username = account.username.ok_or_else(|| ApiError::bad_request("There is no GitLab at this address"))?;
        let about = gitlab.token().unwrap_or_default();

        if about.scopes.is_some_and(|scopes| !scopes.iter().any(|scope| scope == "read_api" || scope == "api")) {
            return Err(ApiError::bad_request(SCOPE));
        }

        app.write(user.actor(), |tx| {
            let stored = address_now(tx, user.org, &base_url)?;
            let before = audit::Snapshot::take(tx, user.org, ID)?;
            // Connected again: what happened on GitLab while there was no token moves no issue.
            tx.execute(
                "UPDATE gl_project SET moves_from = NULL
                 WHERE org_id = ?1 AND EXISTS (SELECT 1 FROM gl_connection WHERE org_id = ?1 AND connected_at IS NULL)",
                [user.org],
            )?;
            set_org_secret(tx, &app.config.secret_key, user.org, TOKEN_SECRET, &token)?;
            tx.execute(
                "INSERT INTO gl_connection (org_id, base_url, username, expires_at, connected_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (org_id) DO UPDATE SET base_url = excluded.base_url, username = excluded.username,
                    expires_at = excluded.expires_at, connected_at = excluded.connected_at, error = NULL, held_until = NULL",
                (user.org, &base_url, &username, &about.expires_at, &tx.now),
            )?;
            // What the token before could not do is tried again.
            projects_failed(tx, user.org, None)?;
            tx.execute("UPDATE gl_project SET hook_checked_at = NULL WHERE org_id = ?1", [user.org])?;
            audit_address(tx, user.org, stored.as_deref(), Some(&base_url))?;
            audit::settings_changed(tx, &user.actor(), user.org, before)?;

            read_connection(tx, user.org)
        })
    })
    .await
    .map(Json)
}

/// Removes the token, and with it the reading. What was read stays with the projects it was read for; as
/// long as one has a GitLab project connected, the address stays too. The webhooks go from GitLab first, as
/// long as there is a token to remove them with, and the answer names the projects where one may have stayed.
pub async fn delete_connection(State(app): State<App>, user: AuthUser) -> ApiResult<Json<GitlabConnection>> {
    user.require_owner()?;

    app.run_blocking(move |app| {
        let removed = webhook::take_down(app, user.org, "org_id", user.org)?;

        app.write(user.actor(), |tx| {
            let left = webhook::left(tx, "org_id", user.org, &removed)?;
            let before = audit::Snapshot::take(tx, user.org, ID)?;
            clear_org_secret(tx, user.org, TOKEN_SECRET)?;
            clear_org_secret(tx, user.org, webhook::SECRET)?;
            // Where a webhook stayed, its address does too: connected again, it is found there and replaced.
            let kept: Vec<Id> = left.iter().map(|hook| hook.repo_id).collect();
            tx.execute(
                "UPDATE gl_project SET hook_id = NULL, hook_seen_at = NULL, hook_error = NULL, hook_checked_at = NULL, wanted = 0,
                    hook_url = CASE WHEN repo_id IN (SELECT value FROM json_each(?2)) THEN hook_url END
                 WHERE org_id = ?1",
                (user.org, json!(kept).to_string()),
            )?;
            let gone: Option<String> = query_one(
                tx,
                "DELETE FROM gl_connection WHERE org_id = ?1 AND NOT EXISTS (SELECT 1 FROM gl_project WHERE org_id = ?1) RETURNING base_url",
                [user.org],
                |row| row.get(0),
            )?;
            tx.execute(
                "UPDATE gl_connection SET username = NULL, expires_at = NULL, error = NULL, held_until = NULL, connected_at = NULL WHERE org_id = ?1",
                [user.org],
            )?;
            audit_address(tx, user.org, gone.as_deref(), None)?;
            audit::settings_changed(tx, &user.actor(), user.org, before)?;

            Ok(GitlabConnection { webhooks_left: left.into_iter().map(|hook| hook.full_name).collect(), ..read_connection(tx, user.org)? })
        })
    })
    .await
    .map(Json)
}
