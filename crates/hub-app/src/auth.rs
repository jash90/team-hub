//! Who is calling: a browser session (cookie plus CSRF token) or an API token (Bearer).

use std::time::Duration;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method};
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use hub_core::{Id, Role};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::app::{Actor, App};
use crate::client::{self, ClientIp, Limiter};
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::membership;
use crate::services::orgs::OrgRole;
use crate::services::runner_credentials;
use crate::services::sso::required;

pub const SESSION_COOKIE: &str = "th_session";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// The organization a browser tab shows, which the web client sends with every request: the
/// session may have been moved to another one since (a switch in another tab), and a write meant
/// for one organization must not land in another whose keys look the same.
pub const ORG_HEADER: &str = "x-org";
/// The code of the refusal of a request from a tab that shows another organization than the one
/// its session acts in now; the tab loads again.
pub const ORG_CHANGED: &str = "org_changed";
/// The code of the refusal of a request that needs an organization from a session that acts in
/// none yet (TEAM-64): the web shows the way into one.
pub const NO_ORGANIZATION: &str = "no_organization";
pub const TOKEN_PREFIX: &str = "th_";
const SESSION_DAYS: i64 = 30;
/// How long a session an identity provider let in lasts (TEAM-220): whoever lost their access there is out here a
/// day later at the latest.
const CONFINED_HOURS: i64 = 24;

#[derive(Debug, Clone, PartialEq)]
pub struct AuthUser {
    pub id: Id,
    pub name: String,
    pub email: String,
    /// The role on the instance: [`Role::Admin`] is its operator, who sees every organization's
    /// name and storage use and sets its quota, and limits what costs: for the instance (agent run
    /// slots, comparisons, a run's tokens and steps, registration, mail) and for each organization
    /// (its AI off, its providers and models, a ceiling on its monthly spending, modules off for
    /// it). The operator sees an organization's AI settings without any key, and nothing of its
    /// content: no project, issue or page of an organization they are not in. Inside an
    /// organization the operator has only the rights their membership gives.
    pub role: Role,
    /// The organization the request acts in: the session's, or the token's. The caller is an
    /// active member of it, checked on every request.
    pub org: Id,
    /// What the caller is in `org`, read with it on every request: an owner runs it.
    pub org_role: OrgRole,
    /// Signed in with an API token rather than a browser session.
    pub via_token: bool,
    /// Let in by the identity provider of `org` (`session.sso_org_id`, TEAM-220), or with an API
    /// token, a desktop app or a connected app made in such a session: the provider vouches for the
    /// person in that organization alone, so the request reaches nothing of theirs beyond it. It
    /// moves to no other organization, founds and joins none, sees none of the others, and changes
    /// neither the account's address and password nor what the person's other organizations share
    /// ([`AuthUser::refuse_confined`], `orgs::refuse_shared`). The instance's administrator is never
    /// let in this way, and nobody is while the instance has single sign-on off (`Config::sso`).
    pub confined: bool,
    /// The caller is a shared runner signed in with a credential of its own
    /// (`services::runner_credentials`), and no person: `id` is then nobody's, so nothing is "theirs".
    /// Only a handler that takes a [`RunnerOrMember`] is ever called by one, and what it does there is
    /// limited to the work it holds ([`AuthUser::holds`]).
    pub runner: Option<SignedRunner>,
    /// The modules this request passes through. A project that has switched one of them off
    /// does not exist for the request: see `access`.
    pub through: Vec<&'static str>,
}

/// The shared runner a credential signs in (`AuthUser::runner`), as the credential is now.
#[derive(Debug, Clone, PartialEq)]
pub struct SignedRunner {
    /// The one runner id it may use.
    pub id: String,
    pub name: String,
    /// Takes agent runs, not test jobs alone.
    pub agent_runs: bool,
}

