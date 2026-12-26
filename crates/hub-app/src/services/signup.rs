//! Signing up (TEAM-64). An account somebody registers for themselves belongs to no organization:
//! its session acts in none (`auth::Newcomer`) until the person founds one, and becomes its owner,
//! or asks to join one with its code and an owner says yes (`joining`).
//!
//! While the instance sends mail, the address must be confirmed through a link mailed to it before
//! the account founds or joins an organization: nobody founds a company, or knocks on one's door,
//! in the name of an address they do not read. Without mail there is nothing to confirm with, and
//! nothing is asked.
//!
//! While the instance sends mail, the answer to registering is the same whether the address had an
//! account or not, and no session opens: a new address gets the link that confirms it, an address
//! in use a mail saying it has an account already. That hides the address from the answer alone:
//! whoever then signs in with the password they typed still learns whether a new account was made.
//! Without mail an address in use is a conflict, as it always was.
//!
//! The mail to an address a newcomer's account has comes with a link to set a new password, which
//! no owner of an organization can send them: whoever registered first with somebody else's
//! address loses the account to whoever reads its mail, and a newcomer who forgot their password
//! gets back in.
//!
//! The link confirms the address only for the account it was made for, signed in: whoever made an
//! account with somebody else's address does not get it confirmed by that person clicking an
//! unsolicited link.
//!
//! Somebody who opens an organization's link to join it without an account registers with its code
//! (`Registration::join_code`), and the request to join goes out by itself once nothing stands in
//! its way: at once without mail, and when the address is confirmed with it (`ask_pending`). It is
//! the request they would have made themselves: the address is confirmed first, and an owner still
//! lets them in or not. The code is kept only for an account the registering made, never for an
//! address that had one, so nobody knocks on a door in the name of somebody else's account. It
//! goes with the account when the address's holder takes it back through a mailed link, and it is
//! sent only while the account is still a newcomer.
//!
//! One account founds one organization at most (`organization.founded_by`). How many accounts and
//! organizations one address makes is limited as well (`SignupLimits`). The instance's administrator
//! founds as many as they are asked to, also while nobody may register (`found`).

use std::time::Duration;

