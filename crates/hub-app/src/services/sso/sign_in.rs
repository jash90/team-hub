//! Signing in through an organization's identity provider (TEAM-220), by somebody who has no session yet.
//!
//! They give their address ([`start`]), and only its domain is looked up: the organization that proved it says
//! where they sign in. Whoever gave a password that opens nothing there starts in `super::required` instead. The
//! provider sends them back ([`arrive`]), and [`decide`] says who that is here. Whoever is
//! known goes in; whoever would join, or gets an account, says so first on a page of its own ([`offer`],
//! [`finish`]). What they get is a session that acts in that organization alone (`AuthUser::confined`).
//!
//! The provider is one organization's, and it says whatever its administrator wants. So it is believed only about
//! addresses in the domains that organization proved, it never lets anybody in as the instance's administrator, and
//! it takes no account over from somebody who may be another person than the one it vouches for. Why somebody is
//! turned away stays in the log: the page says the same to all of them, or it would tell who has an account.

use std::collections::HashMap;

use hub_core::{AuditKind, Id, OrgRole, SsoFinish, User};
use rusqlite::{Connection, ToSql};

use super::oidc::{self, Problem, Provider, Trip};
use super::{callback_url, cutoff, domains, is_foreign, link, required, still_open, stored};
use crate::app::{Actor, App, Tx};
use crate::auth::{self, digest, random_token, Session};
use crate::client::ClientIp;
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::membership::CLAIMED;
use crate::services::{accounts, invitations, limits, org_deletion, orgs, signup, users};

/// Where somebody who was turned away lands: the page that asks for the address. A fixed address of this instance.
pub const PAGE: &str = "/sso";
/// Where somebody who still has something to say yes to lands.
pub const FINISH_PAGE: &str = "/sso/finish";

/// A sign-in that has just begun.
pub struct Started {
    /// Where the browser goes: the provider's page.
    pub url: String,
    /// The browser's own secret, for a cookie: only the browser that started comes back.
    pub browser: String,
}

/// Sends whoever has `email` to the identity provider of the organization that proved its domain. The answer says
/// nothing of the address itself: nobody looks whether it has an account.
pub fn start(app: &App, client: &ClientIp, email: &str) -> ApiResult<Started> {
    app.sso.count_visit("start", client)?;
    let email = users::clean_email(email)?;
    let found = match domains::of_address(&email) {
        Some(domain) => app.read(|connection| open_for(app, connection, &domain))?,
        None => None,
    };
    let (org_id, provider, updated_at) = found.ok_or_else(|| {
        ApiError::new(axum::http::StatusCode::CONFLICT, "no_provider", "This domain has no company sign-in here. Sign in with your password, or ask an owner of your organization")
    })?;

    begin(app, org_id, &provider, &updated_at, None)
}

/// Starts a sign-in at the provider of `org_id`, last changed at `updated_at`: of anybody, or `of` the account whose
/// password was right, with a digest of that password as it is stored (`super::required`).
pub(super) fn begin(app: &App, org_id: Id, provider: &Provider, updated_at: &str, of: Option<(Id, String)>) -> ApiResult<Started> {
    let _waiting = app.sso.wait_for(org_id)?;
    let trip = Trip::new()?;
    let url = oidc::discover(app, &provider.issuer)
        .and_then(|metadata| oidc::sign_in_url(&metadata, provider, &callback_url(app), &trip))
        .map_err(|problem| unavailable(org_id, problem))?;
    let browser = random_token()?;
    let (user_id, password_digest) = of.unzip();

    app.db.write(|tx| {
        tx.execute("DELETE FROM sso_sign_in WHERE created_at < ?1", [cutoff()])?;

        // Another provider may have been entered while this one was asked.
        if !still_open(tx, org_id, updated_at)? {
            return Err(ApiError::conflict("The identity provider was changed meanwhile; try again"));
        }

        tx.execute(
            "INSERT INTO sso_sign_in (state_hash, browser_hash, org_id, nonce, verifier, created_at, user_id, password_digest)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (digest(&trip.state), digest(&browser), org_id, &trip.nonce, &trip.verifier, now_iso(), user_id, &password_digest),
        )?;

        Ok(())
    })?;

    Ok(Started { url, browser })
}

