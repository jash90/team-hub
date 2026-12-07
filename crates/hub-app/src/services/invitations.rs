//! Invitations: a message with a link, through which somebody whose account is already here
//! (an administrator added it, an import made it) sets a password and comes in. The account
//! stays the one it was, so what it wrote and did stays theirs.

use chrono::{Duration, SecondsFormat, Utc};
use hub_core::{Id, Invitation, InvitationKind, InvitationOffer, PersonAccess, Role};
use rusqlite::Connection;
use serde::Deserialize;

use crate::app::App;
use crate::auth::{self, AuthUser, Session};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::mail::{self, escape, Message};
use crate::services::membership::CAN_SIGN_IN;
use crate::services::orgs;
use crate::services::users::{clean_email, get_user};

const DAYS: i64 = 7;

/// Nobody can read mail there (RFC 2606).
fn unreachable(email: &str) -> bool {
    let domain = email.rsplit('@').next().unwrap_or_default();
    let top = domain.rsplit('.').next().unwrap_or_default();

    matches!(top, "invalid" | "example" | "test" | "localhost") || matches!(domain, "example.com" | "example.net" | "example.org")
}

fn taken(connection: &Connection, email: &str, user_id: Id) -> ApiResult<()> {
    let other: Option<Id> = query_one(connection, "SELECT id FROM user WHERE email = ?1 AND id != ?2", (email, user_id), |row| row.get(0))?;

    match other {
        Some(_) => Err(ApiError::conflict("Somebody already uses that e-mail address")),
        None => Ok(()),
    }
}

/// Whether `user_id` can sign in now (`membership::CAN_SIGN_IN`); `None` when there is no such account.
fn can_sign_in(connection: &Connection, user_id: Id) -> ApiResult<Option<bool>> {
    query_one(connection, &format!("SELECT {CAN_SIGN_IN} FROM user u WHERE u.id = ?1"), [user_id], |row| row.get(0))
}

/// Who may be invited: somebody who cannot sign in, because they have no password yet or are
/// active in no organization.
fn may_be_invited(connection: &Connection, user_id: Id) -> ApiResult<()> {
    let has_access = can_sign_in(connection, user_id)?;

    match has_access {
        None => Err(ApiError::not_found("User")),
        Some(true) => Err(ApiError::conflict("This person can sign in already")),
        Some(false) => Ok(()),
    }
}

/// Who of the people of `org_id` can sign in and who has an invitation, for its owners.
pub fn list_access(connection: &Connection, org_id: Id) -> ApiResult<Vec<PersonAccess>> {
    query_all(
        connection,
        "SELECT u.id, u.password_hash IS NOT NULL, i.email, i.sent_at, i.expires_at, i.kind FROM user u LEFT JOIN invitation i ON i.user_id = u.id
         WHERE u.id IN (SELECT user_id FROM org_member WHERE org_id = ?1) ORDER BY u.id",
        [org_id],
        |row| {
            let email: Option<String> = row.get(2)?;

            Ok(PersonAccess {
                user_id: row.get(0)?,
                has_password: row.get(1)?,
                invitation: match email {
                    Some(email) => Some(Invitation { kind: kind_of(row.get(5)?), email, sent_at: row.get(3)?, expires_at: row.get(4)? }),
                    None => None,
                },
            })
        },
    )
}

fn kind_of(text: String) -> InvitationKind {
    InvitationKind::parse(&text).unwrap_or(InvitationKind::Invite)
}

/// Somebody who has signed in to an account before keeps its address: an invitation to another
/// one would let whoever reads that mailbox take the account over.
fn keeps_address(connection: &Connection, user_id: Id, email: &str) -> ApiResult<()> {
    let stored: Option<(String, bool)> =
        query_one(connection, "SELECT email, password_hash IS NOT NULL FROM user WHERE id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    match stored {
        Some((stored, true)) if !stored.eq_ignore_ascii_case(email) => {
            Err(ApiError::conflict("This person has signed in before, so the invitation can only go to the address of their account"))
        }
        _ => Ok(()),
    }
}