use axum::http::StatusCode;
use chrono::{SecondsFormat, Utc};
use hub_core::{AuditKind, Id, OrgRole, Organization, User};
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::app::App;
use crate::auth::{self, Account, AuthUser, Newcomer, Session};
use crate::client::{ClientIp, Limiter};
use crate::db::{now_iso, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::Target;
use crate::services::invitations::{self, compose, unreachable};
use crate::services::mail::{self, Message};
use crate::services::{accounts, joining, membership, orgs, users};

/// New accounts from one address that is the caller's own, per hour.
const REGISTRATIONS_PER_ADDRESS: u32 = 5;
/// New accounts per hour from callers without an address of their own: behind a proxy whose
/// header is not configured, that is everybody together.
const REGISTRATIONS_SHARED: u32 = 30;
const HOUR: Duration = Duration::from_secs(3600);
/// Organizations founded from one address that is the caller's own, per day.
const FOUNDINGS_PER_ADDRESS: u32 = 3;
/// Organizations founded per day by callers without an address of their own, together.
const FOUNDINGS_SHARED: u32 = 30;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Links one account asks for, per hour.
const CONFIRMATIONS_PER_ACCOUNT: u32 = 5;
/// Links asked for per hour from one address that is the caller's own, whichever accounts ask.
const CONFIRMATIONS_PER_ADDRESS: u32 = 10;
/// Links asked for per hour by callers without an address of their own, together.
const CONFIRMATIONS_SHARED: u32 = 60;
/// Mails registering sends one recipient per hour, whoever registers with their address and from
/// wherever: more are not sent, and the answer stays the same.
const REGISTRATION_MAILS_PER_RECIPIENT: u32 = 3;
/// Links to set a new password asked for on the sign-in page from one address that is the caller's
/// own, per hour, whichever addresses they are for.
const PASSWORD_RESETS_PER_ADDRESS: u32 = 10;
/// The same per hour from callers without an address of their own, together.
const PASSWORD_RESETS_SHARED: u32 = 60;
/// Mails asking for a new password sends one recipient per hour, whoever asks. Counted apart from
/// the mails of registering (`REGISTRATION_MAILS_PER_RECIPIENT`): those bring a member no link, so
/// a stranger who uses them up would otherwise keep the person from getting one.
const PASSWORD_RESET_MAILS_PER_RECIPIENT: u32 = 3;
/// Changes of one account's own address, per hour: each answer tells whether another account has
/// the address typed, as an answer to registering does not.
const ADDRESS_CHANGES_PER_ACCOUNT: u32 = 10;
/// Changes of their own address from one address that is the caller's own, per hour, whichever
/// accounts make them.
const ADDRESS_CHANGES_PER_ADDRESS: u32 = 10;
/// Changes of their own address per hour by callers without an address of their own, together.
const ADDRESS_CHANGES_SHARED: u32 = 30;
const LIMITED_KEYS: usize = 10_000;
/// How long a link that confirms an address works.
const LINK_DAYS: i64 = 7;

/// What one address may make, counted by each application on its own.
pub struct SignupLimits {
    registrations: Limiter,
    registrations_shared: Limiter,
    foundings: Limiter,
    foundings_shared: Limiter,
    confirmations: Limiter,
    confirmations_from_address: Limiter,
    confirmations_shared: Limiter,
    registration_mails: Limiter,
    password_resets: Limiter,
    password_resets_shared: Limiter,
    password_reset_mails: Limiter,
    address_changes: Limiter,
    address_changes_from_address: Limiter,
    address_changes_shared: Limiter,
}

impl Default for SignupLimits {
    fn default() -> Self {
        Self {
            registrations: Limiter::new(REGISTRATIONS_PER_ADDRESS, HOUR, LIMITED_KEYS),
            registrations_shared: Limiter::new(REGISTRATIONS_SHARED, HOUR, 1),
            foundings: Limiter::new(FOUNDINGS_PER_ADDRESS, DAY, LIMITED_KEYS),
            foundings_shared: Limiter::new(FOUNDINGS_SHARED, DAY, 1),
            confirmations: Limiter::new(CONFIRMATIONS_PER_ACCOUNT, HOUR, LIMITED_KEYS),
            confirmations_from_address: Limiter::new(CONFIRMATIONS_PER_ADDRESS, HOUR, LIMITED_KEYS),
            confirmations_shared: Limiter::new(CONFIRMATIONS_SHARED, HOUR, 1),
            registration_mails: Limiter::new(REGISTRATION_MAILS_PER_RECIPIENT, HOUR, LIMITED_KEYS),
            password_resets: Limiter::new(PASSWORD_RESETS_PER_ADDRESS, HOUR, LIMITED_KEYS),
            password_resets_shared: Limiter::new(PASSWORD_RESETS_SHARED, HOUR, 1),
            password_reset_mails: Limiter::new(PASSWORD_RESET_MAILS_PER_RECIPIENT, HOUR, LIMITED_KEYS),
            address_changes: Limiter::new(ADDRESS_CHANGES_PER_ACCOUNT, HOUR, LIMITED_KEYS),
            address_changes_from_address: Limiter::new(ADDRESS_CHANGES_PER_ADDRESS, HOUR, LIMITED_KEYS),
            address_changes_shared: Limiter::new(ADDRESS_CHANGES_SHARED, HOUR, 1),
        }
    }
}

impl SignupLimits {
    /// Counts an attempt to register, made or refused: a refusal tells whether an address has an
    /// account where no mail goes, so trying addresses one after another is limited too.
    pub fn count_registration(&self, client: &ClientIp) -> ApiResult<()> {
        let allowed = match client.own() {
            Some(address) => self.registrations.hit(&address.to_string()),
            None => self.registrations_shared.hit(""),
        };

        if !allowed {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_registrations",
                "Too many accounts were created from here; try again in an hour",
            ));
        }

        Ok(())
    }

    /// Counts an organization about to be founded.
    pub fn count_founding(&self, client: &ClientIp) -> ApiResult<()> {
        let allowed = match client.own() {
            Some(address) => self.foundings.hit(&address.to_string()),
            None => self.foundings_shared.hit(""),
        };

        if !allowed {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_organizations",
                "Too many organizations were founded from here; try again tomorrow",
            ));
        }

        Ok(())
    }

    /// Counts an attempt of `user_id` to change their own address, made or refused: the refusal of
    /// an address in use tells that somebody has it, so trying addresses one after another through
    /// one's own account is limited as registering is.
    pub fn count_address_change(&self, user_id: Id, client: &ClientIp) -> ApiResult<()> {
        let from_here = match client.own() {
            Some(address) => self.address_changes_from_address.hit(&address.to_string()),
            None => self.address_changes_shared.hit(""),
        };

        if !(self.address_changes.hit(&user_id.to_string()) && from_here) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_address_changes",
                "The e-mail address was changed too often; try again in an hour",
            ));
        }

        Ok(())
    }

    /// Counts a link `user_id` asks for from `client`, per account and per address: every account
    /// mails only itself, but many accounts from one place would still use up the instance's mail.
    /// A link the account's count refuses is not counted against the address.
    fn count_confirmation(&self, user_id: Id, client: &ClientIp) -> ApiResult<()> {
        let allowed = self.confirmations.hit(&user_id.to_string())
            && match client.own() {
                Some(address) => self.confirmations_from_address.hit(&address.to_string()),
                None => self.confirmations_shared.hit(""),
            };

        if !allowed {
            return Err(too_many_links());
        }

        Ok(())
    }

    /// Counts a link to set a new password asked for from `client`, before anybody looks whether
    /// the address it is for has an account: the refusal is the same for every address.
    pub fn count_password_reset(&self, client: &ClientIp) -> ApiResult<()> {
        let allowed = match client.own() {
            Some(address) => self.password_resets.hit(&address.to_string()),
            None => self.password_resets_shared.hit(""),
        };

        if !allowed {
            return Err(too_many_links());
        }

        Ok(())
    }

    /// Counts a mail registering is about to send `email`; false once that address has had its
    /// share within the hour, and the mail is not sent.
    fn may_mail_on_registration(&self, email: &str) -> bool {
        self.registration_mails.hit(&email.to_lowercase())
    }

    /// Counts a mail about to go to `email` because a new password was asked for with it; false
    /// once that address has had its share within the hour, and the mail is not sent.
    pub(crate) fn may_mail_password_reset(&self, email: &str) -> bool {
        self.password_reset_mails.hit(&email.to_lowercase())
    }
}

