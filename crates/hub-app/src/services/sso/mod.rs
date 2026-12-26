//! Single sign-on through an organization's own identity provider (TEAM-220). Its owner sets it up: the provider
//! ([`save`], [`remove`]), whom it lets in ([`switch`]), a trip to it that tries it out ([`start_test`],
//! [`finish_test`]) and the domains the organization proves to be its own ([`domains`]). People sign in there
//! ([`sign_in`]) and connect it to an account they already have ([`link`]). An organization may let its members in only
//! this way ([`required`]).
//!
//! The provider is the organization's: whoever runs it decides whom it lets in. So only an owner who signed in
//! with a password sets it up ([`may_set_up`]), never somebody it let in, who could then widen what it may do.
//!
//! All of it is there only while the instance has single sign-on on (`Config::sso`).

pub mod domains;
pub mod link;
pub mod oidc;
pub mod required;
pub mod sign_in;

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_core::{AuditKind, Id, SsoSettings};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::app::App;
use crate::auth::{self, digest, AuthUser};
use crate::client::{ClientIp, Limiter};
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_org_secret, get_org_secret, org_secret_hint, set_org_secret};
use crate::services::audit::{self, Snapshot, Target};
use crate::services::retention::Removed;
use crate::services::{accounts, org_deletion, users};
use oidc::{Identity, Problem, Provider, Trip};

/// The client's secret at the provider, among the organization's secrets.
pub const CLIENT_SECRET: &str = "sso.client_secret";
/// Where a provider sends people back. It has to be entered there.
pub const CALLBACK_PATH: &str = "/api/sso/callback";
/// Where the owner lands back in team-hub. A fixed address of this instance: nothing in the
/// request chooses it.
pub const SETTINGS_PAGE: &str = "/settings/sso";

/// The event that tells the organization's live streams that what its provider let in has ended, or that members'
/// passwords no longer let them in: each looks again who listens, and closes if it is nobody any more. Only its owners
/// hear it.
const CHANGED: &str = "org.sso";

/// A trip to the provider and back is good for this long.
pub const STATE_MINUTES: i64 = 10;
/// How many requests may wait for one organization's provider at a time: a slow one must not take up the threads
/// everybody's requests run on.
const MOST_WAITING: u32 = 20;

/// What organizations asked of others lately: their providers' keys, and how often they tried.
pub struct Lately {
    keys: oidc::Keys,
    /// Trips to the provider to test it, per organization, and to connect it, per person.
    trips: Limiter,
    /// Questions to the DNS resolver, per organization.
    lookups: Limiter,
    /// Steps of signing in, per step and address of whoever has one of their own.
    visits: Limiter,
    /// The same of everybody else together, per step.
    visits_shared: Limiter,
    /// How many requests wait for the provider of each organization now.
    waiting: Mutex<HashMap<Id, u32>>,
}

impl Default for Lately {
    fn default() -> Self {
        let within = |limit| Limiter::new(limit, Duration::from_secs(5 * 60), 10_000);

        // Everybody in an office may come from one address, all of them in the morning.
        Self { keys: Default::default(), trips: within(20), lookups: within(20), visits: within(300), visits_shared: within(3000), waiting: Default::default() }
    }
}

impl Lately {
    /// Counts a step of signing in, made or refused.
    fn count_visit(&self, step: &str, client: &ClientIp) -> ApiResult<()> {
        let allowed = match client.own() {
            Some(address) => self.visits.hit(&format!("{step} {address}")),
            None => self.visits_shared.hit(step),
        };

        allowed.then_some(()).ok_or_else(too_many)
    }

    /// Before the provider of `org_id` is asked on behalf of anybody but its owner; held until it has answered.
    fn wait_for(&self, org_id: Id) -> ApiResult<Waiting<'_>> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let count = waiting.entry(org_id).or_default();

        if *count >= MOST_WAITING {
            return Err(too_many());
        }

        *count += 1;

        Ok(Waiting { lately: self, org_id })
    }
}

struct Waiting<'a> {
    lately: &'a Lately,
    org_id: Id,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut waiting = self.lately.waiting.lock().unwrap_or_else(PoisonError::into_inner);

        if let Some(count) = waiting.get_mut(&self.org_id) {
            *count -= 1;

            if *count == 0 {
                waiting.remove(&self.org_id);
            }
        }
    }
}

fn too_many() -> ApiError {
    ApiError::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", "Too many attempts; try again in a few minutes")
}

/// Counts a try at having this server ask somebody else.
fn count(limiter: &Limiter, key: impl ToString) -> ApiResult<()> {
    limiter.hit(&key.to_string()).then_some(()).ok_or_else(too_many)
}

/// What started before this has taken too long.
fn cutoff() -> String {
    cutoff_at(Utc::now())
}