/// Who may get a link to set a new password: somebody who can sign in now.
fn may_reset(connection: &Connection, user_id: Id) -> ApiResult<()> {
    match can_sign_in(connection, user_id)? {
        None => Err(ApiError::not_found("User")),
        Some(false) => Err(ApiError::conflict("Only somebody who can sign in gets a link to set a new password; invite the others")),
        Some(true) => Ok(()),
    }
}

pub fn forget(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM invitation WHERE user_id = ?1", [user_id])?;

    Ok(())
}

/// After `user_id` stopped being active in an organization (switched off, left, removed): an
/// invitation to come in goes, since only an organization that has the person to itself sends
/// one (`invite`), and that is the one they left. A link to set a new password stays while the
/// person can still sign in to another organization, since it is about the account; once they can
/// sign in nowhere it goes too.
pub fn forget_on_departure(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM invitation WHERE user_id = ?1 AND kind = 'invite'", [user_id])?;

    if can_sign_in(connection, user_id)? != Some(true) {
        forget(connection, user_id)?;
    }

    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InvitationInput {
    pub email: String,
    /// The language the message is written in: "pl" or "en".
    pub language: String,
}

fn message(inviter: &str, name: &str, email: &str, link: &str, expires: &str, has_work: bool, polish: bool) -> Message {
    if polish {
        let mut lines = vec![format!("{inviter} zaprasza Cię do TeamHub. Masz już tam konto: wystarczy ustawić hasło.")];

        if has_work {
            lines.push("Zadania i komentarze przeniesione tam pod Twoim nazwiskiem już są na tym koncie.".to_string());
        }

        letter(
            email,
            format!("{inviter} zaprasza Cię do TeamHub"),
            format!("Cześć, {name}!"),
            lines,
            "Ustaw hasło i wejdź",
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli nie wiesz, o co chodzi, nic nie musisz robić."),
            link,
        )
    } else {
        let mut lines = vec![format!("{inviter} invites you to TeamHub. Your account is there already: all it needs is a password.")];

        if has_work {
            lines.push("The issues and comments that were moved there under your name are already on it.".to_string());
        }

        letter(
            email,
            format!("{inviter} invites you to TeamHub"),
            format!("Hello {name},"),
            lines,
            "Set a password and come in",
            format!("The link works until {expires} (UTC), and once. If you were not expecting this, there is nothing you need to do."),
            link,
        )
    }
}

fn password_message(sender: &str, name: &str, email: &str, link: &str, expires: &str, polish: bool) -> Message {
    if polish {
        letter(
            email,
            "Ustaw nowe hasło do TeamHub".to_string(),
            format!("Cześć, {name}!"),
            vec![
                format!("{sender} wysyła Ci link do ustawienia nowego hasła do TeamHub."),
                "Po ustawieniu hasła wylogujesz się na wszystkich urządzeniach, a tokeny API przestaną działać: runnery i aplikację desktopową trzeba będzie połączyć na nowo.".to_string(),
            ],
            "Ustaw nowe hasło",
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli nikt z Twojej strony nie prosił o nowe hasło, nic nie rób: dotychczasowe dalej działa."),
            link,
        )
    } else {
        letter(
            email,
            "Set a new password for TeamHub".to_string(),
            format!("Hello {name},"),
            vec![
                format!("{sender} sends you a link to set a new password for TeamHub."),
                "Once it is set you are signed out everywhere and your API tokens stop working: runners and the desktop app will need connecting again.".to_string(),
            ],
            "Set a new password",
            format!("The link works until {expires} (UTC), and once. If you did not ask for a new password, do nothing: the one you have keeps working."),
            link,
        )
    }
}

fn letter(email: &str, subject: String, hello: String, lines: Vec<String>, button: &str, ending: String, link: &str) -> Message {
    let paragraphs: String = lines.iter().map(|line| format!("<p>{}</p>", escape(line))).collect();

    Message {
        to: email.to_string(),
        subject,
        text: format!("{hello}\n\n{}\n\n{button}:\n{link}\n\n{ending}\n", lines.join("\n\n")),
        html: format!(
            "<div style=\"font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#1f2430;max-width:520px\">\
             <p>{}</p>{paragraphs}\
             <p><a href=\"{link}\" style=\"display:inline-block;padding:10px 18px;border-radius:6px;background:#4f46e5;color:#ffffff;text-decoration:none\">{button}</a></p>\
             <p style=\"font-size:13px;color:#667085\">{}</p>\
             <p style=\"font-size:13px;color:#667085;word-break:break-all\">{link}</p></div>",
            escape(&hello),
            escape(&ending),
        ),
        headers: Vec::new(),
    }
}

/// Sends somebody an invitation. One sent before stops working once this one has gone out.
pub fn invite(app: &App, caller: &AuthUser, user_id: Id, input: &InvitationInput) -> ApiResult<Invitation> {
    app.read(|connection| {
        // A deactivated person is invited too, to come back.
        orgs::require_member(connection, caller.org, user_id)?;

        // Accepting sets the account's address and password, which are every organization's the
        // person is in, and ends what the account holds anywhere: until invitations belong to one
        // organization, only one that has the person to itself invites them.
        if orgs::belongs_elsewhere(connection, caller.org, user_id)? {
            return Err(ApiError::conflict("This person belongs to another organization too, so they cannot be invited from here"));
        }

        // Whoever reads the mailbox the link goes to signs in as the account: one that
        // administers the instance is the instance administrator's to hand out.
        if get_user(connection, user_id)?.role == Role::Admin && !caller.is_operator() {
            return Err(ApiError::forbidden("Only the administrator of this instance can do that"));
        }

        Ok(())
    })?;
    let email = clean_email(&input.email)?;

    if unreachable(&email) {
        return Err(ApiError::bad_request("No message can reach that address; type the one this person reads"));
    }

    let (person, has_work) = app.read(|connection| {
        may_be_invited(connection, user_id)?;
        keeps_address(connection, user_id, &email)?;
        taken(connection, &email, user_id)?;

        let has_work: bool = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM issue WHERE assignee_id = ?1 OR reporter_id = ?1) OR EXISTS (SELECT 1 FROM comment WHERE author_id = ?1)",
            [user_id],
            |row| row.get(0),
        )?;

        Ok((get_user(connection, user_id)?, has_work))
    })?;
    let polish = input.language == "pl";

    send(app, Some(caller.id), user_id, &email, InvitationKind::Invite, may_be_invited, |link, shown| {
        message(&caller.name, &person.name, &email, link, shown, has_work, polish)
    })
}

