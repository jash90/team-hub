//! A person's own sign-in at their organization's identity provider (TEAM-220): connecting it to the account they
//! have, from their profile, with the account's password, and disconnecting it. Connected this way, the address the
//! provider gives need not be the account's.

use std::collections::HashMap;

use hub_core::{AuditKind, Id, OwnSso};
use rusqlite::Connection;
use serde_json::json;

use super::oidc::{self, Problem, Trip};
use super::sign_in::unavailable;
use super::{callback_url, count, end_what_it_let_in, is_foreign, keep_trip, required, still_open, stored, take_trip, Finished, Purpose, CHANGED};
use crate::app::{Actor, App, Tx};
use crate::auth::{self, AuthUser};
use crate::client::ClientIp;
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::{org_deletion, users};

/// Where the person lands back in team-hub. A fixed address of this instance.
pub const PROFILE_PAGE: &str = "/settings/profile";

/// What `user` may connect, and whether they have. What is connected stays there to be disconnected after the
/// provider was switched off.
pub fn own(connection: &Connection, user: &AuthUser) -> ApiResult<OwnSso> {
    let found = query_one(
        connection,
        "SELECT s.issuer, i.created_at FROM org_sso s LEFT JOIN user_identity i ON i.org_id = s.org_id AND i.issuer = s.issuer AND i.user_id = ?2
         WHERE s.org_id = ?1 AND ((s.enabled = 1 AND NOT ?3) OR i.id IS NOT NULL)",
        (user.org, user.id, user.is_operator()),
        |row| Ok(OwnSso { issuer: row.get(0)?, connected_at: row.get(1)? }),
    )?;

    Ok(found.unwrap_or(OwnSso { issuer: None, connected_at: None }))
}