/// Marks a request as being inside a module's routes; the host sets it, and the user taken
/// from the request carries it.
#[derive(Debug, Clone, Copy)]
pub struct ModuleScope(pub &'static str);

/// Marks a request to a module's routes under `/admin` ([`INSTANCE_ROUTES`]): the instance's
/// administrator's, about the whole instance (the e2e module's storage nodes and storage limits),
/// not about the organization the request acts in. A module the administrator switched off for
/// their own organization keeps these routes for them; switched off for the instance, it has none.
#[derive(Debug, Clone, Copy)]
pub struct InstanceRoute;

/// The routes of a module, below its own prefix, that are the instance's administrator's alone.
pub const INSTANCE_ROUTES: &str = "/admin";

impl AuthUser {
    /// The same person acting through a module: for the host when it hands the user to a
    /// module's hook, and for a module that authenticates its callers itself.
    pub fn through(&self, module_id: &'static str) -> AuthUser {
        let mut user = self.clone();

        if !user.through.contains(&module_id) {
            user.through.push(module_id);
        }

        user
    }

    /// Whether the caller owns the organization the request acts in: its people, its settings and
    /// connections, and every project in it are theirs to change. The instance's operator owns
    /// nothing for being it.
    pub fn is_owner(&self) -> bool {
        self.org_role == OrgRole::Owner
    }

    pub fn require_owner(&self) -> ApiResult<()> {
        if self.is_owner() {
            Ok(())
        } else {
            Err(ApiError::forbidden("Only an owner of the organization can do that"))
        }
    }

    /// Whether the caller runs the instance: what is every organization's at once (the modules,
    /// sending mail, the GitHub App, the disk: each organization's name, storage use and quota),
    /// and the limits on what costs, for the instance and for each organization
    /// (`services::limits`). It gives no rights inside any organization: limits are set from
    /// outside, through the administrator's own routes, never by acting as one of its owners.
    pub fn is_operator(&self) -> bool {
        self.role == Role::Admin
    }

    pub fn require_operator(&self) -> ApiResult<()> {
        if self.is_operator() {
            Ok(())
        } else {
            Err(ApiError::forbidden("Only the administrator of this instance can do that"))
        }
    }

    /// Refuses what reaches beyond the organization a confined caller is let into (`confined`).
    pub fn refuse_confined(&self) -> ApiResult<()> {
        if self.confined {
            return Err(ApiError::forbidden(
                "You signed in through your organization, and that lets you into it alone. To do this, sign in with a password; if you have none, \u{201c}Forgot your password?\u{201d} sets one",
            ));
        }

        Ok(())
    }

    /// The one organization whose things a confined caller sees of their own (`confined`), where a list
    /// has those of all of them; `None` for anybody else.
    pub fn only_org(&self) -> Option<Id> {
        self.confined.then_some(self.org)
    }

    /// The caller's account; `None` for a runner's own credential, which is nobody's.
    pub fn person(&self) -> Option<Id> {
        self.runner.is_none().then_some(self.id)
    }

    /// Whether the caller is who carries out a run or a job: `runner_id` is the runner that took it, and
    /// `runner_user_id` the person whose token that runner works with, of which a runner with a credential
    /// of its own has none.
    pub fn holds(&self, runner_id: Option<&str>, runner_user_id: Option<Id>) -> bool {
        match &self.runner {
            Some(runner) => runner_user_id.is_none() && runner_id == Some(runner.id.as_str()),
            None => runner_user_id == Some(self.id),
        }
    }

    /// Refuses a runner whose credential is for test jobs alone; anybody else is not limited so.
    pub fn require_agent_runs(&self) -> ApiResult<()> {
        if self.runner.as_ref().is_some_and(|runner| !runner.agent_runs) {
            return Err(ApiError::forbidden("This runner's credential is for test jobs only; the administrator of this instance decides whether it takes agent runs"));
        }

        Ok(())
    }

    pub fn actor(&self) -> Actor {
        match self.runner {
            Some(_) => Actor::system(self.name.as_str()),
            None => Actor::user(self.id),
        }
    }
}

/// Somebody signed in whose browser session acts in no organization (TEAM-64): an account that
/// has founded none and been let into none yet (`membership::NEWCOMER`), or somebody whose organizations let
/// their members in only with a company account (TEAM-220, [`create_account_session`]). It is never an
/// [`AuthUser`], so no route that needs an organization finds a caller in it; only the bootstrap,
/// signing out, the person's own account and the way into an organization take it ([`Account`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Newcomer {
    pub id: Id,
    pub name: String,
    pub email: String,
}

/// Whoever is signed in: a member acting in an organization, or somebody whose session acts in none. What the
/// way into an organization (founding one, asking to join one), and the person's own account,
/// take.
#[derive(Debug, Clone)]
pub enum Account {
    Member(AuthUser),
    Newcomer(Newcomer),
}

impl Account {
    pub fn id(&self) -> Id {
        match self {
            Self::Member(user) => user.id,
            Self::Newcomer(newcomer) => newcomer.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Member(user) => &user.name,
            Self::Newcomer(newcomer) => &newcomer.name,
        }
    }

    /// Signed in with an API token; a newcomer has none (making one needs an organization).
    pub fn via_token(&self) -> bool {
        matches!(self, Self::Member(user) if user.via_token)
    }

