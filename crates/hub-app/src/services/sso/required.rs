//! An organization that lets its members in only through its identity provider (TEAM-220): "required".
//!
//! A member's password then opens no session that acts in it, and the ones it opened before are nobody's there
//! ([`password_enters`]); in their other organizations nothing changes. Its owners and the instance's administrator
//! keep their passwords, or a provider that no longer works would lock everybody out: each such sign-in is in the
//! organization's history ([`note`]). API tokens, desktop apps, connected apps and runners go on until the person is
//! taken out of the organization.
//!
//! Somebody whose password is right and opens no session is told so ([`refusal`]) and goes to the provider, which
//! their account is connected to when they come back ([`start`], [`let_back_in`]). Or they ask for their own account
//! alone, in a session that acts in no organization (`auth::create_account_session`).
//!
//! It holds only while the provider lets people in at all (`enabled`), and while the instance has single sign-on on.

use hub_core::{AuditKind, Id, NamedOrganization};
use rusqlite::Connection;
use serde_json::json;

use super::oidc::Problem;
use super::sign_in::{begin, find, log, unavailable, Person, Started, Turned};
use super::{link, stored};
use crate::app::{Actor, App, Tx};
use crate::auth::{digest, AuthUser};
use crate::client::ClientIp;
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::{org_deletion, users};

/// The code of [`refusal`], by which the web and the desktop app know it.
pub const SSO_REQUIRED: &str = "sso_required";

/// Whether an organization asks its members for its own sign-in, as SQL over `org_sso r`.
const REQUIRED: &str = "r.enabled = 1 AND r.required = 1";

/// Whether a password lets the member `m` (`org_member`), whose account is `u`, into the organization, as SQL.
pub(crate) fn password_enters(app: &App) -> String {
    if !app.config.sso {
        return "1".to_string();
    }

    format!("(m.role = 'owner' OR u.role = 'admin' OR NOT EXISTS (SELECT 1 FROM org_sso r WHERE r.org_id = m.org_id AND {REQUIRED}))")
}

/// Whether `org_id` lets its members in only through its provider.
fn is_required(app: &App, connection: &Connection, org_id: Id) -> ApiResult<bool> {
    let found: Option<i64> = if app.config.sso {
        query_one(connection, &format!("SELECT 1 FROM org_sso r WHERE r.org_id = ?1 AND {REQUIRED}"), [org_id], |row| row.get(0))?
    } else {
        None
    };

    Ok(found.is_some())
}