/// Refuses whoever is not signed in with their password in the browser: neither a token that leaked nor somebody a
/// provider let in changes how the account is signed in to. While a password does not open the organization
/// (`required`), nobody is told to sign in with one.
fn in_person(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<()> {
    if user.via_token {
        return Err(ApiError::forbidden("How you sign in is changed in the browser, signed in, not with an API token"));
    }

    if user.confined && required::refusal(app, connection, user.id, Some(user.org))?.is_some() {
        return Err(ApiError::forbidden("Your company account is the only way into this organization. You can change it while an owner lets members' passwords in"));
    }

    user.refuse_confined()
}

/// Refuses whoever may not connect a company account to their own.
pub fn may_connect(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<()> {
    in_person(app, connection, user)?;

    if user.is_operator() {
        return Err(ApiError::forbidden("The administrator of this instance signs in with a password alone"));
    }

    Ok(())
}

/// Where the person goes to sign in at the provider and so connect it, once they have given their `password`: a
/// session left open somewhere must not be enough to add another way into the account.
pub fn start(app: &App, user: &AuthUser, session_hash: &str, password: &str, client: &ClientIp) -> ApiResult<String> {
    app.read(|connection| may_connect(app, connection, user))?;
    count(&app.sso.trips, format!("person {}", user.id))?;
    users::confirm_password(app, user.id, password, client)?;
    let (provider, own) = app.read(|connection| Ok((stored(app, connection, user.org)?, own(connection, user)?)))?;

    if own.connected_at.is_some() {
        return Err(ApiError::conflict("Your company account is connected already"));
    }

    let Some((provider, updated_at)) = provider.filter(|_| own.issuer.is_some()) else {
        return Err(ApiError::conflict("The people of this organization do not sign in with a company account"));
    };
    let _waiting = app.sso.wait_for(user.org)?;
    let trip = Trip::new()?;
    let url = oidc::discover(app, &provider.issuer)
        .and_then(|metadata| oidc::sign_in_url(&metadata, &provider, &callback_url(app), &trip))
        .map_err(|problem| unavailable(user.org, problem))?;
    keep_trip(app, user, session_hash, Purpose::Connect, &trip, &updated_at)?;

    Ok(url)
}

/// What the person's return from the provider came to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Connected {
    Done,
    State,
    Organization,
    Declined,
    Provider,
    /// The account is not one of the company's.
    Foreign,
    /// Somebody else's account here has it already, or this one has another.
    Taken,
}

/// The provider sent the person back with `query`: connects the account they signed in to there.
pub fn finish(app: &App, user: &AuthUser, session_hash: &str, query: &HashMap<String, String>) -> ApiResult<Connected> {
    app.read(|connection| may_connect(app, connection, user))?;
    let state = query.get("state").map(String::as_str).unwrap_or_default();
    let taken = app.db.write(|tx| Ok((take_trip(tx, user, session_hash, Purpose::Connect, state)?, stored(app, tx, user.org)?)))?;
    let (trip, provider, updated_at) = match taken {
        (Err(Finished::OtherOrganization), _) => return Ok(Connected::Organization),
        (Err(_), _) | (_, None) => return Ok(Connected::State),
        (Ok(trip), Some((provider, updated_at))) => (trip, provider, updated_at),
    };
    let identified = {
        let _waiting = app.sso.wait_for(user.org)?;

        oidc::identify(app, user.org, &provider, &callback_url(app), &trip, query)
    };
    let identity = match identified {
        Ok(identity) => identity,
        Err(problem) => {
            tracing::warn!(org = user.org, problem = problem.code(), "connecting a company account did not work");

            return Ok(if problem == Problem::Declined { Connected::Declined } else { Connected::Provider });
        }
    };

    app.write(user.actor(), |tx| {
        // Whatever happened while the provider was asked: the freeze of an organization, which does not stop a GET
        // from the provider on its own, or the person's place in it.
        org_deletion::refuse_if_frozen(tx, user.org)?;
        let now = auth::acting_in(tx, user.id, user.org)?.ok_or_else(ApiError::unauthorized)?;
        may_connect(app, tx, &now)?;

        if !still_open(tx, user.org, &updated_at)? {
            return Ok(Connected::State);
        }

        if is_foreign(tx, user.org, &provider, &identity)? {
            return Ok(Connected::Foreign);
        }

        let holder: Option<Id> = query_one(
            tx,
            "SELECT user_id FROM user_identity WHERE org_id = ?1 AND issuer = ?2 AND subject = ?3",
            (user.org, &provider.issuer, &identity.subject),
            |row| row.get(0),
        )?;

        if holder.is_some() || subject_of(tx, user.org, &provider.issuer, user.id)?.is_some() {
            return Ok(Connected::Taken);
        }

        connect(tx, user.org, &provider.issuer, &identity.subject, user.id)?;

        Ok(Connected::Done)
    })
}

/// Whom the provider knows `user_id` as in `org_id`, once connected.
pub(super) fn subject_of(connection: &Connection, org_id: Id, issuer: &str, user_id: Id) -> ApiResult<Option<String>> {
    query_one(connection, "SELECT subject FROM user_identity WHERE org_id = ?1 AND issuer = ?2 AND user_id = ?3", (org_id, issuer, user_id), |row| row.get(0))
}

/// Connects `user_id` to who they are at the provider of `org_id`. Whoever calls this has made sure that it is them.
pub(super) fn connect(tx: &Tx, org_id: Id, issuer: &str, subject: &str, user_id: Id) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        (org_id, user_id, issuer, subject, now_iso()),
    )?;
    // Somebody signing in for the first time has no session yet, and it is they who do it.
    audit::record(tx, &Actor::user(user_id), org_id, AuditKind::MemberSsoConnected, Target::user(tx, user_id)?, json!({}))
}

/// Disconnects the company account of `user`, with everything it let in (`end_what_it_let_in`). They have their
/// password, which this very session was opened with.
pub fn disconnect(app: &App, user: &AuthUser) -> ApiResult<()> {
    app.read(|connection| in_person(app, connection, user))?;

    app.write(user.actor(), |tx| {
        let connected: i64 = tx.query_row("SELECT count(*) FROM user_identity WHERE org_id = ?1 AND user_id = ?2", (user.org, user.id), |row| row.get(0))?;

        if connected == 0 {
            return Ok(());
        }

        end_what_it_let_in(tx, user.org, Some(user.id))?;
        audit::record(tx, &user.actor(), user.org, AuditKind::MemberSsoDisconnected, Target::user(tx, user.id)?, json!({}))?;

        tx.emit_to_owners(user.org, CHANGED, json!({}))
    })
}