    /// The administrator of the instance (`AuthUser::is_operator`); no newcomer is.
    pub fn is_operator(&self) -> bool {
        matches!(self, Self::Member(user) if user.is_operator())
    }

    /// Refuses a confined caller (`AuthUser::refuse_confined`); no newcomer is one.
    pub fn refuse_confined(&self) -> ApiResult<()> {
        match self {
            Self::Member(user) => user.refuse_confined(),
            Self::Newcomer(_) => Ok(()),
        }
    }

    /// The organization the request acts in; `None` for a newcomer.
    pub fn org(&self) -> Option<Id> {
        match self {
            Self::Member(user) => Some(user.org),
            Self::Newcomer(_) => None,
        }
    }

    pub fn actor(&self) -> Actor {
        Actor::user(self.id())
    }
}

/// The caller if there is one, with the CSRF token of their session.
pub struct MaybeUser {
    pub user: Option<AuthUser>,
    pub csrf: Option<String>,
    /// Signed in to an account in no organization yet; `user` is then absent.
    pub newcomer: Option<Newcomer>,
}

pub fn random_token() -> ApiResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| ApiError::internal(format!("random: {error}")))?;

    Ok(hex::encode(bytes))
}

pub fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Refuses a password too short to be set.
pub fn check_password(password: &str) -> ApiResult<()> {
    if password.chars().count() < 8 {
        return Err(ApiError::bad_request("The password needs at least 8 characters"));
    }

    Ok(())
}

/// In the place of a password's hash, it fits no password (`verify_password`). It keeps an account its
/// owner's, who sets a password through a link to its address, once the identity provider of `org_id`,
/// the only way they signed in, is gone (`sso::end_what_it_let_in`). It names the organization: a provider
/// that one enters later may let them in again by their address, nobody else's may (`sso::sign_in`).
pub fn no_password_fits(org_id: Id) -> String {
    format!("!{org_id}")
}

pub fn hash_password(password: &str) -> ApiResult<String> {
    check_password(password)?;

    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|error| ApiError::internal(format!("random: {error}")))?;
    let salt = SaltString::encode_b64(&salt).map_err(|error| ApiError::internal(format!("salt: {error}")))?;

    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| ApiError::internal(format!("password hash: {error}")))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
}

/// The tries at signing in, counted in memory. Each application has its own, so two applications
/// in one process (tests) never count each other's tries. Registering is counted with the rest of
/// signing up (`signup::SignupLimits`).
pub struct SignInLimits {
    /// Tries at one account from one address: what stops guessing a password.
    account_from_address: Limiter,
    /// Tries from one address at any account: what stops trying one password on many accounts.
    /// Counted only for an address that is the caller's own, or a proxy would lock everybody out.
    address: Limiter,
    /// Tries at one account from anywhere: what stops guessing from many addresses. High enough
    /// that locking somebody else out takes a lot of work.
    account: Limiter,
}

impl Default for SignInLimits {
    fn default() -> Self {
        Self {
            account_from_address: Limiter::new(10, Duration::from_secs(300), LIMITED_KEYS),
            address: Limiter::new(100, Duration::from_secs(300), LIMITED_KEYS),
            account: Limiter::new(50, Duration::from_secs(900), LIMITED_KEYS),
        }
    }
}

const LIMITED_KEYS: usize = 10_000;

/// No address is longer, so a longer text is nobody's account and needs no more of the memory.
const LONGEST_EMAIL: usize = 254;

fn login_keys(email: &str, client: &ClientIp) -> (String, String, Option<String>) {
    let account: String = email.trim().to_lowercase().chars().take(LONGEST_EMAIL).collect();
    let address = client.ip.map(|ip| client::network(ip).to_string()).unwrap_or_default();

    (format!("{account} {address}"), account, client.own().map(|ip| ip.to_string()))
}

