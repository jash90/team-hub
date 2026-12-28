//! The tokens of a connected app: made from a code (`token` with `authorization_code`), replaced
//! (`refresh_token`), taken back by the app (`revoke`) or by its person (`disconnect`), and checked
//! on every call of the MCP endpoint (`user_for_access_token`).

use chrono::Duration;
use hub_core::{AuditKind, ConnectedApp, Id};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use super::consent::canonical_resource;
use super::{authenticated, from_now, host_of, pkce_shaped, random, s256, ClientAuth, OAuthError, OAuthResult, ACCESS_PREFIX, REFRESH_PREFIX};
use crate::app::{Actor, App};
use crate::auth::{self, AuthUser};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};

/// How long an access token acts; the app refreshes it after.
pub const ACCESS_SECONDS: i64 = 3600;
/// How long a refresh token keeps an app connected that has not refreshed meanwhile.
const REFRESH_DAYS: i64 = 60;
const TARGET: &str = "oauth_app";

/// The form of `POST /oauth/token` (RFC 6749 §4.1.3, §6; RFC 7636 §4.5; RFC 8707).
#[derive(Debug, Default, Deserialize)]
pub struct TokenRequest {
    pub grant_type: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
    pub resource: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

/// What the app gets: in the clear here and nowhere else.
#[derive(Debug, Clone)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub scope: String,
}

/// A pair of new tokens: the clear ones for the app, and the digests and ends to store.
struct Fresh {
    tokens: Tokens,
    access_hash: String,
    access_expires_at: String,
    refresh_hash: String,
    refresh_expires_at: String,
}

fn fresh(scope: String) -> OAuthResult<Fresh> {
    let access_token = random(ACCESS_PREFIX)?;
    let refresh_token = random(REFRESH_PREFIX)?;

    Ok(Fresh {
        access_hash: auth::digest(&access_token),
        refresh_hash: auth::digest(&refresh_token),
        access_expires_at: from_now(Duration::seconds(ACCESS_SECONDS)),
        refresh_expires_at: from_now(Duration::days(REFRESH_DAYS)),
        tokens: Tokens { access_token, refresh_token, expires_in: ACCESS_SECONDS, scope },
    })
}

fn same_resource(asked: Option<&str>, granted: &str) -> OAuthResult<()> {
    if asked.is_some_and(|asked| canonical_resource(asked) != granted) {
        return Err(OAuthError::new(axum::http::StatusCode::BAD_REQUEST, "invalid_target", "The tokens were given for another resource"));
    }

    Ok(())
}

/// The token endpoint: a code or a refresh token for new tokens.
pub fn token(app: &App, caller: &ClientAuth, request: &TokenRequest) -> OAuthResult<Tokens> {
    let client = app.read(|connection| Ok(authenticated(connection, caller)))??;

    match request.grant_type.as_deref() {
        Some("authorization_code") => exchange(app, caller, &client.name, request),
        Some("refresh_token") => refresh(app, caller, request),
        Some(other) => Err(OAuthError::new(axum::http::StatusCode::BAD_REQUEST, "unsupported_grant_type", format!("grant_type {other} is not supported"))),
        None => Err(OAuthError::invalid_request("Send a grant_type")),
    }
}

/// An approved request, taken out of the table by whoever exchanges its code first.
struct Approved {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    resource: String,
    scope: String,
    expires_at: String,
    user_id: Id,
    org_id: Id,
    /// The session that said yes was confined to `org_id` (`AuthUser::confined`): so is the app.
    confined: bool,
}