fn too_many_links() -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_links", "Too many links were sent; try again in an hour")
}

/// Refuses an account to somebody who has not accepted the terms of whoever runs the instance
/// (`TEAM_HUB_LEGAL_DIR`, TEAM-169): on registering, and on answering an invitation that sets the
/// password of an account nobody can sign in to. An instance without terms asks nobody.
pub fn check_terms(app: &App, accepted: bool) -> ApiResult<()> {
    if app.config.legal.terms.is_some() && !accepted {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "terms_not_accepted", "Accept the terms to create an account"));
    }

    Ok(())
}

/// Records that `user_id` has just accepted the terms this server shows, and keeps their text (TEAM-198).
/// Called where `check_terms` was asked, in the transaction that makes the account or sets its password.
/// The version is a digest of both texts, `(cat terms.html; printf '\0'; cat pl/terms.html) | sha256sum`,
/// since nothing says which of them the person read. Accepted again, the same version keeps the first time.
pub(crate) fn record_terms(app: &App, connection: &Connection, user_id: Id) -> ApiResult<()> {
    let Some(terms) = &app.config.legal.terms else { return Ok(()) };
    let version = hex::encode(Sha256::digest([&terms.english[..], b"\0", &terms.polish[..]].concat()));

    connection.execute(
        "INSERT INTO terms_text (version, english, polish) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        (&version, &terms.english[..], &terms.polish[..]),
    )?;
    connection.execute(
        "INSERT INTO terms_acceptance (user_id, version, accepted_at) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        (user_id, &version, now_iso()),
    )?;

    Ok(())
}

/// Whether `user_id` has a record of accepting the terms while nobody has shown that they read the
/// mail of its address. Whoever takes the account through a link mailed there may not be who accepted
/// them, so they are asked for the terms themselves, and the record is theirs from then on.
pub fn accepted_unproven(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    let sql = "SELECT 1 FROM terms_acceptance a JOIN user u ON u.id = a.user_id WHERE u.id = ?1 AND u.email_proven = 0 LIMIT 1";
    let found: Option<i64> = query_one(connection, sql, [user_id], |row| row.get(0))?;

    Ok(found.is_some())
}

/// What somebody types to register.
pub struct Registration {
    pub name: String,
    pub email: String,
    pub password: String,
    /// The language of the mail: "pl", or English.
    pub language: String,
    /// The code, or the whole link, of the organization the person asks to join once their
    /// account is ready; empty when they ask for nothing.
    pub join_code: String,
}

/// What registering did.
pub enum Registered {
    /// The instance sends no mail: the new account is signed in, to a session in no organization.
    SignedIn(User, Session),
    /// A mail went to the address (or would have, were it reachable): the link that confirms a new
    /// account, or the news that the address has one already. Nobody is signed in, and the answer
    /// is the same either way.
    Mailed,
}