/// Counts a sign-in attempt; an error once there have been too many in a short time from this
/// address at this account, from this address at all, or at this account at all.
pub fn count_login_attempt(limits: &SignInLimits, email: &str, client: &ClientIp) -> ApiResult<()> {
    let (pair, account, address) = login_keys(email, client);
    // In this order, and a try one limit refuses is not counted by the next: one address that
    // keeps trying must not use up the account's limit and lock its owner out everywhere.
    let allowed = limits.account_from_address.hit(&pair) && address.as_deref().is_none_or(|address| limits.address.hit(address)) && limits.account.hit(&account);

    if !allowed {
        return Err(ApiError::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", "Too many attempts; try again in a few minutes"));
    }

    Ok(())
}

/// After a sign-in that worked: the attempt does not count against the account or the address.
pub fn forget_login_attempts(limits: &SignInLimits, email: &str, client: &ClientIp) {
    let (pair, account, address) = login_keys(email, client);

    limits.account_from_address.clear(&pair);
    limits.account.forgive(&account);

    if let Some(address) = address {
        limits.address.forgive(&address);
    }
}

pub struct Session {
    pub token: String,
    pub csrf: String,
}

/// A new session of `user_id`, whose password was right, in the first organization of theirs it lets them into; in
/// none for a newcomer (`membership::NEWCOMER`), who has never been one of any organization's people. Refused with
/// `sso_required` when every organization they are in asks for its own sign-in (`required::refusal`).
pub fn create_session(app: &App, connection: &Connection, user_id: Id) -> ApiResult<Session> {
    if let Some(org_id) = required::open_org(app, connection, user_id)? {
        return create_session_in(app, connection, user_id, org_id);
    }

    if let Some(refusal) = required::refusal(app, connection, user_id, None)? {
        return Err(refusal);
    }

    if membership::is_newcomer(connection, user_id)? {
        return insert_session(connection, user_id, None, false);
    }

    Err(ApiError::forbidden("You are not a member of any organization"))
}

/// [`create_session`] for somebody who asked for their own account when it opens no organization
/// (`required::refusal`): a session that acts in none ([`Newcomer`]). It reaches their address, their password, the
/// deletion of the account and the ways into other organizations, and nothing of those they are in. It enters one
/// only where a password does (`orgs::adopt_newcomer_sessions`, `orgs::switch`).
pub fn create_account_session(app: &App, connection: &Connection, user_id: Id) -> ApiResult<Session> {
    match create_session(app, connection, user_id) {
        Err(refusal) if refusal.code == required::SSO_REQUIRED => insert_session(connection, user_id, None, false),
        session => session,
    }
}

/// A new session of `user_id` acting in `org_id`, which they are an active member of and their password lets them
/// into: the one whose invitation they have just accepted.
pub fn create_session_in(app: &App, connection: &Connection, user_id: Id, org_id: Id) -> ApiResult<Session> {
    required::note(app, connection, org_id, user_id)?;
    insert_session(connection, user_id, Some(org_id), false)
}

/// Signs in somebody the identity provider of `org_id` let in: a session that acts there alone
/// (`AuthUser::confined`).
pub(crate) fn create_confined_session(connection: &Connection, user_id: Id, org_id: Id) -> ApiResult<Session> {
    insert_session(connection, user_id, Some(org_id), true)
}

fn insert_session(connection: &Connection, user_id: Id, org_id: Option<Id>, confined: bool) -> ApiResult<Session> {
    let session = Session { token: random_token()?, csrf: random_token()? };
    let lasts = if confined { ChronoDuration::hours(CONFINED_HOURS) } else { ChronoDuration::days(SESSION_DAYS) };
    let expires = (Utc::now() + lasts).to_rfc3339_opts(SecondsFormat::Millis, true);

    connection.execute("DELETE FROM session WHERE expires_at < ?1", [now_iso()])?;
    connection.execute(
        "INSERT INTO session (id, user_id, csrf, created_at, expires_at, org_id, sso_org_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (digest(&session.token), user_id, &session.csrf, now_iso(), expires, org_id, org_id.filter(|_| confined)),
    )?;

    Ok(session)
}

pub fn destroy_session(connection: &Connection, token: &str) -> ApiResult<()> {
    connection.execute("DELETE FROM session WHERE id = ?1", [digest(token)])?;

    Ok(())
}

pub fn session_cookie(token: &str, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };

    format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{secure}", SESSION_DAYS * 24 * 3600)
}

pub fn clear_session_cookie() -> String {
    format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

/// The browser session a request comes from, as a trip to another system and back is bound to it: a
/// digest of its id, never the cookie itself.
pub fn session_hash(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, SESSION_COOKIE).map(|token| digest(&digest(&token)))
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;

    value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")).map(|token| token.trim().to_string())
}

/// Id, name, e-mail, role, organization and role in it, in this order. Whoever signs in with
/// something that may be confined (`AuthUser::confined`) says so themselves.
pub(crate) fn user_from_row(row: &rusqlite::Row, via_token: bool) -> rusqlite::Result<AuthUser> {
    let role: String = row.get(3)?;
    let org_role: String = row.get(5)?;

    Ok(AuthUser {
        id: row.get(0)?,
        name: row.get(1)?,
        email: row.get(2)?,
        role: Role::parse(&role).unwrap_or(Role::Member),
        org: row.get(4)?,
        org_role: OrgRole::parse(&org_role).unwrap_or(OrgRole::Member),
        via_token,
        confined: false,
        runner: None,
        through: Vec::new(),
    })
}