fn exchange(app: &App, caller: &ClientAuth, client_name: &str, request: &TokenRequest) -> OAuthResult<Tokens> {
    let code = request.code.as_deref().filter(|code| !code.is_empty()).ok_or_else(|| OAuthError::invalid_request("Send the code"))?;
    let code_hash = auth::digest(code);
    // Whoever removes the row has the code: it is gone whatever comes next, so it works once.
    let approved = app.db.write(|tx| {
        let approved = query_one(
            tx,
            "SELECT client_id, redirect_uri, code_challenge, resource, scope, expires_at, user_id, org_id, confined FROM oauth_request
             WHERE code_hash = ?1 AND user_id IS NOT NULL AND org_id IS NOT NULL",
            [&code_hash],
            |row| {
                Ok(Approved {
                    client_id: row.get(0)?,
                    redirect_uri: row.get(1)?,
                    code_challenge: row.get(2)?,
                    resource: row.get(3)?,
                    scope: row.get(4)?,
                    expires_at: row.get(5)?,
                    user_id: row.get(6)?,
                    org_id: row.get(7)?,
                    confined: row.get(8)?,
                })
            },
        )?;

        tx.execute("DELETE FROM oauth_request WHERE code_hash = ?1", [&code_hash])?;

        Ok(approved)
    })?;
    let approved = approved.ok_or_else(|| OAuthError::invalid_grant("The code is wrong, used or expired"))?;

    if approved.expires_at <= now_iso() {
        return Err(OAuthError::invalid_grant("The code expired"));
    }

    if approved.client_id != caller.id {
        return Err(OAuthError::invalid_grant("The code was given to another app"));
    }

    if request.redirect_uri.as_deref().is_some_and(|uri| uri != approved.redirect_uri) {
        return Err(OAuthError::invalid_grant("redirect_uri is not the one the code was sent to"));
    }

    let verifier = request.code_verifier.as_deref().filter(|verifier| pkce_shaped(verifier)).ok_or_else(|| OAuthError::invalid_request("Send the PKCE code_verifier"))?;

    if s256(verifier) != approved.code_challenge {
        return Err(OAuthError::invalid_grant("The code_verifier does not match the code_challenge"));
    }

    same_resource(request.resource.as_deref(), &approved.resource)?;

    let fresh = fresh(approved.scope.clone())?;

    let granted = app.db.write(|tx| {
        // The person may have left the organization, or been switched off, in the meantime.
        if auth::acting_as_let_in(tx, approved.user_id, approved.org_id, approved.confined)?.is_none() {
            return Ok(false);
        }

        tx.execute("DELETE FROM oauth_grant WHERE refresh_expires_at < ?1", [now_iso()])?;
        tx.execute(
            "INSERT INTO oauth_grant
                 (client_id, user_id, org_id, scope, resource, access_hash, access_expires_at, refresh_hash, refresh_expires_at, created_at, confined)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            (
                &approved.client_id,
                approved.user_id,
                approved.org_id,
                &approved.scope,
                &approved.resource,
                &fresh.access_hash,
                &fresh.access_expires_at,
                &fresh.refresh_hash,
                &fresh.refresh_expires_at,
                now_iso(),
                approved.confined,
            ),
        )?;
        let grant_id = tx.last_insert_rowid();
        // The organization's owners see who can act in it, as with an API token: its name, never a token.
        let target = Target::new(TARGET, Some(grant_id), client_name);

        audit::record(tx, &Actor::user(approved.user_id), approved.org_id, AuditKind::ApiTokenCreated, target, json!({ "via": "oauth" }))?;

        Ok(true)
    })?;

    if !granted {
        return Err(OAuthError::invalid_grant("The person who said yes can no longer act in that organization"));
    }

    Ok(fresh.tokens)
}

