//! Single sign-on through an organization's own identity provider (TEAM-220), as its owner sets it up: the
//! provider ([`save`], [`remove`]), a trip to it that tries it out ([`start_test`], [`finish_test`]) and the
//! domains the organization proves to be its own ([`domains`]). Nobody signs in that way yet.
//!
//! The provider is the organization's: whoever runs it decides whom it lets in. So only an owner who signed in
//! with a password sets it up ([`may_set_up`]), never somebody it let in, who could then widen what it may do.
//!
//! All of it is there only while the instance has single sign-on on (`Config::sso`).

pub mod domains;
pub mod oidc;

use std::collections::HashMap;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use hub_core::{AuditKind, Id, SsoSettings};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::app::App;
use crate::auth::{self, digest, random_token, AuthUser};
use crate::client::Limiter;
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_org_secret, get_org_secret, org_secret_hint, set_org_secret};
use crate::services::audit::{self, Snapshot, Target};
use crate::services::{accounts, org_deletion};
use oidc::{Identity, Problem, Provider, Trip};

/// The client's secret at the provider, among the organization's secrets.
pub const CLIENT_SECRET: &str = "sso.client_secret";
/// Where a provider sends people back. It has to be entered there.
pub const CALLBACK_PATH: &str = "/api/sso/callback";
/// Where the owner lands back in team-hub. A fixed address of this instance: nothing in the
/// request chooses it.
pub const SETTINGS_PAGE: &str = "/settings/sso";

/// The event that tells the organization's live streams that what its provider let in has ended: each looks
/// again who listens, and one of a confined session closes. Only its owners hear it.
const CHANGED: &str = "org.sso";

/// A trip to the provider and back is good for this long.
const STATE_MINUTES: i64 = 10;

/// What organizations asked of others lately: their providers' keys, and how often they tried.
pub struct Lately {
    keys: oidc::Keys,
    /// Trips to the provider, per organization.
    trips: Limiter,
    /// Questions to the DNS resolver, per organization.
    lookups: Limiter,
}

impl Default for Lately {
    fn default() -> Self {
        let tries = || Limiter::new(20, Duration::from_secs(5 * 60), 10_000);

        Self { keys: Default::default(), trips: tries(), lookups: tries() }
    }
}