fn cutoff_at(now: DateTime<Utc>) -> String {
    (now - ChronoDuration::minutes(STATE_MINUTES)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Removes the trips to the provider of `org_id` that took too long, with what the provider said of somebody who never
/// said yes: `retention` calls it, as nobody may start another trip for months.
pub(crate) fn clean_up(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<Removed> {
    let rows = app.db.write(|tx| {
        let tests = tx.execute("DELETE FROM sso_state WHERE org_id = ?1 AND created_at < ?2", (org_id, cutoff_at(now)))?;

        Ok(tests + tx.execute("DELETE FROM sso_sign_in WHERE org_id = ?1 AND created_at < ?2", (org_id, cutoff_at(now)))?)
    })?;

    Ok(Removed::rows("sign-ins through an identity provider that came to nothing", rows as u64))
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
    let unset = SsoSettings {
        callback_url: callback_url(app),
        issuer: None,
        client_id: None,
        client_secret_hint: org_secret_hint(connection, org_id, CLIENT_SECRET)?,
        tested_at: None,
        problem: None,
        enabled: false,
        jit: false,
        required: false,
        domains: domains::list(connection, org_id)?,
    };
    let entered = query_one(connection, "SELECT issuer, client_id, tested_at, problem, enabled, jit, enabled AND required FROM org_sso WHERE org_id = ?1", [org_id], |row| {
        let problem: Option<String> = row.get(3)?;

        Ok(SsoSettings {
            issuer: row.get(0)?,
            client_id: row.get(1)?,
            tested_at: row.get(2)?,
            problem: problem.as_deref().and_then(Problem::from_code).map(|problem| oidc::words(problem).to_string()),
            enabled: row.get(4)?,
            jit: row.get(5)?,
            required: row.get(6)?,
            ..unset.clone()
        })
    })?;

    Ok(entered.unwrap_or(unset))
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
/// previous issuer, and must not be sent to an address entered later. With another issuer or client id nobody signs
/// in there until it is tested and switched on again ([`switch`]); a new secret of the same client changes nothing.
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
            end_what_it_let_in(tx, user.org, None)?;
            tx.emit_to_owners(user.org, CHANGED, json!({}))?;
        }

        tx.execute(
            "INSERT INTO org_sso (org_id, issuer, client_id, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (org_id) DO UPDATE SET issuer = ?2, client_id = ?3, updated_at = ?4, tested_at = NULL, problem = NULL,
                 enabled = enabled AND issuer = ?2 AND client_id = ?3, jit = jit AND issuer = ?2 AND client_id = ?3,
                 required = required AND issuer = ?2 AND client_id = ?3",
            (user.org, &issuer, client_id, now_iso()),
        )?;
        // A trip under way is to the provider as it was.
        forget_trips(tx, user.org)?;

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
        forget_trips(tx, user.org)?;
        clear_org_secret(tx, user.org, CLIENT_SECRET)?;
        end_what_it_let_in(tx, user.org, None)?;
        tx.emit_to_owners(user.org, CHANGED, json!({}))?;
        audit::record(tx, &user.actor(), user.org, AuditKind::OrgSsoRemoved, Target::new("provider", None, issuer), json!({}))?;

        audit::settings_changed(tx, &user.actor(), user.org, keys)
    })?;

    app.read(|connection| settings(app, connection, user.org))
}

/// Whom the provider lets in; what is left out stays as it is.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Switches {
    pub enabled: Option<bool>,
    pub jit: Option<bool>,
    pub required: Option<bool>,
    /// The owner's own, to switch `required` on.
    pub current_password: String,
}

/// Lets the organization's people sign in at its provider, or no longer (`enabled`), and gives whoever comes from
/// there an account, or no longer (`jit`). Switched on only once a test of the provider as it is now went through.
/// Switched off, it lets in nobody new: whom it let in stays until their session ends, within a day.
///
/// `required` lets its members in only there ([`required`]). It takes the owner's password, a test that went through
/// and a provider that lets people in, and goes with the last.
pub fn switch(app: &App, user: &AuthUser, wanted: &Switches, client: &ClientIp) -> ApiResult<SsoSettings> {
    may_set_up(user)?;

    if wanted.required == Some(true) {
        users::confirm_password(app, user.id, &wanted.current_password, client)?;
    }

    app.write(user.actor(), |tx| {
        let before = settings(app, tx, user.org)?;
        let Some(issuer) = &before.issuer else { return Err(ApiError::conflict("Enter the identity provider first")) };
        let (enabled, jit) = (wanted.enabled.unwrap_or(before.enabled), wanted.jit.unwrap_or(before.jit));
        let required = enabled && wanted.required.unwrap_or(before.required);

        if wanted.required == Some(true) && !enabled {
            return Err(ApiError::conflict("Let your organization’s people sign in there first"));
        }

        if ((enabled && !before.enabled) || (required && !before.required)) && (before.tested_at.is_none() || before.problem.is_some()) {
            return Err(ApiError::conflict("Test the sign-in first: people can use it once a test has gone through"));
        }

        let was = json!({ "enabled": before.enabled, "jit": before.jit, "required": before.required });
        let changes = audit::differences(&was, &json!({ "enabled": enabled, "jit": jit, "required": required }));

        if changes.is_empty() {
            return Ok(());
        }

        tx.execute("UPDATE org_sso SET enabled = ?2, jit = ?3, required = ?4 WHERE org_id = ?1", (user.org, enabled, jit, required))?;

        if required && !before.required {
            // The live streams of the members' sessions close (`auth::refreshed`).
            tx.emit_to_owners(user.org, CHANGED, json!({}))?;
        }

        if !enabled {
            forget_trips(tx, user.org)?;
        }

        audit::record(tx, &user.actor(), user.org, AuditKind::OrgSsoChanged, Target::new("provider", None, issuer), json!({ "changes": changes }))
    })?;

    app.read(|connection| settings(app, connection, user.org))
}