/// Registers an account in no organization (see the module). The caller has checked that the
/// instance takes new accounts and that its terms are accepted, and counted the attempt.
pub fn register(app: &App, input: &Registration) -> ApiResult<Registered> {
    let name = users::clean_name(&input.name)?;
    let email = users::clean_email(&input.email)?;
    auth::check_password(&input.password)?;
    let ready = app.read(mail::ready)?;

    if !ready {
        let (user, session) = app.db.write(|tx| {
            set_up(tx)?;

            if accounts::is_barred(app, tx, &email)? {
                return Err(users::address_in_use());
            }

            let user = users::create_newcomer(tx, &name, &email, &input.password)?;
            keep_language(tx, user.id, &input.language)?;
            record_terms(app, tx, user.id)?;
            keep_join_code(tx, user.id, &input.join_code)?;
            let session = auth::create_session(app, tx, user.id)?;

            Ok((user, session))
        })?;
        // Nothing is confirmed without mail: the request goes out at once, as if they asked.
        let newcomer = Account::Newcomer(Newcomer { id: user.id, name: user.name.clone(), email: user.email.clone() });

        // The account and its session are made by now, so the answer stays a success. What
        // failed rolled back with its own transaction: the code stays kept for a later
        // `ask_pending` (when the address is confirmed), and the lobby still lets the person ask
        // with a code themselves.
        if let Err(error) = ask_pending(app, &newcomer) {
            tracing::warn!("the request to join asked for while registering did not go out yet: {}", error.message);
        }

        return Ok(Registered::SignedIn(user, session));
    }

    // Counted before anything is made: over the limit, a newcomer's link to set a new password
    // is not replaced by one that never goes out.
    let mails = app.signup_limits.may_mail_on_registration(&email);
    let made = app.db.write(|tx| {
        set_up(tx)?;

        // Nothing is mailed about an address kept from new accounts: it has none to come back to.
        if accounts::is_barred(app, tx, &email)? {
            auth::hash_password(&input.password)?;

            return Ok(Made::Barred);
        }

        if users::address_taken(tx, &email)? {
            // As long as making the account would take, so the time says nothing either.
            auth::hash_password(&input.password)?;
            let id: Id = tx.query_row("SELECT id FROM user WHERE email = ?1", [&email], |row| row.get(0))?;

            if mails && membership::is_newcomer(tx, id)? {
                let inviter = invitations::mailed_invitation(tx, &email, Some(id))?;

                return Ok(Made::Newcomer(invitations::newcomer_password_link(app, tx, id, &email)?, inviter));
            }

            return Ok(Made::Taken);
        }

        let user = users::create_newcomer(tx, &name, &email, &input.password)?;
        keep_language(tx, user.id, &input.language)?;
        // Only here, for the account just made: an address in use above keeps nothing of it.
        record_terms(app, tx, user.id)?;
        keep_join_code(tx, user.id, &input.join_code)?;
        let (link, expires) = store_link(app, tx, user.id, &user.email)?;

        Ok(Made::New(user, link, expires))
    })?;
    let polish = input.language == "pl";
    let forgot = format!("{}/forgot", app.config.base_url.trim_end_matches('/'));
    let message = match made {
        Made::New(user, link, expires) => confirmation_message(&user.name, &user.email, &link, &expires, polish),
        Made::Newcomer((link, expires), inviter) => exists_message(&email, &forgot, Some((&link, &expires)), inviter.as_deref(), polish),
        Made::Taken => exists_message(&email, &forgot, None, None, polish),
        Made::Barred => return Ok(Registered::Mailed),
    };

    if mails && !unreachable(&message.to) {
        if let Err(error) = mail::send(app, &message) {
            // The answer stays the same; a new account asks for the link again once signed in.
            tracing::warn!("a mail about registering did not go out: {}", error.for_log());
        }
    }

    Ok(Registered::Mailed)
}

/// What registering with mail found: a new account with the link that confirms its address, an
/// address in use by a newcomer, with a link to set a new password and when it stops working, and
/// the organization whose invitation waits for them, one in use by anybody else, or one kept from new
/// accounts (`accounts::is_barred`).
enum Made {
    New(User, String, String),
    Newcomer((String, String), Option<String>),
    Taken,
    Barred,
}

/// The language the person registered in, which the mail they get later is written in (an owner's
/// answer to their request to join): "pl" or "en"; anything else leaves it to their browser.
fn keep_language(connection: &Connection, user_id: Id, language: &str) -> ApiResult<()> {
    if matches!(language, "pl" | "en") {
        connection.execute("UPDATE user SET language = ?1 WHERE id = ?2", (language, user_id))?;
    }

    Ok(())
}

/// Keeps the code of the organization a new account asks to join (`ask_pending`), as the code
/// alone: one its owners replace in the meantime is nobody's code by then.
fn keep_join_code(connection: &Connection, user_id: Id, typed: &str) -> ApiResult<()> {
    let code = joining::clean_code(typed);

    if !code.is_empty() {
        connection.execute(
            "INSERT INTO signup_join_code (user_id, code, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (user_id) DO UPDATE SET code = ?2, created_at = ?3",
            (user_id, &code, now_iso()),
        )?;
    }

    Ok(())
}

/// Whether `user_id` registered with a code to join that still waits for their address to be
/// confirmed.
pub fn has_pending_join(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT 1 FROM signup_join_code WHERE user_id = ?1", [user_id], |row| row.get::<_, i64>(0))?.is_some())
}