/// Counts a try at having this server ask somebody else.
fn count(limiter: &Limiter, org_id: Id) -> ApiResult<()> {
    if limiter.hit(&org_id.to_string()) {
        return Ok(());
    }

    Err(ApiError::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", "Too many attempts; try again in a few minutes"))
}

/// Refuses anybody but an owner of the organization who signed in in a browser with a password: an API token, and
/// whatever the provider itself let in, change nothing about it.
pub fn may_set_up(user: &AuthUser) -> ApiResult<()> {
    user.require_owner()?;

    if user.via_token || user.confined {
        return Err(ApiError::forbidden("Single sign-on is set up in the browser by an owner who signed in with a password"));
    }

    Ok(())
}

pub fn callback_url(app: &App) -> String {
    format!("{}{CALLBACK_PATH}", app.config.base_url.trim_end_matches('/'))
}

/// The organization's single sign-on as its owners see it.
pub fn settings(app: &App, connection: &Connection, org_id: Id) -> ApiResult<SsoSettings> {
    let provider: Option<(String, String, Option<String>, Option<String>)> =
        query_one(connection, "SELECT issuer, client_id, tested_at, problem FROM org_sso WHERE org_id = ?1", [org_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
    let (issuer, client_id, tested_at, problem) =
        provider.map_or((None, None, None, None), |(issuer, client_id, tested_at, problem)| (Some(issuer), Some(client_id), tested_at, problem));

    Ok(SsoSettings {
        callback_url: callback_url(app),
        issuer,
        client_id,
        client_secret_hint: org_secret_hint(connection, org_id, CLIENT_SECRET)?,
        tested_at,
        problem: problem.as_deref().and_then(Problem::from_code).map(|problem| oidc::words(problem).to_string()),
        domains: domains::list(connection, org_id)?,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInput {
    pub issuer: String,
    pub client_id: String,
    /// Left out, the stored one stays.
    pub client_secret: Option<String>,
}

/// Enters the organization's provider or changes it. Another issuer is another provider, so what the previous one
/// let in ends ([`end_what_it_let_in`]), and the secret has to be entered again: the stored one was given for the
/// previous issuer, and must not be sent to an address entered later.
pub fn save(app: &App, user: &AuthUser, input: &ProviderInput) -> ApiResult<SsoSettings> {
    may_set_up(user)?;
    let issuer = oidc::clean_issuer(&input.issuer)?;
    let client_id = input.client_id.trim();
    let secret = input.client_secret.as_deref().map(str::trim).filter(|secret| !secret.is_empty());

    if client_id.is_empty() || client_id.len() > 500 || client_id.chars().any(char::is_control) {
        return Err(ApiError::bad_request("Enter the client ID the identity provider gave the application"));
    }

    if secret.is_some_and(|secret| secret.len() > 2000 || secret.chars().any(char::is_control)) {
        return Err(ApiError::bad_request("That is not a client secret: copy it from the identity provider"));
    }

    app.config.outbound.check_url(&issuer)?;

    app.write(user.actor(), |tx| {
        let before: Option<(String, String)> =
            query_one(tx, "SELECT issuer, client_id FROM org_sso WHERE org_id = ?1", [user.org], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let same_issuer = before.as_ref().is_some_and(|(before, _)| *before == issuer);

        if secret.is_none() && !same_issuer {
            return Err(ApiError::bad_request("Enter the client secret as well: a stored one is not sent to another issuer"));
        }

        if secret.is_none() && before.as_ref().is_some_and(|(_, before)| before == client_id) {
            return Ok(());
        }

        let keys = Snapshot::take(tx, user.org, "sso")?;

        if before.is_some() && !same_issuer {
            end_what_it_let_in(tx, user.org)?;
            tx.emit_to_owners(user.org, CHANGED, json!({}))?;
        }

        tx.execute(
            "INSERT INTO org_sso (org_id, issuer, client_id, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (org_id) DO UPDATE SET issuer = ?2, client_id = ?3, updated_at = ?4, tested_at = NULL, problem = NULL",
            (user.org, &issuer, client_id, now_iso()),
        )?;
        // A trip under way is to the provider as it was.
        tx.execute("DELETE FROM sso_state WHERE org_id = ?1", [user.org])?;

        if let Some(secret) = secret {
            set_org_secret(tx, &app.config.secret_key, user.org, CLIENT_SECRET, secret)?;
        }

        let (old_issuer, old_client) = before.unzip();
        let changes = audit::differences(&json!({ "issuer": old_issuer, "clientId": old_client }), &json!({ "issuer": issuer, "clientId": client_id }));

        if !changes.is_empty() {
            audit::record(tx, &user.actor(), user.org, AuditKind::OrgSsoChanged, Target::new("provider", None, &issuer), json!({ "changes": changes }))?;
        }

        audit::settings_changed(tx, &user.actor(), user.org, keys)
    })?;

    app.read(|connection| settings(app, connection, user.org))
}

/// Forgets the organization's provider and ends what it let in. The domains stay proven.
pub fn remove(app: &App, user: &AuthUser) -> ApiResult<SsoSettings> {
    may_set_up(user)?;

    app.write(user.actor(), |tx| {
        let issuer: Option<String> = query_one(tx, "SELECT issuer FROM org_sso WHERE org_id = ?1", [user.org], |row| row.get(0))?;
        let Some(issuer) = issuer else { return Ok(()) };
        let keys = Snapshot::take(tx, user.org, "sso")?;
        tx.execute("DELETE FROM org_sso WHERE org_id = ?1", [user.org])?;
        tx.execute("DELETE FROM sso_state WHERE org_id = ?1", [user.org])?;
        clear_org_secret(tx, user.org, CLIENT_SECRET)?;
        end_what_it_let_in(tx, user.org)?;
        tx.emit_to_owners(user.org, CHANGED, json!({}))?;
        audit::record(tx, &user.actor(), user.org, AuditKind::OrgSsoRemoved, Target::new("provider", None, issuer), json!({}))?;

        audit::settings_changed(tx, &user.actor(), user.org, keys)
    })?;

    app.read(|connection| settings(app, connection, user.org))
}

/// Ends what the provider of `org_id` let in, as it is no longer the organization's: the sessions, and the API
/// tokens, desktop apps, connected apps and runners' credentials made in them (`AuthUser::confined`). Scheduled
/// tasks last saved in them are switched off: they are the project's. The identities people have there go too, so
/// that runs and test jobs asked for in those sessions wait ([`still_lets_in`]).
/// An account that had nothing else stays its owner's all the same (`auth::NO_PASSWORD_FITS`): they set a
/// password through a link to its address.
pub fn end_what_it_let_in(tx: &Connection, org_id: Id) -> ApiResult<()> {
    // Unclaimed, the account would go to whoever is handed a link for its address, with the person's own
    // keys and linked GitHub account.
    tx.execute(
        "UPDATE user SET password_hash = ?2 WHERE password_hash IS NULL AND id IN (SELECT user_id FROM user_identity WHERE org_id = ?1)
           AND id NOT IN (SELECT user_id FROM user_identity WHERE org_id != ?1)",
        (org_id, auth::NO_PASSWORD_FITS),
    )?;
    tx.execute("DELETE FROM user_identity WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM session WHERE sso_org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM api_token WHERE org_id = ?1 AND confined = 1", [org_id])?;
    tx.execute("DELETE FROM runner_credential WHERE org_id = ?1 AND confined = 1", [org_id])?;
    tx.execute("DELETE FROM desktop_pairing WHERE org_id = ?1 AND confined = 1", [org_id])?;
    tx.execute("DELETE FROM oauth_grant WHERE org_id = ?1 AND confined = 1", [org_id])?;
    tx.execute("DELETE FROM oauth_request WHERE org_id = ?1 AND confined = 1", [org_id])?;
    tx.execute("UPDATE scheduled_task SET enabled = 0 WHERE confined = 1 AND project_id IN (SELECT id FROM project WHERE org_id = ?1)", [org_id])?;

    Ok(())
}

/// Whether the provider still lets in whoever asked for `work`, as SQL: a table with `requested_by`, joined with the
/// project it is of as `p`, whose column `asked` says that it was asked for in a confined session
/// (`AuthUser::confined`). Such work goes no further once the person has no identity in the organization any more, as
/// nothing does of somebody who left it.
pub fn still_lets_in(app: &App, work: &str, asked: &str) -> String {
    let let_in = if app.config.sso {
        format!("EXISTS (SELECT 1 FROM user_identity i WHERE i.org_id = p.org_id AND i.user_id = {work}.requested_by)")
    } else {
        "0".to_string()
    };

    format!("({work}.{asked} = 0 OR {let_in})")
}

// ---- Trying it out ----

/// The organization's provider with its secret, and when it was last changed.
fn stored(app: &App, connection: &Connection, org_id: Id) -> ApiResult<Option<(Provider, String)>> {
    let row: Option<(String, String, String)> =
        query_one(connection, "SELECT issuer, client_id, updated_at FROM org_sso WHERE org_id = ?1", [org_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let secret = get_org_secret(connection, &app.config.secret_key, org_id, CLIENT_SECRET)?;

    Ok(row.zip(secret).map(|((issuer, client_id, updated_at), secret)| (Provider { issuer, client_id, secret }, updated_at)))
}

/// Where the owner goes to sign in at the provider and so test it. The trip is bound to them, to the
/// organization they act in and to this browser session (`auth::session_hash`), and signs nobody in.
pub fn start_test(app: &App, user: &AuthUser, session_hash: &str) -> ApiResult<String> {
    may_set_up(user)?;
    count(&app.sso.trips, user.org)?;
    let (provider, updated_at) =
        app.read(|connection| stored(app, connection, user.org))?.ok_or_else(|| ApiError::conflict("Enter the identity provider first"))?;
    let trip = Trip { state: random_token()?, nonce: random_token()?, verifier: random_token()? };
    let url = oidc::discover(app, &provider.issuer)
        .and_then(|metadata| oidc::sign_in_url(&metadata, &provider, &callback_url(app), &trip))
        .map_err(|problem| ApiError::conflict(oidc::words(problem)))?;
    let cutoff = (Utc::now() - ChronoDuration::minutes(STATE_MINUTES)).to_rfc3339_opts(SecondsFormat::Millis, true);

    app.db.write(|tx| {
        tx.execute("DELETE FROM sso_state WHERE created_at < ?1", [&cutoff])?;
        // Only for the provider that was asked: another one may have been entered meanwhile.
        let started = tx.execute(
            "INSERT INTO sso_state (state_hash, org_id, user_id, session_hash, nonce, verifier, created_at)
             SELECT ?1, org_id, ?3, ?4, ?5, ?6, ?7 FROM org_sso WHERE org_id = ?2 AND updated_at = ?8",
            (digest(&trip.state), user.org, user.id, session_hash, &trip.nonce, &trip.verifier, now_iso(), &updated_at),
        )?;

        if started == 0 {
            return Err(ApiError::conflict("The identity provider was changed meanwhile; try again"));
        }

        Ok(())
    })?;

    Ok(url)
}

/// What the owner's return from the provider came to.
#[derive(Debug, PartialEq)]
pub enum Finished {
    /// Everything was as it should be.
    Tested,
    /// It was not; `SsoSettings::problem` says why.
    Problem,
    /// No trip under way in this browser session, one that took too long, or one to a provider changed since.
    NotStartedHere,
    /// The trip was started in another organization than the one the session acts in now.
    OtherOrganization,
}

/// Uses up the trip `state` names. It counts only for the person who started it, from the same session, while
/// that session acts in the same organization, within 10 minutes. One that is not theirs stays.
fn take_trip(tx: &Connection, user: &AuthUser, session_hash: &str, state: &str) -> ApiResult<Result<Trip, Finished>> {
    let hash = digest(state);
    let found: Option<(Id, String, String, String)> = query_one(
        tx,
        "SELECT org_id, nonce, verifier, created_at FROM sso_state WHERE state_hash = ?1 AND user_id = ?2 AND session_hash = ?3",
        (&hash, user.id, session_hash),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let Some((org_id, nonce, verifier, created_at)) = found else { return Ok(Err(Finished::NotStartedHere)) };
    tx.execute("DELETE FROM sso_state WHERE state_hash = ?1", [&hash])?;

    if org_id != user.org {
        return Ok(Err(Finished::OtherOrganization));
    }

    if created_at < (Utc::now() - ChronoDuration::minutes(STATE_MINUTES)).to_rfc3339_opts(SecondsFormat::Millis, true) {
        return Ok(Err(Finished::NotStartedHere));
    }

    Ok(Ok(Trip { state: state.to_string(), nonce, verifier }))
}

/// What keeps somebody the provider vouches for out of the organization, if anything does.
fn problem_with(connection: &Connection, org_id: Id, provider: &Provider, identity: &Identity) -> ApiResult<Option<Problem>> {
    if identity.email.is_none() {
        return Ok(Some(Problem::NoEmail));
    }

    if !identity.email_verified {
        return Ok(Some(Problem::UnverifiedEmail));
    }

    // Google is one issuer for everybody, so only the Workspace an account is in tells whose it is.
    if provider.is_google() && !domains::is_proven(connection, org_id, identity.hosted_domain.as_deref())? {
        return Ok(Some(Problem::GoogleDomain));
    }

    Ok(None)
}

/// The provider sent the owner back with `query`. Finds out who it says they are and keeps only whether that
/// worked: no session, no account and no identity comes of a test.
pub fn finish_test(app: &App, user: &AuthUser, session_hash: &str, query: &HashMap<String, String>) -> ApiResult<Finished> {
    may_set_up(user)?;
    let state = query.get("state").map(String::as_str).unwrap_or_default();
    let taken = app.db.write(|tx| Ok((take_trip(tx, user, session_hash, state)?, stored(app, tx, user.org)?)))?;
    let (trip, provider, updated_at) = match taken {
        (Err(finished), _) => return Ok(finished),
        (_, None) => return Ok(Finished::NotStartedHere),
        (Ok(trip), Some((provider, updated_at))) => (trip, provider, updated_at),
    };
    let identity = oidc::identify(app, user.org, &provider, &callback_url(app), &trip, query);

    app.db.write(|tx| {
        // A GET from the provider, which the freeze of an organization that is to be deleted does not stop
        // on its own; and the account may have been suspended or deleted while the provider was asked.
        org_deletion::refuse_if_frozen(tx, user.org)?;
        accounts::refuse_work(tx, user.id)?;
        let problem = match &identity {
            Err(problem) => Some(*problem),
            Ok(identity) => problem_with(tx, user.org, &provider, identity)?,
        };
        let now = now_iso();
        let kept = tx.execute(
            "UPDATE org_sso SET problem = ?3, tested_at = CASE WHEN ?3 IS NULL THEN ?4 ELSE tested_at END WHERE org_id = ?1 AND updated_at = ?2",
            (user.org, &updated_at, problem.map(Problem::code), now),
        )?;

        if kept == 0 {
            return Ok(Finished::NotStartedHere);
        }

        if let Some(problem) = problem {
            tracing::warn!(org = user.org, problem = problem.code(), "a test of an organization's identity provider failed");
            return Ok(Finished::Problem);
        }

        audit::record(tx, &user.actor(), user.org, AuditKind::OrgSsoTested, Target::new("provider", None, &provider.issuer), json!({}))?;

        Ok(Finished::Tested)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    #[test]
    fn a_google_account_counts_only_in_the_workspace_of_a_proven_domain() {
        let directory = std::env::temp_dir().join(format!("team-hub-google-domain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let app = App::new(Config::for_tests(directory), Vec::new()).unwrap();
        app.db
            .write(|tx| {
                Ok(tx.execute_batch(
                    "INSERT OR IGNORE INTO organization (id, name, join_code, created_at) VALUES (1, 'Acme', 'one', ''), (2, 'Other', 'two', '');
                     INSERT INTO org_domain (org_id, domain, proof_token, verified_at)
                         VALUES (1, 'acme.example', 'x', '2026-01-01'), (1, 'waiting.example', 'x', NULL), (2, 'other.example', 'x', '2026-01-01');",
                )?)
            })
            .unwrap();
        let problem = |issuer: &str, hosted_domain: Option<&str>| {
            let provider = Provider { issuer: issuer.to_string(), client_id: String::new(), secret: String::new() };
            let identity = Identity { email: Some("ada@acme.example".to_string()), email_verified: true, hosted_domain: hosted_domain.map(String::from) };

            app.read(|connection| problem_with(connection, 1, &provider, &identity)).unwrap()
        };

        for (hosted_domain, found) in [
            (Some("acme.example"), None),
            (Some("ACME.example"), None),
            // A personal account, whose address may be of the domain all the same.
            (None, Some(Problem::GoogleDomain)),
            (Some("waiting.example"), Some(Problem::GoogleDomain)),
            (Some("other.example"), Some(Problem::GoogleDomain)),
        ] {
            assert_eq!(problem("https://accounts.google.com", hosted_domain), found, "{hosted_domain:?}");
        }

        assert_eq!(problem("https://login.example", None), None, "any other issuer is one company's");
    }
}