/// `user_id` acting in `org_id` with nobody asking: what work in the background (a task of the
/// schedule, a run's proposals, sending changes to Jira, the demo) acts as. It has the person's
/// role in that organization, the project's and never the person's own; `None` when they are not
/// an active member of it, or their account is deactivated.
pub fn acting_in(connection: &Connection, user_id: Id, org_id: Id) -> ApiResult<Option<AuthUser>> {
    query_one(
        connection,
        "SELECT u.id, u.name, u.email, u.role, m.org_id, m.role FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?2 AND m.active = 1
         WHERE u.id = ?1 AND u.active = 1",
        (user_id, org_id),
        |row| user_from_row(row, false),
    )
}

/// [`acting_in`], as whoever holds something that may be confined (`AuthUser::confined`): what a desktop
/// app or a connected app is given. `None` also when it is and the person administers the instance now.
pub(crate) fn acting_as_let_in(connection: &Connection, user_id: Id, org_id: Id, confined: bool) -> ApiResult<Option<AuthUser>> {
    let now = acting_in(connection, user_id, org_id)?.filter(|now| !(confined && now.is_operator()));

    Ok(now.map(|now| AuthUser { confined, ..now }))
}

/// `user` as they are now: their role in the organization read again, for a request that lasts
/// (the live stream). `None` once they are no longer an active member of it, or their account is
/// switched off, or a confined caller administers the instance, or the organization asks a caller who
/// signed in with a password for its own sign-in.
pub fn refreshed(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<Option<AuthUser>> {
    let Some(now) = acting_as_let_in(connection, user.id, user.org, user.confined)? else { return Ok(None) };

    if !user.via_token && !now.confined && !required::password_enough(app, connection, &now)? {
        return Ok(None);
    }

    Ok(Some(AuthUser { via_token: user.via_token, through: user.through.clone(), ..now }))
}

/// What a request signs in with, as its session or API token is kept: the token before the cookie, as
/// [`authenticate`] takes them.
pub fn signed_in_with(headers: &HeaderMap) -> Option<String> {
    bearer_token(headers).or_else(|| cookie_value(headers, SESSION_COOKIE)).map(|token| digest(&token))
}

/// Whether the session or API token [`signed_in_with`] named is still there.
pub fn still_signed_in(connection: &Connection, signed_in_with: &str) -> ApiResult<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM session WHERE id = ?1 AND expires_at > ?2) OR EXISTS (SELECT 1 FROM api_token WHERE token_hash = ?1)",
        (signed_in_with, now_iso()),
        |row| row.get(0),
    )?)
}

/// The user an API token belongs to. Also used by modules that accept tokens on their own routes.
pub fn user_for_token(app: &App, token: &str) -> ApiResult<Option<AuthUser>> {
    let hash = digest(token);
    let found = app.read(|connection| {
        query_one(
            connection,
            "SELECT u.id, u.name, u.email, u.role, t.org_id, m.role, t.id, t.last_used_at, t.confined FROM api_token t JOIN user u ON u.id = t.user_id
             JOIN org_member m ON m.org_id = t.org_id AND m.user_id = u.id AND m.active = 1
             WHERE t.token_hash = ?1 AND u.active = 1 AND (t.confined = 0 OR (?2 AND u.role != 'admin'))",
            (&hash, app.config.sso),
            |row| Ok((AuthUser { confined: row.get(8)?, ..user_from_row(row, true)? }, row.get::<_, Id>(6)?, row.get::<_, Option<String>>(7)?)),
        )
    })?;
    let Some((user, token_id, last_used)) = found else { return Ok(None) };
    let today = now_iso()[..10].to_string();

    if last_used.is_none_or(|at| !at.starts_with(&today)) {
        app.db.write(|tx| Ok(tx.execute("UPDATE api_token SET last_used_at = ?1 WHERE id = ?2", (now_iso(), token_id))?))?;
    }

    Ok(Some(user))
}