/// [`password_enters`] for somebody already known to act in the organization, who signed in with a password.
pub(crate) fn password_enough(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<bool> {
    Ok(user.is_owner() || user.is_operator() || !is_required(app, connection, user.org)?)
}

/// The first organization of `user_id` that their password lets them into.
pub fn open_org(app: &App, connection: &Connection, user_id: Id) -> ApiResult<Option<Id>> {
    let sql = format!(
        "SELECT m.org_id FROM org_member m JOIN user u ON u.id = m.user_id WHERE m.user_id = ?1 AND m.active = 1 AND {} ORDER BY m.org_id LIMIT 1",
        password_enters(app)
    );

    query_one(connection, &sql, [user_id], |row| row.get(0))
}

/// The organizations of `user_id` that their password does not let them into, or `org_id` alone if it is one.
pub fn closed_to(app: &App, connection: &Connection, user_id: Id, org_id: Option<Id>) -> ApiResult<Vec<NamedOrganization>> {
    let sql = format!(
        "SELECT o.id, o.name FROM org_member m JOIN user u ON u.id = m.user_id JOIN organization o ON o.id = m.org_id
         WHERE m.user_id = ?1 AND m.active = 1 AND (?2 IS NULL OR m.org_id = ?2) AND NOT {} ORDER BY o.id",
        password_enters(app)
    );

    query_all(connection, &sql, (user_id, org_id), |row| Ok(NamedOrganization { id: row.get(0)?, name: row.get(1)? }))
}

/// The answer to `user_id`, whose password is right but opens no session in `org_id`, or in any organization of
/// theirs when none is given: which of them ask for their own sign-in, and the account's address, for the page that
/// leads there. None when the password is enough.
pub(crate) fn refusal(app: &App, connection: &Connection, user_id: Id, org_id: Option<Id>) -> ApiResult<Option<ApiError>> {
    let organizations = closed_to(app, connection, user_id, org_id)?;

    if organizations.is_empty() {
        return Ok(None);
    }

    let email = users::get_user(connection, user_id)?.email;
    let refusal = ApiError::new(
        axum::http::StatusCode::FORBIDDEN,
        SSO_REQUIRED,
        "Your organization lets its members in only with a company account. Sign in with it in the browser",
    );

    Ok(Some(refusal.with(json!({ "email": email, "organizations": organizations }))))
}

/// Records in the history of `org_id` that `user_id` comes into it with a password although it asks its members for
/// its own sign-in: one of its owners, or the instance's administrator.
pub(crate) fn note(app: &App, connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    if !is_required(app, connection, org_id)? {
        return Ok(());
    }

    audit::record(connection, &Actor::user(user_id), org_id, AuditKind::MemberPasswordUsed, Target::user(connection, user_id)?, json!({}))
}

/// Sends whoever has the account of `email`, with its `password`, to the provider of `org_id`, which does not let the
/// password in. The address need not be in a domain of the organization: the password says whose account it is, as it
/// does in the profile (`link::start`).
pub fn start(app: &App, client: &ClientIp, email: &str, password: &str, org_id: Id) -> ApiResult<Started> {
    app.sso.count_visit("start", client)?;
    let (user_id, hash) = users::verified(app, email, password, client)?;
    let (closed, provider) = app.read(|connection| Ok((refusal(app, connection, user_id, Some(org_id))?.is_some(), stored(app, connection, org_id)?)))?;

    // Another organization's settings are nobody's business, and an owner needs none of this.
    if !closed {
        return Err(ApiError::conflict("This organization does not ask you for a company account. Sign in with your password"));
    }

    let (provider, updated_at) = provider.ok_or_else(|| unavailable(org_id, Problem::Internal))?;

    begin(app, org_id, &provider, &updated_at, Some((user_id, digest(&hash))))
}

/// `person` came back from the provider of `org_id` after `user_id` had given their password ([`start`]), stored then
/// as `password_digest` says: the account to sign in, connected to who they are there if it was not yet.
pub(super) fn let_back_in(tx: &Tx, org_id: Id, person: &Person, user_id: Id, password_digest: &str) -> ApiResult<Result<Id, Turned>> {
    let turn_away = |why: &str, turned: Turned| {
        log(org_id, "required", why);

        Ok(Err(turned))
    };
    let Some(account) = find(tx, org_id, "u.id = ?2", user_id)? else { return turn_away("no_account", Turned::Refused) };
    let hash: Option<String> = tx.query_row("SELECT password_hash FROM user WHERE id = ?1", [user_id], |row| row.get(0))?;

    if !account.active || !account.active_here || account.operator {
        return turn_away(if account.operator { "operator" } else { "suspended_or_former" }, Turned::Refused);
    }

    // Whoever knew the password then may not be whoever set the one it has now.
    if hash.map(|hash| digest(&hash)).as_deref() != Some(password_digest) {
        return Ok(Err(Turned::State));
    }

    let holder: Option<Id> = query_one(
        tx,
        "SELECT user_id FROM user_identity WHERE org_id = ?1 AND issuer = ?2 AND subject = ?3",
        (org_id, &person.issuer, &person.subject),
        |row| row.get(0),
    )?;

    if holder == Some(user_id) {
        return Ok(Ok(user_id));
    }

    if holder.is_some() || link::subject_of(tx, org_id, &person.issuer, user_id)?.is_some() {
        return turn_away("taken", Turned::Taken);
    }

    if org_deletion::is_frozen(tx, org_id)? {
        return Ok(Err(Turned::Frozen));
    }

    link::connect(tx, org_id, &person.issuer, &person.subject, user_id)?;

    Ok(Ok(user_id))
}