/// Whether some organization's people can sign in through its provider, for the sign-in page.
pub fn offered(app: &App, connection: &Connection) -> ApiResult<bool> {
    Ok(app.config.sso && connection.query_row("SELECT EXISTS (SELECT 1 FROM org_sso WHERE enabled = 1)", [], |row| row.get(0))?)
}

/// Every trip to the provider of `org_id` that is under way comes to nothing.
fn forget_trips(tx: &Connection, org_id: Id) -> ApiResult<()> {
    tx.execute("DELETE FROM sso_state WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM sso_sign_in WHERE org_id = ?1", [org_id])?;

    Ok(())
}

/// Ends what the provider of `org_id` let in, as it is no longer the organization's, or no longer the sign-in of
/// `person` alone: the sessions, and the API tokens, desktop apps, connected apps and runners' credentials made in
/// them (`AuthUser::confined`). Scheduled tasks last saved in them are switched off: they are the project's. The
/// identities people have there go too, so that runs and test jobs asked for in those sessions wait
/// ([`still_lets_in`]).
/// An account that had nothing else stays its owner's all the same (`auth::no_password_fits`): they set a
/// password through a link to its address.
pub fn end_what_it_let_in(tx: &Connection, org_id: Id, person: Option<Id>) -> ApiResult<()> {
    // Unclaimed, the account would go to whoever is handed a link for its address, with the person's own
    // keys and linked GitHub account.
    tx.execute(
        "UPDATE user SET password_hash = ?2 WHERE password_hash IS NULL AND (?3 IS NULL OR id = ?3)
           AND id IN (SELECT user_id FROM user_identity WHERE org_id = ?1) AND id NOT IN (SELECT user_id FROM user_identity WHERE org_id != ?1)",
        (org_id, auth::no_password_fits(org_id), person),
    )?;
    tx.execute("DELETE FROM user_identity WHERE org_id = ?1 AND (?2 IS NULL OR user_id = ?2)", (org_id, person))?;
    tx.execute("DELETE FROM session WHERE sso_org_id = ?1 AND (?2 IS NULL OR user_id = ?2)", (org_id, person))?;

    for made in ["api_token", "runner_credential", "desktop_pairing", "oauth_grant", "oauth_request"] {
        tx.execute(&format!("DELETE FROM {made} WHERE org_id = ?1 AND confined = 1 AND (?2 IS NULL OR user_id = ?2)"), (org_id, person))?;
    }

    tx.execute(
        "UPDATE scheduled_task SET enabled = 0 WHERE confined = 1 AND (?2 IS NULL OR run_as = ?2) AND project_id IN (SELECT id FROM project WHERE org_id = ?1)",
        (org_id, person),
    )?;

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

// ---- Trips to the provider ----

/// The organization's provider with its secret, and when it was last changed.
fn stored(app: &App, connection: &Connection, org_id: Id) -> ApiResult<Option<(Provider, String)>> {
    let row: Option<(String, String, String)> =
        query_one(connection, "SELECT issuer, client_id, updated_at FROM org_sso WHERE org_id = ?1", [org_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let secret = get_org_secret(connection, &app.config.secret_key, org_id, CLIENT_SECRET)?;

    Ok(row.zip(secret).map(|((issuer, client_id, updated_at), secret)| (Provider { issuer, client_id, secret }, updated_at)))
}

/// Whether the provider of `org_id` is still the one last changed at `updated_at`, and lets people in.
fn still_open(connection: &Connection, org_id: Id, updated_at: &str) -> ApiResult<bool> {
    let found: Option<i64> =
        query_one(connection, "SELECT 1 FROM org_sso WHERE org_id = ?1 AND updated_at = ?2 AND enabled = 1", (org_id, updated_at), |row| row.get(0))?;

    Ok(found.is_some())
}

/// What a signed-in person goes to the provider for.
#[derive(Clone, Copy, PartialEq)]
pub enum Purpose {
    Test,
    Connect,
}

impl Purpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Connect => "link",
        }
    }
}