/// The organization that has proven `domain` and lets its people sign in at its provider.
fn open_for(app: &App, connection: &Connection, domain: &str) -> ApiResult<Option<(Id, Provider, String)>> {
    let org_id: Option<Id> = query_one(
        connection,
        "SELECT d.org_id FROM org_domain d JOIN org_sso s ON s.org_id = d.org_id WHERE d.domain = ?1 AND d.verified_at IS NOT NULL AND s.enabled = 1",
        [domain],
        |row| row.get(0),
    )?;
    let Some(org_id) = org_id else { return Ok(None) };

    Ok(stored(app, connection, org_id)?.map(|(provider, updated_at)| (org_id, provider, updated_at)))
}

/// What anybody but the owner reads when the provider cannot be asked: what is wrong is the owner's to see, in a test.
pub(super) fn unavailable(org_id: Id, problem: Problem) -> ApiError {
    log(org_id, "start", problem.code());

    ApiError::conflict("Your company's sign-in does not work right now. Try again in a while, or tell whoever runs your organization in TeamHub")
}

/// The only trace of a sign-in that did not work: whom it was about is left out.
pub(super) fn log(org_id: Id, step: &str, why: &str) {
    tracing::warn!(org = org_id, step, why, "a sign-in through an organization's identity provider did not work");
}

/// Why nobody was let in, as far as the page says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Turned {
    /// The trip was not started in this browser, took too long, or was to a provider changed since.
    State,
    /// The person cancelled it, or the provider did not let them in.
    Declined,
    /// The provider did not do its part.
    Provider,
    /// The account is not let in. The log says why.
    Refused,
    /// Whoever gave their password signed in at the provider as somebody else than the account is connected to.
    Taken,
    /// The organization can only be read, so nobody new gets in.
    Frozen,
    /// The organization has as many people as it may.
    Full,
}

impl Turned {
    /// What the page is told.
    pub fn code(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Declined => "declined",
            Self::Provider => "provider",
            Self::Refused => "refused",
            Self::Taken => "taken",
            Self::Frozen => "frozen",
            Self::Full => "full",
        }
    }
}

/// What coming back from the provider led to.
pub enum Arrived {
    /// Signed in.
    In(Session),
    /// Something is left to say yes to ([`offer`]).
    Asked,
    Turned(Turned),
}

/// Whom the provider vouches for.
pub(super) struct Person {
    pub(super) issuer: String,
    pub(super) subject: String,
    /// Their address, unless the provider says that it has not verified it.
    email: Option<String>,
    name: Option<String>,
}