/// Sends the request to join that `caller` asked for while registering, once their address needs
/// no confirming any more: through `joining::ask`, as if they asked themselves, so an owner still
/// answers it and nothing tells whether the code is anybody's. The code is used once, whatever
/// the answer. `true` when a code was waiting and went out; while the address still waits for its
/// confirmation, the code waits too. It is for a newcomer only: one who has been in an organization
/// since (founded one, was let in, accepted an invitation) asked nothing of the kind, and the code
/// goes unsent.
pub fn ask_pending(app: &App, caller: &Account) -> ApiResult<bool> {
    let user_id = caller.id();
    let code = app.db.write(|tx| {
        if needs_confirmation(tx, user_id)? {
            return Ok(None);
        }

        if !membership::is_newcomer(tx, user_id)? {
            forget_join_code(tx, user_id)?;

            return Ok(None);
        }

        let code: Option<String> = query_one(tx, "SELECT code FROM signup_join_code WHERE user_id = ?1", [user_id], |row| row.get(0))?;
        forget_join_code(tx, user_id)?;

        Ok(code)
    })?;

    let Some(code) = code else {
        return Ok(false);
    };

    // What refuses the request (too many waiting, a token instead of a browser) refuses it as it
    // would have refused the person; the account and its confirmation stand.
    if let Err(error) = app.write(caller.actor(), |tx| joining::ask(tx, caller, &code)) {
        tracing::warn!("the request to join made while registering did not go out: {}", error.message);
    }

    Ok(true)
}

/// The code `user_id` registered with goes unsent: whoever holds the account now did not type it
/// (it was taken back through a link mailed to its address), or it has been used.
pub fn forget_join_code(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM signup_join_code WHERE user_id = ?1", [user_id])?;

    Ok(())
}

fn set_up(connection: &Connection) -> ApiResult<()> {
    if users::setup_required(connection)? {
        return Err(ApiError::conflict("This instance is not set up yet"));
    }

    Ok(())
}

/// A new link to confirm `email`, the address of `user_id`, which replaces any link it had; with
/// when it stops working, as the mail shows it.
fn store_link(app: &App, connection: &Connection, user_id: Id, email: &str) -> ApiResult<(String, String)> {
    let token = auth::random_token()?;
    let now = Utc::now();
    let expires = (now + chrono::Duration::days(LINK_DAYS)).to_rfc3339_opts(SecondsFormat::Millis, true);

    connection.execute(
        "INSERT INTO address_link (user_id, token_hash, email, sent_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (user_id) DO UPDATE SET token_hash = ?2, email = ?3, sent_at = ?4, expires_at = ?5",
        (user_id, auth::digest(&token), email, now.to_rfc3339_opts(SecondsFormat::Millis, true), &expires),
    )?;

    // After the `#` it stays in the browser: no server and no proxy writes it to a log.
    let link = format!("{}/confirm#{token}", app.config.base_url.trim_end_matches('/'));
    let shown = expires.get(..16).unwrap_or(&expires).replace('T', " ");

    Ok((link, shown))
}

/// The link of `user_id` goes: their address changed, and it was for the old one.
pub fn forget_address_link(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM address_link WHERE user_id = ?1", [user_id])?;

    Ok(())
}

/// Whether `user_id` must confirm their address before founding or joining an organization: the
/// instance sends mail and they have not shown yet that they read the mail of their address.
pub fn needs_confirmation(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    if !mail::ready(connection)? {
        return Ok(false);
    }

    let proven: Option<bool> = query_one(connection, "SELECT email_proven FROM user WHERE id = ?1", [user_id], |row| row.get(0))?;

    Ok(!proven.unwrap_or(false))
}

/// Whether an owner of `org_id` who is not the instance's administrator adds new people without
/// typing a password for them: somebody founded the organization with their own account
/// (`founded_by`), and the instance sends mail. The first organization, and those the administrator
/// founds, have owners the administrator chose. A typed password would give its owner an account
/// they sign in to under an address nobody has shown they read, which the address's holder could
/// not take back by registering (`register`); the invitation mailed instead proves the address.
/// Without mail anybody makes such an account by registering, and an owner gives the password.
pub fn types_no_password(connection: &Connection, org_id: Id) -> ApiResult<bool> {
    let founded: Option<bool> = query_one(connection, "SELECT founded_by IS NOT NULL FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?;

    Ok(founded == Some(true) && mail::ready(connection)?)
}

/// Whether `user` adds new people only by invitation, typing no password for them: an owner who is
/// not the instance's administrator, in an organization whose owners type none
/// (`types_no_password`). The form that adds people and the request it sends ask the same.
pub fn invites_only(connection: &Connection, user: &AuthUser) -> ApiResult<bool> {
    Ok(!user.is_operator() && types_no_password(connection, user.org)?)
}

/// Refuses `user_id` while they must confirm their address (`needs_confirmation`).
pub fn require_confirmed(connection: &Connection, user_id: Id) -> ApiResult<()> {
    if needs_confirmation(connection, user_id)? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "address_unconfirmed", "Confirm your e-mail address first: open the link mailed to it"));
    }

    Ok(())
}