fn refresh(app: &App, caller: &ClientAuth, request: &TokenRequest) -> OAuthResult<Tokens> {
    let token = request.refresh_token.as_deref().filter(|token| !token.is_empty()).ok_or_else(|| OAuthError::invalid_request("Send the refresh_token"))?;
    let hash = auth::digest(token);
    let found: Option<(Id, String, String, String, Id, Id, bool)> = app.read(|connection| {
        query_one(
            connection,
            "SELECT id, client_id, scope, resource, user_id, org_id, confined FROM oauth_grant WHERE refresh_hash = ?1 AND refresh_expires_at > ?2",
            (&hash, now_iso()),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
    })?;
    let Some((grant_id, client_id, scope, resource, user_id, org_id, confined)) = found else {
        return Err(OAuthError::invalid_grant("The refresh token is wrong, used, expired or revoked"));
    };

    if client_id != caller.id {
        return Err(OAuthError::invalid_grant("The refresh token was given to another app"));
    }

    same_resource(request.resource.as_deref(), &resource)?;

    let fresh = fresh(scope)?;
    let replaced = app.db.write(|tx| {
        if auth::acting_as_let_in(tx, user_id, org_id, confined)?.is_none() {
            return Ok(0);
        }

        // Replaced only if it is still the token sent: two refreshes at once get one pair between them.
        Ok(tx.execute(
            "UPDATE oauth_grant SET access_hash = ?1, access_expires_at = ?2, refresh_hash = ?3, refresh_expires_at = ?4 WHERE id = ?5 AND refresh_hash = ?6",
            (&fresh.access_hash, &fresh.access_expires_at, &fresh.refresh_hash, &fresh.refresh_expires_at, grant_id, &hash),
        )?)
    })?;

    if replaced == 0 {
        return Err(OAuthError::invalid_grant("The refresh token is used, or its person can no longer act in that organization"));
    }

    Ok(fresh.tokens)
}

/// The app gives up a token (RFC 7009): its grant goes, access and refresh token together. A token
/// that is not the app's, or no token at all, is answered the same, as the RFC asks.
pub fn revoke(app: &App, caller: &ClientAuth, token: &str) -> OAuthResult<()> {
    app.read(|connection| Ok(authenticated(connection, caller)))??;

    let hash = auth::digest(token);

    app.db.write(|tx| {
        let found: Option<(Id, Id, Id, String)> = query_one(
            tx,
            "SELECT g.id, g.user_id, g.org_id, c.name FROM oauth_grant g JOIN oauth_client c ON c.id = g.client_id
             WHERE (g.access_hash = ?1 OR g.refresh_hash = ?1) AND g.client_id = ?2",
            (&hash, &caller.id),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;

        if let Some((grant_id, user_id, org_id, name)) = found {
            tx.execute("DELETE FROM oauth_grant WHERE id = ?1", [grant_id])?;
            audit::record(tx, &Actor::user(user_id), org_id, AuditKind::ApiTokenRevoked, Target::new(TARGET, Some(grant_id), name), json!({ "via": "oauth" }))?;
        }

        Ok(())
    })?;

    Ok(())
}

/// The person an access token acts as, at `resource`: `None` when the token is unknown, expired,
/// given for another resource, or its person is no longer an active member of its organization, or
/// administers the instance, or the instance has single sign-on off, while the app is confined
/// (`AuthUser::confined`).
pub fn user_for_access_token(app: &App, token: &str, resource: &str) -> ApiResult<Option<AuthUser>> {
    let found = app.read(|connection| {
        query_one(
            connection,
            "SELECT g.user_id, g.org_id, g.id, g.resource, g.last_used_at, g.confined FROM oauth_grant g WHERE g.access_hash = ?1 AND g.access_expires_at > ?2",
            (auth::digest(token), now_iso()),
            |row| {
                Ok((
                    row.get::<_, Id>(0)?,
                    row.get::<_, Id>(1)?,
                    row.get::<_, Id>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, bool>(5)?,
                ))
            },
        )
    })?;
    let Some((user_id, org_id, grant_id, granted, last_used, confined)) = found else { return Ok(None) };

    if granted != canonical_resource(resource) || (confined && !app.config.sso) {
        return Ok(None);
    }

    let Some(user) = app.read(|connection| auth::acting_as_let_in(connection, user_id, org_id, confined))? else { return Ok(None) };
    let today = now_iso()[..10].to_string();

    if last_used.is_none_or(|at| !at.starts_with(&today)) {
        app.db.write(|tx| Ok(tx.execute("UPDATE oauth_grant SET last_used_at = ?1 WHERE id = ?2", (now_iso(), grant_id))?))?;
    }

    Ok(Some(AuthUser { via_token: true, ..user }))
}

/// The apps a person connected in the organization the request acts in, newest first.
pub fn connected_apps(connection: &Connection, user: &AuthUser) -> ApiResult<Vec<ConnectedApp>> {
    query_all(
        connection,
        "SELECT g.id, c.name, c.redirect_uris, g.created_at, g.last_used_at FROM oauth_grant g JOIN oauth_client c ON c.id = g.client_id
         WHERE g.user_id = ?1 AND g.org_id = ?2 ORDER BY g.id DESC",
        (user.id, user.org),
        |row| {
            let uris: String = row.get(2)?;
            let first = serde_json::from_str::<Vec<String>>(&uris).unwrap_or_default().into_iter().next().unwrap_or_default();

            Ok(ConnectedApp { id: row.get(0)?, name: row.get(1)?, redirect_host: host_of(&first), created_at: row.get(3)?, last_used_at: row.get(4)? })
        },
    )
}

/// The person disconnects an app: its tokens stop acting at once. A confined caller finds only those of
/// the organization they are in.
pub fn disconnect(connection: &Connection, user: &AuthUser, grant_id: Id) -> ApiResult<()> {
    let found: Option<(Id, String)> = query_one(
        connection,
        "SELECT g.org_id, c.name FROM oauth_grant g JOIN oauth_client c ON c.id = g.client_id WHERE g.id = ?1 AND g.user_id = ?2 AND (?3 IS NULL OR g.org_id = ?3)",
        (grant_id, user.id, user.only_org()),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some((org_id, name)) = found else { return Err(ApiError::not_found("App")) };

    connection.execute("DELETE FROM oauth_grant WHERE id = ?1", [grant_id])?;
    audit::record(connection, &Actor::user(user.id), org_id, AuditKind::ApiTokenRevoked, Target::new(TARGET, Some(grant_id), name), json!({ "via": "oauth" }))?;

    Ok(())
}

/// What apps a person connected, or were asked to, go: in one organization, or in all of them.
/// Called where their API tokens go (leaving an organization, a new password set through a link).
pub fn forget(connection: &Connection, user_id: Id, org_id: Option<Id>) -> ApiResult<()> {
    match org_id {
        Some(org_id) => {
            connection.execute("DELETE FROM oauth_grant WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
            connection.execute("DELETE FROM oauth_request WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?;
        }
        None => {
            connection.execute("DELETE FROM oauth_grant WHERE user_id = ?1", [user_id])?;
            connection.execute("DELETE FROM oauth_request WHERE user_id = ?1", [user_id])?;
        }
    }

    Ok(())
}