/// The provider sent somebody back with `query` to the browser that holds `browser`. None when that browser started
/// no such sign-in: the trip may be an owner's test (`super::finish_test`).
pub fn arrive(app: &App, client: &ClientIp, browser: &str, query: &HashMap<String, String>) -> ApiResult<Option<Arrived>> {
    app.sso.count_visit("callback", client)?;
    let state = query.get("state").map(String::as_str).unwrap_or_default();
    let browser_hash = digest(browser);
    let taken = app.db.write(|tx| {
        // Used up, whatever comes of it.
        let trip = query_one(
            tx,
            "DELETE FROM sso_sign_in WHERE state_hash = ?1 AND browser_hash = ?2 AND subject IS NULL
             RETURNING org_id, nonce, verifier, created_at, user_id, password_digest",
            (digest(state), &browser_hash),
            |row| {
                let trip = Trip { state: state.to_string(), nonce: row.get(1)?, verifier: row.get(2)? };

                Ok((row.get::<_, Id>(0)?, trip, row.get::<_, String>(3)?, row.get::<_, Option<Id>>(4)?.zip(row.get::<_, Option<String>>(5)?)))
            },
        )?;
        let Some((org_id, trip, created_at, of)) = trip else { return Ok(None) };
        let provider = if created_at < cutoff() { None } else { stored(app, tx, org_id)? };

        Ok(Some((org_id, trip, provider, of)))
    })?;
    let Some((org_id, trip, provider, of)) = taken else { return Ok(None) };
    let Some((provider, updated_at)) = provider else { return Ok(Some(Arrived::Turned(Turned::State))) };

    let identified = {
        let _waiting = app.sso.wait_for(org_id)?;

        oidc::identify(app, org_id, &provider, &callback_url(app), &trip, query)
    };
    let identity = match identified {
        Ok(identity) => identity,
        Err(problem) => {
            log(org_id, "callback", problem.code());

            return Ok(Some(Arrived::Turned(if problem == Problem::Declined { Turned::Declined } else { Turned::Provider })));
        }
    };
    let foreign = app.read(|connection| is_foreign(connection, org_id, &provider, &identity))?;

    if foreign {
        log(org_id, "callback", Problem::GoogleDomain.code());

        return Ok(Some(Arrived::Turned(Turned::Refused)));
    }

    let person = Person {
        issuer: provider.issuer,
        subject: identity.subject,
        email: identity.email.filter(|_| identity.email_verified).and_then(|email| users::clean_email(&email).ok()),
        name: identity.name,
    };

    app.write(actor(), |tx| {
        if !still_open(tx, org_id, &updated_at)? {
            return Ok(Arrived::Turned(Turned::State));
        }

        if let Some((user_id, password_digest)) = &of {
            return Ok(match required::let_back_in(tx, org_id, &person, *user_id, password_digest)? {
                Err(turned) => Arrived::Turned(turned),
                Ok(user_id) => Arrived::In(auth::create_confined_session(tx, user_id, org_id)?),
            });
        }

        let user_id = match decide(app, tx, org_id, &person)? {
            Err(turned) => return Ok(Arrived::Turned(turned)),
            Ok(Way::In(user_id)) => user_id,
            Ok(Way::Connect(user_id)) => {
                link::connect(tx, org_id, &person.issuer, &person.subject, user_id)?;

                user_id
            }
            Ok(Way::Ask(_)) => {
                tx.execute(
                    "INSERT INTO sso_sign_in (state_hash, browser_hash, org_id, nonce, verifier, subject, email, name, created_at)
                     VALUES (?1, ?2, ?3, '', '', ?4, ?5, ?6, ?7)",
                    (digest(state), &browser_hash, org_id, &person.subject, &person.email, &person.name, now_iso()),
                )?;

                return Ok(Arrived::Asked);
            }
        };

        Ok(Arrived::In(auth::create_confined_session(tx, user_id, org_id)?))
    })
    .map(Some)
}

/// Nobody is signed in yet when somebody arrives, so what follows is the sign-in's.
fn actor() -> Actor {
    Actor::system("Single sign-on")
}

/// How somebody a provider vouches for gets in.
enum Way {
    /// Their identity is known, and they are one of the organization's people.
    In(Id),
    /// One of the organization's people signs in this way for the first time.
    Connect(Id),
    /// They have something to say yes to first: joining with the account they have, the terms for one nobody has
    /// claimed, or an account of their own when there is none.
    Ask(Option<Id>),
}

/// An account as [`decide`] looks at it.
pub(super) struct Found {
    id: Id,
    /// Neither suspended nor deleted.
    pub(super) active: bool,
    pub(super) operator: bool,
    /// In the organization now, or once: active, switched off or gone from it.
    here: bool,
    pub(super) active_here: bool,
    proven: bool,
    /// It has another way in: a password, or a company account, unless that was one at an earlier provider of this
    /// very organization, which nobody signs in with now (`auth::no_password_fits`).
    held: bool,
    claimed: bool,
}