/// Mails `user_id` a new link to confirm their address, in `language`. `false` when there is
/// nothing to confirm: the instance sends no mail, or the address is confirmed already.
pub fn request_confirmation(app: &App, user_id: Id, language: &str, client: &ClientIp) -> ApiResult<bool> {
    let (needed, user) = app.read(|connection| Ok((needs_confirmation(connection, user_id)?, users::get_user(connection, user_id)?)))?;

    if !needed {
        return Ok(false);
    }

    if unreachable(&user.email) {
        return Err(ApiError::bad_request("No message can reach your address; change it in your profile first"));
    }

    app.signup_limits.count_confirmation(user_id, client)?;
    let (link, expires) = app.db.write(|tx| store_link(app, tx, user_id, &user.email))?;
    mail::send(app, &confirmation_message(&user.name, &user.email, &link, &expires, language == "pl"))?;

    Ok(true)
}

/// The signed-in `user_id` confirms their address with a link mailed to it, which is still their
/// account's address. The link of another account, like one that expired or was replaced, works
/// for nobody here. A link works once.
pub fn confirm(connection: &Connection, token: &str, user_id: Id) -> ApiResult<()> {
    let found: Option<Id> = query_one(
        connection,
        "SELECT a.user_id FROM address_link a JOIN user u ON u.id = a.user_id
         WHERE a.token_hash = ?1 AND a.user_id = ?2 AND a.expires_at > ?3 AND a.email = u.email COLLATE NOCASE",
        (auth::digest(token.trim()), user_id, now_iso()),
        |row| row.get(0),
    )?;

    if found.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no_link", "This link does not work any more; ask for a new one"));
    }

    connection.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [user_id])?;
    forget_address_link(connection, user_id)
}

/// Whether `user_id` has founded an organization through the application.
pub fn has_founded(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    let found: Option<i64> = query_one(connection, "SELECT 1 FROM organization WHERE founded_by = ?1", [user_id], |row| row.get(0))?;

    Ok(found.is_some())
}

/// Whether `user_id` may found an organization now: the instance takes new ones (the same switch
/// as new accounts, `TEAM_HUB_REGISTRATION` or the instance's administrator's, `limits::registration`)
/// and they have founded none. The instance's administrator (`operator`) always may.
pub fn can_found(app: &App, connection: &Connection, user_id: Id, operator: bool) -> ApiResult<bool> {
    Ok(operator || (crate::services::limits::registration(connection, &app.config)? && !has_founded(connection, user_id)?))
}

/// A new organization, and the browser session that founded it acts in it from now on.
pub struct Founded {
    pub organization: Organization,
    /// The session's new CSRF token.
    pub csrf: Option<String>,
}

/// `caller` founds an organization called `name` and becomes its owner; their browser session
/// (`session_token`) acts in it from now on, and so do their sessions in no organization. It
/// starts empty: no example data. Only where the instance takes new accounts, in the browser,
/// once the address is confirmed (`require_confirmed`), and once for each account.
///
/// The instance's administrator founds one for somebody else to run: they invite its real owner as
/// any owner does, and leave. None of that but the browser is asked of them: they run the instance,
/// and the first account of one never confirmed its address. It is not the one organization their
/// account may found, so it names no founder (`founded_by`), and it is not counted.
///
/// With `withdraw_requests` the person founds their own instead of waiting: their requests to join
/// that still wait are withdrawn with the founding, or not at all when it fails.
pub fn found(app: &App, caller: &Account, name: &str, client: &ClientIp, session_token: Option<&str>, withdraw_requests: bool) -> ApiResult<Founded> {
    let operator = caller.is_operator();

    if !operator && !app.read(|connection| crate::services::limits::registration(connection, &app.config))? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "founding_closed",
            "This instance does not take new organizations; ask an administrator for an invitation",
        ));
    }

    if caller.via_token() {
        return Err(ApiError::forbidden("Organizations are founded in the browser, signed in, not with an API token"));
    }

    caller.refuse_confined()?;

    let name = orgs::clean_name(name)?.to_string();
    let user_id = caller.id();
    let founded = || ApiError::conflict("You have founded an organization already; an account founds one");

    if !operator {
        app.read(|connection| {
            require_confirmed(connection, user_id)?;

            if has_founded(connection, user_id)? {
                return Err(founded());
            }

            Ok(())
        })?;
        // Counted once the founding can go ahead, so a typo in the name costs nothing.
        app.signup_limits.count_founding(client)?;
    }

    app.write(caller.actor(), |tx| {
        // The account may have been suspended or deleted since the request came in: the organization
        // would have an owner nobody signs in as.
        accounts::refuse_work(tx, user_id)?;

        if !operator && has_founded(tx, user_id)? {
            return Err(founded());
        }

        let code = auth::random_token()?[..32].to_string();
        // Never the number of one deleted (TEAM-63): a link that names it must not lead here.
        let org_id = super::org_deletion::next_org_id(tx)?;
        tx.execute(
            "INSERT INTO organization (id, name, join_code, created_at, founded_by) VALUES (?1, ?2, ?3, ?4, ?5)",
            (org_id, &name, &code, &tx.now, (!operator).then_some(user_id)),
        )?;

        orgs::add_member(tx, org_id, user_id, OrgRole::Owner)?;
        // The first entry of the new organization's log, by its founder, who is its owner by it:
        // no entry of its own says they were added.
        tx.audit(org_id, AuditKind::OrgFounded, Target::new("organization", Some(org_id), name.clone()), json!({}))?;

        if withdraw_requests {
            joining::withdraw_all(tx, user_id)?;
        }

        let csrf = orgs::move_session(app, tx, user_id, org_id, session_token)?;
        orgs::adopt_newcomer_sessions(tx, user_id, org_id)?;

        Ok(Founded { organization: orgs::organization(tx, org_id)?, csrf })
    })
}