fn authenticate(app: &App, parts: &Parts) -> ApiResult<MaybeUser> {
    let nobody = || MaybeUser { user: None, csrf: None, newcomer: None };

    if let Some(token) = bearer_token(&parts.headers) {
        let user = user_for_token(app, &token)?.ok_or_else(ApiError::unauthorized)?;

        return Ok(MaybeUser { user: Some(user), csrf: None, newcomer: None });
    }

    let Some(token) = cookie_value(&parts.headers, SESSION_COOKIE) else { return Ok(nobody()) };
    let (member, newcomer) = app.read(|connection| {
        // A session an organization's identity provider let in (`AuthUser::confined`) is nobody's in
        // any other organization, wherever it was moved, nor once the person administers the instance,
        // nor while the instance has single sign-on off. Any other session is nobody's in an organization
        // that asks its members for its own sign-in, for as long as it does.
        let sql = format!(
            "SELECT u.id, u.name, u.email, u.role, s.org_id, m.role, s.csrf, s.sso_org_id IS NOT NULL FROM session s JOIN user u ON u.id = s.user_id
             JOIN org_member m ON m.org_id = s.org_id AND m.user_id = u.id AND m.active = 1
             WHERE s.id = ?1 AND s.expires_at > ?2 AND u.active = 1
               AND CASE WHEN s.sso_org_id IS NULL THEN {} ELSE ?3 AND s.sso_org_id = s.org_id AND u.role != 'admin' END",
            required::password_enters(app)
        );
        let member = query_one(
            connection,
            &sql,
            (digest(&token), now_iso(), app.config.sso),
            |row| Ok((AuthUser { confined: row.get(7)?, ..user_from_row(row, false)? }, row.get::<_, String>(6)?)),
        )?;

        if member.is_some() {
            return Ok((member, None));
        }

        // Only a session that acts in no organization at all: one whose organization the person
        // is no longer active in stays signed out, as it always was.
        let newcomer = query_one(
            connection,
            "SELECT u.id, u.name, u.email, s.csrf FROM session s JOIN user u ON u.id = s.user_id
             WHERE s.id = ?1 AND s.expires_at > ?2 AND s.org_id IS NULL AND s.sso_org_id IS NULL AND u.active = 1",
            (digest(&token), now_iso()),
            |row| Ok((Newcomer { id: row.get(0)?, name: row.get(1)?, email: row.get(2)? }, row.get::<_, String>(3)?)),
        )?;

        Ok((None, newcomer))
    })?;

    if let Some((newcomer, csrf)) = newcomer {
        // A tab that shows an organization while its session acts in none loads again.
        if parts.headers.contains_key(ORG_HEADER) {
            return Err(org_changed());
        }

        check_csrf(parts, &csrf)?;

        return Ok(MaybeUser { user: None, csrf: Some(csrf), newcomer: Some(newcomer) });
    }

    let Some((user, csrf)) = member else { return Ok(nobody()) };

    // Before the CSRF token: a tab left on another organization holds a stale token as well, and
    // it is told to load again rather than that its token is wrong. A request that names no
    // organization (an older tab, a script with the cookie) acts where the session is.
    if let Some(shown) = parts.headers.get(ORG_HEADER) {
        if shown.to_str().ok().map(str::trim) != Some(user.org.to_string().as_str()) {
            return Err(org_changed());
        }
    }

    check_csrf(parts, &csrf)?;

    Ok(MaybeUser { user: Some(user), csrf: Some(csrf), newcomer: None })
}

/// Refuses a write that does not carry the CSRF token of its session.
fn check_csrf(parts: &Parts, csrf: &str) -> ApiResult<()> {
    let safe = matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS);

    if !safe {
        let sent = parts.headers.get(CSRF_HEADER).and_then(|value| value.to_str().ok());

        if sent != Some(csrf) {
            return Err(ApiError::forbidden("Missing or stale CSRF token; reload the page"));
        }
    }

    Ok(())
}

/// The refusal of a request that needs an organization from a session that acts in none yet.
pub fn no_organization() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::FORBIDDEN,
        NO_ORGANIZATION,
        "This session acts in no organization; sign in to one, found one or ask to join one",
    )
}

/// The refusal of a request from a tab that shows another organization than its session's.
pub fn org_changed() -> ApiError {
    ApiError::new(axum::http::StatusCode::CONFLICT, ORG_CHANGED, "This page shows another organization than the one you are in now; reload it")
}

impl FromRequestParts<App> for MaybeUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        authenticate(app, parts)
    }
}

/// The member a request acts as, in an organization, before the freeze of an organization that is
/// to be deleted or suspended is looked at.
fn member(app: &App, parts: &Parts) -> ApiResult<AuthUser> {
    let caller = authenticate(app, parts)?;
    let user = match (caller.user, caller.newcomer) {
        (Some(user), _) => user,
        (None, Some(_)) => return Err(no_organization()),
        (None, None) => return Err(ApiError::unauthorized()),
    };

    in_module(app, parts, user)
}