pub(super) fn find(connection: &Connection, org_id: Id, condition: &str, value: impl ToSql) -> ApiResult<Option<Found>> {
    let sql = format!(
        "SELECT u.id, u.active = 1 AND u.deleted_at IS NULL, u.role = 'admin',
                m.user_id IS NOT NULL OR EXISTS (SELECT 1 FROM org_former_member f WHERE f.org_id = ?1 AND f.user_id = u.id),
                coalesce(m.active, 0) = 1, u.email_proven = 1,
                coalesce(u.password_hash, ?3) != ?3 OR EXISTS (SELECT 1 FROM user_identity h WHERE h.user_id = u.id), {CLAIMED}
         FROM user u LEFT JOIN org_member m ON m.user_id = u.id AND m.org_id = ?1 WHERE {condition}"
    );

    query_one(connection, &sql, (org_id, value, auth::no_password_fits(org_id)), |row| {
        Ok(Found {
            id: row.get(0)?,
            active: row.get(1)?,
            operator: row.get(2)?,
            here: row.get(3)?,
            active_here: row.get(4)?,
            proven: row.get(5)?,
            held: row.get(6)?,
            claimed: row.get(7)?,
        })
    })
}

/// Who `person` is in `org_id`, and how they get in. Asked when they come back and again when they have said yes.
fn decide(app: &App, connection: &Connection, org_id: Id, person: &Person) -> ApiResult<Result<Way, Turned>> {
    let turn_away = |why: &str| {
        log(org_id, "decide", why);

        Ok(Err(Turned::Refused))
    };
    // An invitation they could answer once signed in (`invitations::waiting`): it went to an address they have
    // shown they read.
    let invited = |user_id: Id| Ok::<bool, ApiError>(invitations::waiting(connection, user_id, Some(org_id), false)?.is_some());
    // Nobody new gets into an organization that can only be read, or that is full. Said before anything about an
    // account is, or the answer would tell who has one.
    let closed = |user_id: Option<Id>| {
        Ok::<Option<Turned>, ApiError>(if org_deletion::is_frozen(connection, org_id)? {
            Some(Turned::Frozen)
        } else if limits::people_full(connection, org_id, user_id)?.is_some() {
            Some(Turned::Full)
        } else {
            None
        })
    };

    let known: Option<Id> = query_one(
        connection,
        "SELECT user_id FROM user_identity WHERE org_id = ?1 AND issuer = ?2 AND subject = ?3",
        (org_id, &person.issuer, &person.subject),
        |row| row.get(0),
    )?;

    if let Some(user_id) = known {
        let Some(account) = find(connection, org_id, "u.id = ?2", user_id)? else { return turn_away("no_account") };

        if !account.active || account.operator {
            return turn_away(if account.operator { "operator" } else { "suspended" });
        }

        if account.active_here {
            return Ok(Ok(Way::In(user_id)));
        }

        if !invited(user_id)? {
            return turn_away("former");
        }

        return Ok(closed(Some(user_id))?.map_or(Ok(Way::Ask(Some(user_id))), Err));
    }

    let Some(email) = &person.email else { return turn_away("no_verified_email") };

    if !domains::is_proven(connection, org_id, domains::of_address(email).as_deref())? {
        return turn_away("foreign_domain");
    }

    // One nobody claimed in time gives its address up, as when somebody registers with it. Not while an invitation of
    // this organization is still there, though run out: an owner chose the role it gives, and sends a new one.
    let was_invited: Option<i64> =
        query_one(connection, "SELECT 1 FROM invitation i JOIN user u ON u.id = i.user_id WHERE i.org_id = ?1 AND u.email = ?2", (org_id, email), |row| row.get(0))?;
    let has_account = was_invited.is_some() || users::address_taken(connection, email)?;
    let account = if has_account { find(connection, org_id, "u.email = ?2", email)? } else { None };

    if let Some(turned) = closed(account.as_ref().map(|account| account.id))? {
        return Ok(Err(turned));
    }

    let jit: bool = connection.query_row("SELECT coalesce(max(jit), 0) FROM org_sso WHERE org_id = ?1", [org_id], |row| row.get(0))?;
    let Some(account) = account else {
        return if accounts::is_barred(app, connection, email)? {
            turn_away("barred")
        } else if !jit {
            turn_away("no_account")
        } else {
            Ok(Ok(Way::Ask(None)))
        };
    };
    let other_subject: Option<i64> =
        query_one(connection, "SELECT 1 FROM user_identity WHERE org_id = ?1 AND issuer = ?2 AND user_id = ?3", (org_id, &person.issuer, account.id), |row| row.get(0))?;

    if !account.active {
        return turn_away("suspended");
    }

    if account.operator {
        return turn_away("operator");
    }

    // The address went to somebody else at the company: the account is still the first person's.
    if other_subject.is_some() {
        return turn_away("second_subject");
    }

    if account.active_here {
        return if !account.claimed {
            Ok(Ok(Way::Ask(Some(account.id))))
        } else if account.proven || !account.held {
            Ok(Ok(Way::Connect(account.id)))
        } else {
            // Anybody types any address into their own account. Connected all the same, the person the provider
            // vouches for would work in an account whose password somebody else knows. Its owner connects it
            // themselves, from their profile (`link`).
            turn_away("unproven")
        };
    }

    // Somebody switched off here, or gone, comes back when an owner says so. Anybody else joins with an account
    // of their own, where the organization takes in whoever its provider lets in, or invited them.
    if invited(account.id)? || (jit && account.proven && !account.here) {
        Ok(Ok(Way::Ask(Some(account.id))))
    } else {
        turn_away(match (account.here, account.proven) {
            (true, _) => "former",
            (false, false) => "unproven",
            (false, true) => "not_a_member",
        })
    }
}