/// What the trip `state` names is for, whoever started it: it says where in the settings they come back to.
pub fn purpose(connection: &Connection, state: &str) -> ApiResult<Option<Purpose>> {
    query_one(connection, "SELECT purpose FROM sso_state WHERE state_hash = ?1", [digest(state)], |row| {
        let purpose: String = row.get(0)?;

        Ok(if purpose == Purpose::Connect.as_str() { Purpose::Connect } else { Purpose::Test })
    })
}

/// Keeps a trip of `user` to the provider last changed at `updated_at`. It is bound to them, to the organization
/// they act in and to this browser session (`auth::session_hash`).
fn keep_trip(app: &App, user: &AuthUser, session_hash: &str, purpose: Purpose, trip: &Trip, updated_at: &str) -> ApiResult<()> {
    app.db.write(|tx| {
        tx.execute("DELETE FROM sso_state WHERE created_at < ?1", [cutoff()])?;
        // Only for the provider that was asked: another one may have been entered meanwhile.
        let started = tx.execute(
            "INSERT INTO sso_state (state_hash, org_id, user_id, session_hash, nonce, verifier, created_at, purpose)
             SELECT ?1, org_id, ?3, ?4, ?5, ?6, ?7, ?9 FROM org_sso WHERE org_id = ?2 AND updated_at = ?8",
            (digest(&trip.state), user.org, user.id, session_hash, &trip.nonce, &trip.verifier, now_iso(), updated_at, purpose.as_str()),
        )?;

        if started == 0 {
            return Err(ApiError::conflict("The identity provider was changed meanwhile; try again"));
        }

        Ok(())
    })
}

/// Where the owner goes to sign in at the provider and so test it. The trip signs nobody in.
pub fn start_test(app: &App, user: &AuthUser, session_hash: &str) -> ApiResult<String> {
    may_set_up(user)?;
    count(&app.sso.trips, user.org)?;
    let (provider, updated_at) =
        app.read(|connection| stored(app, connection, user.org))?.ok_or_else(|| ApiError::conflict("Enter the identity provider first"))?;
    let trip = Trip::new()?;
    let url = oidc::discover(app, &provider.issuer)
        .and_then(|metadata| oidc::sign_in_url(&metadata, &provider, &callback_url(app), &trip))
        .map_err(|problem| ApiError::conflict(oidc::words(problem)))?;
    keep_trip(app, user, session_hash, Purpose::Test, &trip, &updated_at)?;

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
fn take_trip(tx: &Connection, user: &AuthUser, session_hash: &str, purpose: Purpose, state: &str) -> ApiResult<Result<Trip, Finished>> {
    let hash = digest(state);
    let found: Option<(Id, String, String, String)> = query_one(
        tx,
        "SELECT org_id, nonce, verifier, created_at FROM sso_state WHERE state_hash = ?1 AND user_id = ?2 AND session_hash = ?3 AND purpose = ?4",
        (&hash, user.id, session_hash, purpose.as_str()),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let Some((org_id, nonce, verifier, created_at)) = found else { return Ok(Err(Finished::NotStartedHere)) };
    tx.execute("DELETE FROM sso_state WHERE state_hash = ?1", [&hash])?;

    if org_id != user.org {
        return Ok(Err(Finished::OtherOrganization));
    }

    if created_at < cutoff() {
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

    Ok(is_foreign(connection, org_id, provider, identity)?.then_some(Problem::GoogleDomain))
}

/// Whether the account is not one of the company's at all. Google is one issuer for everybody, so only the Workspace
/// an account is in tells whose it is.
fn is_foreign(connection: &Connection, org_id: Id, provider: &Provider, identity: &Identity) -> ApiResult<bool> {
    Ok(provider.is_google() && !domains::is_proven(connection, org_id, identity.hosted_domain.as_deref())?)
}

/// The provider sent the owner back with `query`. Finds out who it says they are and keeps only whether that
/// worked: no session, no account and no identity comes of a test.
pub fn finish_test(app: &App, user: &AuthUser, session_hash: &str, query: &HashMap<String, String>) -> ApiResult<Finished> {
    may_set_up(user)?;
    let state = query.get("state").map(String::as_str).unwrap_or_default();
    let taken = app.db.write(|tx| Ok((take_trip(tx, user, session_hash, Purpose::Test, state)?, stored(app, tx, user.org)?)))?;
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
            let identity = Identity {
                subject: "ada".to_string(),
                name: None,
                email: Some("ada@acme.example".to_string()),
                email_verified: true,
                hosted_domain: hosted_domain.map(String::from),
            };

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