/// `user` acting through the module whose routes the request is in, if it is in one: a module the
/// instance's administrator switched off for the organization the request acts in has no routes
/// for it (`services::limits::modules_off`), as a module switched off for the instance has none.
/// The administrator keeps the module's instance routes ([`InstanceRoute`]) whatever their own
/// organization has.
fn in_module(app: &App, parts: &Parts, user: AuthUser) -> ApiResult<AuthUser> {
    let Some(ModuleScope(module_id)) = parts.extensions.get::<ModuleScope>() else { return Ok(user) };
    let instance = parts.extensions.get::<InstanceRoute>().is_some() && user.is_operator();

    if !instance && app.read(|connection| crate::services::limits::module_off_in_org(connection, user.org, module_id))? {
        return Err(ApiError::not_found("Module"));
    }

    Ok(user.through(module_id))
}

/// A member, for a request that only reads, or that changes an organization which is neither to be
/// deleted nor suspended: while it is (TEAM-63, `org_deletion`; TEAM-178, `suspension`), every other
/// request is refused with `org_deletion::FROZEN`, in the core's routes and the modules' alike, for a
/// browser session and an API token alike. What a frozen organization still takes asks for
/// [`EvenFrozen`] instead.
impl FromRequestParts<App> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let user = member(app, parts)?;
        refuse_write_if_frozen(app, parts, &user)?;

        Ok(user)
    }
}

fn refuse_write_if_frozen(app: &App, parts: &Parts, user: &AuthUser) -> ApiResult<()> {
    if matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }

    app.read(|connection| crate::services::org_deletion::refuse_if_frozen(connection, user.org))
}

/// The caller of a route a shared runner needs (TEAM-221): a runner signed in with a credential of its own
/// (`services::runner_credentials`), or whoever [`AuthUser`] takes, as it takes them. Every other route
/// refuses the credential as it refuses an unknown token, which is all it is there: it is in no table of API
/// tokens or sessions. A handler that asks for this says itself what of the organization the runner reaches
/// ([`AuthUser::holds`], [`AuthUser::require_agent_runs`]), and is on the list of
/// `crates/hub-server/tests/runner_routes.rs`.
pub struct RunnerOrMember(pub AuthUser);

impl FromRequestParts<App> for RunnerOrMember {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let user = match signed_runner(app, parts)? {
            Some(runner) => runner,
            None => member(app, parts)?,
        };
        refuse_write_if_frozen(app, parts, &user)?;

        Ok(Self(user))
    }
}

/// The runner whose credential the request carries, on a route that takes one; `None` when it carries none.
fn signed_runner(app: &App, parts: &Parts) -> ApiResult<Option<AuthUser>> {
    let Some(token) = bearer_token(&parts.headers).filter(|token| token.starts_with(runner_credentials::PREFIX)) else { return Ok(None) };
    let runner = runner_credentials::caller_for(app, &token)?.ok_or_else(ApiError::unauthorized)?;

    in_module(app, parts, runner).map(Some)
}

/// A member whose request goes through while their organization is to be deleted (TEAM-63) or is
/// suspended (TEAM-178): taking the deletion back, switching the browser session to another
/// organization, revoking an API token or a runner's credential, answering an invitation into another
/// organization, stopping an agent run, and the agents' endpoint, whose tools refuse each write themselves.
///
/// Of a suspended organization also what its owners keep, an archive of its data and asking for its
/// deletion (each refuses itself what a pending deletion does not allow); and, for the instance's
/// administrator whose session acts in the very organization, suspending and restoring one, and
/// asking everybody to load the page again, which is nothing of any organization's.
///
/// And what is the person's own rather than the organization's: setting and removing their
/// personal keys, their mail preferences, marking their notifications read, declining a desktop
/// app's request to connect, linking and unlinking their GitHub account, and leaving the
/// organization. (`PATCH /api/me` takes an [`Account`] and refuses itself what would change the
/// organization.) Nothing else asks for it: what writes the organization's data, or makes a
/// credential that acts in it (an API token, an approved desktop app), stays refused.
pub struct EvenFrozen(pub AuthUser);

impl FromRequestParts<App> for EvenFrozen {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        member(app, parts).map(Self)
    }
}