/// Sends somebody who can sign in a link to set a new password: what an administrator does
/// instead of typing one for them, so only whoever reads that person's mail can use it.
pub fn password_link(app: &App, caller: &AuthUser, user_id: Id, language: &str) -> ApiResult<Invitation> {
    let person = app.read(|connection| {
        orgs::require_member(connection, caller.org, user_id)?;
        may_reset(connection, user_id)?;
        get_user(connection, user_id)
    })?;

    if unreachable(&person.email) {
        return Err(ApiError::bad_request("No message can reach this person's address; they can change their password themselves"));
    }

    let polish = language == "pl";

    send(app, Some(caller.id), user_id, &person.email, InvitationKind::Password, may_reset, |link, shown| {
        password_message(&caller.name, &person.name, &person.email, link, shown, polish)
    })
}

/// A link to set a new password for the account with this address, made without sending any
/// mail: for whoever runs the server, when it cannot send mail or nobody can sign in.
pub fn password_link_for_operator(app: &App, email: &str) -> ApiResult<String> {
    let (user_id, stored): (Id, String) = app
        .read(|connection| {
            query_one(connection, "SELECT id, email FROM user WHERE email = ?1", [email.trim()], |row| Ok((row.get(0)?, row.get(1)?)))
        })?
        .ok_or_else(|| ApiError::not_found("User"))?;
    let (token, link, invitation) = new_link(app, &stored, InvitationKind::Password)?;

    app.db.write(|tx| store(tx, None, user_id, &token, &invitation))?;

    Ok(link)
}