/// Somebody who came back to `browser` and still has something to say yes to, and how they get in.
fn asked(app: &App, connection: &Connection, browser: &str) -> ApiResult<(Id, Person, Way)> {
    let row: Option<(Id, Person)> = query_one(
        connection,
        "SELECT w.org_id, s.issuer, w.subject, w.email, w.name FROM sso_sign_in w JOIN org_sso s ON s.org_id = w.org_id
         WHERE w.browser_hash = ?1 AND w.subject IS NOT NULL AND w.created_at >= ?2 AND s.enabled = 1",
        (digest(browser), cutoff()),
        |row| Ok((row.get(0)?, Person { issuer: row.get(1)?, subject: row.get(2)?, email: row.get(3)?, name: row.get(4)? })),
    )?;
    let (org_id, person) = row.ok_or_else(gone)?;

    match decide(app, connection, org_id, &person)? {
        Ok(way) => Ok((org_id, person, way)),
        // Why nobody new gets in at all is no secret: it is said as it is elsewhere.
        Err(Turned::Frozen) => Err(org_deletion::refuse_if_frozen(connection, org_id).err().unwrap_or_else(refusal)),
        Err(Turned::Full) => Err(limits::refuse_if_people_full(connection, org_id, None).err().unwrap_or_else(refusal)),
        Err(_) => Err(refusal()),
    }
}

/// The answer to a browser that has no sign-in to finish.
pub fn gone() -> ApiError {
    ApiError::new(axum::http::StatusCode::CONFLICT, "sign_in_over", "This sign-in took too long or was already finished. Start again")
}

fn refusal() -> ApiError {
    ApiError::forbidden(
        "Your company's sign-in does not let this account in here. If you were invited, open the link in the invitation, or ask an owner for a new one if it has run out. If you have a password, sign in with it: you are then led to your company's page, or you connect your company account in your profile",
    )
}