/// The caller of the one endpoint an app connected through OAuth may call (TEAM-83, `docs/oauth.md`):
/// the MCP endpoint. An access token (`services::oauth::ACCESS_PREFIX`) acts only at the address it
/// was given for; a shared runner's credential is taken too ([`RunnerOrMember`]), for the tools that only
/// read; anything else is taken as [`EvenFrozen`] takes it. Every other endpoint refuses an
/// access token, which is in no table of API tokens or sessions.
///
/// A refusal for want of a caller says where to learn how to become one (RFC 9728 §5.1), which is
/// how ChatGPT or Claude.ai find out that they are to connect with OAuth.
pub struct OAuthOrMember(pub AuthUser);

/// The refusal of [`OAuthOrMember`]: an [`ApiError`], with `WWW-Authenticate` when it is a 401.
pub struct Challenge {
    pub error: ApiError,
    /// The address of the endpoint's protected resource metadata.
    pub metadata: String,
    /// An access token was sent and is no good (RFC 6750 §3.1).
    pub invalid_token: bool,
}

impl axum::response::IntoResponse for Challenge {
    fn into_response(self) -> axum::response::Response {
        let unauthorized = self.error.status == axum::http::StatusCode::UNAUTHORIZED;
        let mut response = self.error.into_response();

        if unauthorized {
            let invalid = if self.invalid_token { ", error=\"invalid_token\"" } else { "" };
            let value = format!("Bearer resource_metadata=\"{}\"{invalid}", self.metadata);

            if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
                response.headers_mut().insert(axum::http::header::WWW_AUTHENTICATE, value);
            }
        }

        response
    }
}

/// The address a request was made to, as it is outside (`TEAM_HUB_BASE_URL` and the path): what an
/// access token is given for, and what its protected resource metadata is named after.
pub fn resource_of(app: &App, parts: &Parts) -> String {
    let path = parts.extensions.get::<axum::extract::OriginalUri>().map_or_else(|| parts.uri.path().to_string(), |original| original.path().to_string());

    format!("{}{}", app.config.base_url.trim_end_matches('/'), path.trim_end_matches('/'))
}

/// The address of the protected resource metadata of `resource` (RFC 9728 §3.1).
pub fn metadata_of(app: &App, resource: &str) -> String {
    let base = app.config.base_url.trim_end_matches('/');

    format!("{base}/.well-known/oauth-protected-resource{}", resource.strip_prefix(base).unwrap_or_default())
}

impl FromRequestParts<App> for OAuthOrMember {
    type Rejection = Challenge;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let resource = resource_of(app, parts);
        let challenge = |error: ApiError, invalid_token: bool| Challenge { error, metadata: metadata_of(app, &resource), invalid_token };

        if let Some(token) = bearer_token(&parts.headers).filter(|token| token.starts_with(crate::services::oauth::ACCESS_PREFIX)) {
            let user = crate::services::oauth::user_for_access_token(app, &token, &resource).map_err(|error| challenge(error, false))?;
            let user = user.ok_or_else(|| challenge(ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "invalid_token", "The access token is wrong, expired or revoked"), true))?;

            return in_module(app, parts, user).map(Self).map_err(|error| challenge(error, false));
        }

        match signed_runner(app, parts) {
            Ok(Some(runner)) => Ok(Self(runner)),
            Ok(None) => member(app, parts).map(Self).map_err(|error| challenge(error, false)),
            Err(error) => Err(challenge(error, false)),
        }
    }
}

impl FromRequestParts<App> for Account {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let caller = authenticate(app, parts)?;

        match (caller.user, caller.newcomer) {
            (Some(user), _) => Ok(Self::Member(user)),
            (None, Some(newcomer)) => Ok(Self::Newcomer(newcomer)),
            (None, None) => Err(ApiError::unauthorized()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_counted_as_it_is_looked_up_and_no_longer_than_an_address() {
        let client = ClientIp { ip: Some("203.0.113.5".parse().unwrap()), trusted: true };
        let (pair, account, address) = login_keys(" Anna@Example.com ", &client);

        assert_eq!((pair.as_str(), account.as_str(), address.as_deref()), ("anna@example.com 203.0.113.5", "anna@example.com", Some("203.0.113.5")));
        assert_eq!(login_keys(&"a".repeat(2_000_000), &client).1.len(), LONGEST_EMAIL);

        let six = ClientIp { ip: Some("2001:db8:1:2:aaaa::1".parse().unwrap()), trusted: false };
        assert_eq!(login_keys("anna@example.com", &six).0, "anna@example.com 2001:db8:1:2::", "one IPv6 network is one caller");
    }
}