fn confirmation_message(name: &str, email: &str, link: &str, expires: &str, polish: bool) -> Message {
    if polish {
        compose(
            email,
            "Potwierdź swój adres w TeamHub".to_string(),
            format!("Cześć, {name}!"),
            vec!["Ktoś, zapewne Ty, założył konto w TeamHub z tym adresem. Potwierdź go, aby założyć organizację albo poprosić o dołączenie do jednej.".to_string()],
            "Potwierdź adres",
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli to nie Ty zakładałeś konto, nic nie rób."),
            link,
        )
    } else {
        compose(
            email,
            "Confirm your address on TeamHub".to_string(),
            format!("Hello {name},"),
            vec!["Somebody, probably you, created a TeamHub account with this address. Confirm it to found an organization or ask to join one.".to_string()],
            "Confirm the address",
            format!("The link works until {expires} (UTC), and once. If you did not create the account, do nothing."),
            link,
        )
    }
}

/// The mail to an address in use. A newcomer's account comes with a link to set a new password
/// (`reset`, with when it stops working): no owner of an organization can send them one. It names
/// the organization whose invitation waits for them (`inviter`). Anybody else is led to the page that
/// mails one to who can sign in, and tells the others what lets them in (`forgot`,
/// `invitations::forgotten_password`).
fn exists_message(email: &str, forgot: &str, reset: Option<(&str, &str)>, inviter: Option<&str>, polish: bool) -> Message {
    let invitation = inviter.map(|organization| invitations::invitation_line(organization, polish));

    match (reset, polish) {
        (Some((link, expires)), true) => compose(
            email,
            "Masz już konto w TeamHub".to_string(),
            "Cześć!".to_string(),
            [
                "Ktoś, zapewne Ty, próbował założyć konto w TeamHub z tym adresem. Masz już konto z tym adresem: zaloguj się nim.".to_string(),
                "Jeśli nie pamiętasz hasła, ustaw nowe przyciskiem poniżej.".to_string(),
            ]
            .into_iter()
            .chain(invitation)
            .collect(),
            "Ustaw nowe hasło",
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli to nie Ty, nic nie rób: nikt nie założył nowego konta, a hasło zostaje, jakie było."),
            link,
        ),
        (Some((link, expires)), false) => compose(
            email,
            "You already have a TeamHub account".to_string(),
            "Hello,".to_string(),
            [
                "Somebody, probably you, tried to create a TeamHub account with this address. You already have an account with it: sign in with that one.".to_string(),
                "If you do not remember the password, set a new one with the button below.".to_string(),
            ]
            .into_iter()
            .chain(invitation)
            .collect(),
            "Set a new password",
            format!("The link works until {expires} (UTC), and once. If it was not you, do nothing: no new account was made, and the password stays as it was."),
            link,
        ),
        (None, true) => compose(
            email,
            "Masz już konto w TeamHub".to_string(),
            "Cześć!".to_string(),
            vec![
                "Ktoś, zapewne Ty, próbował założyć konto w TeamHub z tym adresem. Konto z tym adresem już istnieje, więc nowe nie powstało.".to_string(),
                "Zaloguj się nim, jeśli możesz. Jeśli nie pamiętasz hasła, poproś o nowe przyciskiem poniżej.".to_string(),
            ],
            "Poproś o nowe hasło",
            "Jeśli to nie Ty, nic nie rób: nikt nie założył nowego konta.".to_string(),
            forgot,
        ),
        (None, false) => compose(
            email,
            "You already have a TeamHub account".to_string(),
            "Hello,".to_string(),
            vec![
                "Somebody, probably you, tried to create a TeamHub account with this address. An account with it exists already, so no new one was made.".to_string(),
                "Sign in with it if you can. If you do not remember the password, ask for a new one with the button below.".to_string(),
            ],
            "Ask for a new password",
            "If it was not you, do nothing: no new account was made.".to_string(),
            forgot,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn from(ip: &str) -> ClientIp {
        ClientIp { ip: Some(ip.parse::<IpAddr>().unwrap()), trusted: true }
    }

    #[test]
    fn one_address_founds_three_organizations_a_day_and_another_address_is_counted_on_its_own() {
        let limits = SignupLimits::default();
        let address = from("203.0.113.40");

        assert!((0..FOUNDINGS_PER_ADDRESS).all(|_| limits.count_founding(&address).is_ok()));
        assert_eq!(limits.count_founding(&address).unwrap_err().status, StatusCode::TOO_MANY_REQUESTS);
        assert!(limits.count_founding(&from("198.51.100.40")).is_ok());
    }

    #[test]
    fn one_address_registers_five_accounts_an_hour() {
        let limits = SignupLimits::default();
        let address = from("203.0.113.41");

        assert!((0..REGISTRATIONS_PER_ADDRESS).all(|_| limits.count_registration(&address).is_ok()));
        assert_eq!(limits.count_registration(&address).unwrap_err().status, StatusCode::TOO_MANY_REQUESTS);
        // Founding is counted apart from registering.
        assert!(limits.count_founding(&address).is_ok());
    }

    #[test]
    fn callers_without_an_address_of_their_own_share_one_count() {
        let limits = SignupLimits::default();
        let shared = ClientIp::default();

        assert!((0..FOUNDINGS_SHARED).all(|_| limits.count_founding(&shared).is_ok()));
        assert!(limits.count_founding(&shared).is_err());

        // An address that is not the caller's own (no trusted proxy names it) counts with them.
        let untrusted = ClientIp { ip: Some("203.0.113.42".parse::<IpAddr>().unwrap()), trusted: false };
        assert!((0..REGISTRATIONS_SHARED).all(|n| limits.count_registration(if n % 2 == 0 { &shared } else { &untrusted }).is_ok()));
        assert_eq!(limits.count_registration(&shared).unwrap_err().code, "too_many_registrations");
        assert!(limits.count_registration(&untrusted).is_err());
    }

    #[test]
    fn one_account_asks_for_five_links_an_hour() {
        let limits = SignupLimits::default();
        let address = from("203.0.113.43");

        assert!((0..CONFIRMATIONS_PER_ACCOUNT).all(|_| limits.count_confirmation(7, &address).is_ok()));
        assert_eq!(limits.count_confirmation(7, &address).unwrap_err().code, "too_many_links");
        assert!(limits.count_confirmation(8, &address).is_ok(), "another account is counted on its own");
    }

    #[test]
    fn one_address_asks_for_ten_links_an_hour_whichever_accounts_ask() {
        let limits = SignupLimits::default();
        let address = from("203.0.113.44");

        assert!((0..CONFIRMATIONS_PER_ADDRESS).all(|n| limits.count_confirmation(Id::from(n / 2), &address).is_ok()));
        assert_eq!(limits.count_confirmation(100, &address).unwrap_err().code, "too_many_links");
        assert!(limits.count_confirmation(100, &from("198.51.100.44")).is_ok(), "another address is counted on its own");

        let shared = ClientIp::default();
        assert!((0..CONFIRMATIONS_SHARED).all(|n| limits.count_confirmation(Id::from(1000 + n / 5), &shared).is_ok()));
        assert!(limits.count_confirmation(2000, &shared).is_err());
    }

    #[test]
    fn one_recipient_gets_three_mails_from_registering_an_hour() {
        let limits = SignupLimits::default();

        assert!((0..REGISTRATION_MAILS_PER_RECIPIENT).all(|_| limits.may_mail_on_registration("anna@corp.dev")));
        assert!(!limits.may_mail_on_registration("ANNA@corp.dev"), "counted whatever the case");
        assert!(limits.may_mail_on_registration("ben@corp.dev"));
    }

    #[test]
    fn one_address_asks_for_ten_new_passwords_an_hour() {
        let limits = SignupLimits::default();
        let address = from("203.0.113.45");

        assert!((0..PASSWORD_RESETS_PER_ADDRESS).all(|_| limits.count_password_reset(&address).is_ok()));
        assert_eq!(limits.count_password_reset(&address).unwrap_err().code, "too_many_links");
        assert!(limits.count_password_reset(&from("198.51.100.45")).is_ok(), "another address is counted on its own");

        let shared = ClientIp::default();
        assert!((0..PASSWORD_RESETS_SHARED).all(|_| limits.count_password_reset(&shared).is_ok()));
        assert!(limits.count_password_reset(&shared).is_err(), "callers without an address of their own share one count");
    }

    #[test]
    fn the_mails_of_registering_use_up_none_of_the_mails_with_a_new_password() {
        let limits = SignupLimits::default();

        assert!((0..10).filter(|_| limits.may_mail_on_registration("anna@corp.dev")).count() == REGISTRATION_MAILS_PER_RECIPIENT as usize);
        assert!((0..PASSWORD_RESET_MAILS_PER_RECIPIENT).all(|_| limits.may_mail_password_reset("anna@corp.dev")));
        assert!(!limits.may_mail_password_reset("ANNA@corp.dev"), "counted whatever the case");
        assert!(limits.may_mail_password_reset("ben@corp.dev"));
    }
}