/// Whether somebody who gets in through `way` accepts the terms first: whoever has no account yet, or one nobody has
/// claimed.
fn asks_terms(app: &App, connection: &Connection, way: &Way) -> ApiResult<bool> {
    let claimed = match way {
        Way::Ask(Some(user_id)) => connection.query_row(&format!("SELECT {CLAIMED} FROM user u WHERE u.id = ?1"), [user_id], |row| row.get(0))?,
        Way::Ask(None) => false,
        Way::In(_) | Way::Connect(_) => true,
    };

    Ok(!claimed && app.config.legal.terms.is_some())
}

/// What the browser that holds `browser` still has to say yes to.
pub fn offer(app: &App, client: &ClientIp, browser: &str) -> ApiResult<SsoFinish> {
    app.sso.count_visit("finish", client)?;

    app.read(|connection| {
        let (org_id, person, way) = asked(app, connection, browser)?;
        let email = match way {
            Way::In(user_id) | Way::Connect(user_id) | Way::Ask(Some(user_id)) => users::get_user(connection, user_id)?.email,
            Way::Ask(None) => person.email.unwrap_or_default(),
        };

        Ok(SsoFinish { organization: orgs::organization(connection, org_id)?.name, email, asks_terms: asks_terms(app, connection, &way)? })
    })
}

/// They said yes: signs them in, after joining the organization or making their account as [`decide`] says now. A
/// refusal changes nothing, and they can try again for as long as the sign-in lasts.
pub fn finish(app: &App, client: &ClientIp, browser: &str, accepts_terms: bool) -> ApiResult<(User, Session)> {
    app.sso.count_visit("finish", client)?;

    app.write(actor(), |tx| {
        let (org_id, person, way) = asked(app, tx, browser)?;
        let new_here = asks_terms(app, tx, &way)?;

        if new_here {
            signup::check_terms(app, accepts_terms)?;
        }

        let user_id = match way {
            Way::In(user_id) => user_id,
            Way::Connect(user_id) => {
                link::connect(tx, org_id, &person.issuer, &person.subject, user_id)?;

                user_id
            }
            Way::Ask(found) => enter(tx, org_id, &person, found)?,
        };

        if new_here {
            signup::record_terms(app, tx, user_id)?;
        }

        tx.execute("DELETE FROM sso_sign_in WHERE browser_hash = ?1", [digest(browser)])?;

        Ok((users::get_user(tx, user_id)?, auth::create_confined_session(tx, user_id, org_id)?))
    })
}

/// Makes the account when there is none, connects it to the identity and lets it into the organization.
fn enter(tx: &Tx, org_id: Id, person: &Person, found: Option<Id>) -> ApiResult<Id> {
    let invitation = match found {
        Some(user_id) => invitations::waiting(tx, user_id, Some(org_id), false)?,
        None => None,
    };
    let user_id = match found {
        Some(user_id) => user_id,
        None => {
            let email = person.email.as_deref().unwrap_or_default();

            users::create_let_in(tx, &name_of(person.name.as_deref(), email), email)?
        }
    };

    if link::subject_of(tx, org_id, &person.issuer, user_id)?.is_none() {
        link::connect(tx, org_id, &person.issuer, &person.subject, user_id)?;
    }

    // A link to set a password may have been handed to somebody else while nobody had claimed the account.
    invitations::forget_password_link(tx, user_id)?;

    if auth::acting_in(tx, user_id, org_id)?.is_some() {
        invitations::use_up(tx, org_id, user_id)?;
    } else {
        let (role, how) = match invitation {
            Some((_, role)) => (role, AuditKind::InvitationAccepted),
            None => (OrgRole::Member, AuditKind::MemberJoinedSso),
        };
        invitations::join(tx, org_id, user_id, role, how)?;
    }

    Ok(user_id)
}

/// What a new account is called: the name the provider gives, or the part of the address before the `@`.
fn name_of(name: Option<&str>, email: &str) -> String {
    let text = name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| email.split('@').next().unwrap_or_default());
    let cut: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();

    cut.trim_end().to_string()
}