fn new_link(app: &App, email: &str, kind: InvitationKind) -> ApiResult<(String, String, Invitation)> {
    let token = auth::random_token()?;
    let now = Utc::now();
    let expires = now + Duration::days(DAYS);
    // After the `#` it stays in the browser: no server and no proxy writes it to a log.
    let link = format!("{}/invite#{token}", app.config.base_url.trim_end_matches('/'));
    let invitation = Invitation {
        kind,
        email: email.to_string(),
        sent_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        expires_at: expires.to_rfc3339_opts(SecondsFormat::Millis, true),
    };

    Ok((token, link, invitation))
}

fn store(tx: &Connection, sender: Option<Id>, user_id: Id, token: &str, invitation: &Invitation) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO invitation (user_id, token_hash, email, invited_by, sent_at, expires_at, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (user_id) DO UPDATE SET token_hash = ?2, email = ?3, invited_by = ?4, sent_at = ?5, expires_at = ?6, kind = ?7",
        (user_id, auth::digest(token), &invitation.email, sender, &invitation.sent_at, &invitation.expires_at, invitation.kind.as_str()),
    )?;

    Ok(())
}

/// Mails the link, then keeps its digest, if the account may still have one. The mail goes first
/// and outside any transaction: a slow mail service must not hold the database.
fn send(
    app: &App,
    sender: Option<Id>,
    user_id: Id,
    email: &str,
    kind: InvitationKind,
    still_allowed: fn(&Connection, Id) -> ApiResult<()>,
    write: impl FnOnce(&str, &str) -> Message,
) -> ApiResult<Invitation> {
    let (token, link, invitation) = new_link(app, email, kind)?;
    let shown = invitation.expires_at.get(..16).unwrap_or(&invitation.expires_at).replace('T', " ");

    mail::send(app, &write(&link, &shown))?;

    app.db.write(|tx| {
        still_allowed(tx, user_id)?;
        store(tx, sender, user_id, &token, &invitation)
    })?;

    Ok(invitation)
}

fn find(connection: &Connection, token: &str) -> ApiResult<(Id, String, String, InvitationKind)> {
    query_one(
        connection,
        "SELECT i.user_id, i.email, u.name, i.kind FROM invitation i JOIN user u ON u.id = i.user_id WHERE i.token_hash = ?1 AND i.expires_at > ?2",
        (auth::digest(token.trim()), now_iso()),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, kind_of(row.get(3)?))),
    )?
    .ok_or_else(no_invitation)
}

fn no_invitation() -> ApiError {
    ApiError::new(axum::http::StatusCode::NOT_FOUND, "no_invitation", "This invitation does not work any more; ask for a new one")
}

/// Whom an invitation is for, for whoever opened its link.
pub fn offer(connection: &Connection, token: &str) -> ApiResult<InvitationOffer> {
    find(connection, token).map(|(_, email, name, kind)| InvitationOffer { kind, name, email })
}

/// Sets the password, lets the account in and signs it in.
pub fn accept(tx: &Connection, token: &str, password: &str) -> ApiResult<(Id, Session)> {
    let (user_id, email, _, kind) = find(tx, token)?;
    taken(tx, &email, user_id)?;
    // Checked again here, not only when the link was sent: the address may have changed while it
    // was on its way, and a link made before the rule existed must not get round it.
    keeps_address(tx, user_id, &email).map_err(|_| no_invitation())?;

    tx.execute("UPDATE user SET email = ?1, password_hash = ?2, active = 1 WHERE id = ?3", (&email, auth::hash_password(password)?, user_id))?;

    // Somebody switched off comes back as an active member of the organization that invited them.
    // Only an organization that has the person to itself invites them (`invite`), so that is every
    // membership they have. A link to set a new password changes no membership.
    if kind == InvitationKind::Invite {
        tx.execute("UPDATE org_member SET active = 1 WHERE user_id = ?1", [user_id])?;
    }
    // What an account had before it was switched off does not come back with it, nor does what
    // a session somebody else held could still collect: an app it said yes to.
    tx.execute("DELETE FROM session WHERE user_id = ?1", [user_id])?;
    tx.execute("DELETE FROM api_token WHERE user_id = ?1", [user_id])?;
    tx.execute("DELETE FROM desktop_pairing WHERE user_id = ?1", [user_id])?;
    forget(tx, user_id)?;

    Ok((user_id, auth::create_session(tx, user_id)?))
}
