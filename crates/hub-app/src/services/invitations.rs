//! Invitations: a message with a link, through which somebody whose account is already here
//! (an administrator added it, an import made it) sets a password and comes in. The account
//! stays the one it was, so what it wrote and did stays theirs.

use chrono::{Duration, SecondsFormat, Utc};
use hub_core::{Id, Invitation, InvitationOffer, PersonAccess};
use rusqlite::Connection;
use serde::Deserialize;

use crate::app::App;
use crate::auth::{self, AuthUser, Session};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::mail::{self, escape, Message};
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

fn may_be_invited(connection: &Connection, user_id: Id) -> ApiResult<()> {
    let has_access: Option<bool> =
        query_one(connection, "SELECT active = 1 AND password_hash IS NOT NULL FROM user WHERE id = ?1", [user_id], |row| row.get(0))?;

    match has_access {
        None => Err(ApiError::not_found("User")),
        Some(true) => Err(ApiError::conflict("This person can sign in already")),
        Some(false) => Ok(()),
    }
}

/// Who can sign in and who has an invitation, for administrators.
pub fn list_access(connection: &Connection) -> ApiResult<Vec<PersonAccess>> {
    query_all(
        connection,
        "SELECT u.id, u.password_hash IS NOT NULL, i.email, i.sent_at, i.expires_at FROM user u LEFT JOIN invitation i ON i.user_id = u.id ORDER BY u.id",
        [],
        |row| {
            let email: Option<String> = row.get(2)?;

            Ok(PersonAccess {
                user_id: row.get(0)?,
                has_password: row.get(1)?,
                invitation: match email {
                    Some(email) => Some(Invitation { email, sent_at: row.get(3)?, expires_at: row.get(4)? }),
                    None => None,
                },
            })
        },
    )
}

pub fn forget(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM invitation WHERE user_id = ?1", [user_id])?;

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
    let (subject, hello, lines, button, ending) = if polish {
        let mut lines = vec![format!("{inviter} zaprasza Cię do TeamHub. Masz już tam konto: wystarczy ustawić hasło.")];

        if has_work {
            lines.push("Zadania i komentarze przeniesione tam pod Twoim nazwiskiem już są na tym koncie.".to_string());
        }

        (
            format!("{inviter} zaprasza Cię do TeamHub"),
            format!("Cześć, {name}!"),
            lines,
            "Ustaw hasło i wejdź",
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli nie wiesz, o co chodzi, nic nie musisz robić."),
        )
    } else {
        let mut lines = vec![format!("{inviter} invites you to TeamHub. Your account is there already: all it needs is a password.")];

        if has_work {
            lines.push("The issues and comments that were moved there under your name are already on it.".to_string());
        }

        (
            format!("{inviter} invites you to TeamHub"),
            format!("Hello {name},"),
            lines,
            "Set a password and come in",
            format!("The link works until {expires} (UTC), and once. If you were not expecting this, there is nothing you need to do."),
        )
    };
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
    }
}

/// Sends somebody an invitation. One sent before stops working once this one has gone out.
pub fn invite(app: &App, caller: &AuthUser, user_id: Id, input: &InvitationInput) -> ApiResult<Invitation> {
    let email = clean_email(&input.email)?;

    if unreachable(&email) {
        return Err(ApiError::bad_request("No message can reach that address; type the one this person reads"));
    }

    let (person, has_work) = app.read(|connection| {
        may_be_invited(connection, user_id)?;
        taken(connection, &email, user_id)?;

        let has_work: bool = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM issue WHERE assignee_id = ?1 OR reporter_id = ?1) OR EXISTS (SELECT 1 FROM comment WHERE author_id = ?1)",
            [user_id],
            |row| row.get(0),
        )?;

        Ok((get_user(connection, user_id)?, has_work))
    })?;
    let token = auth::random_token()?;
    let now = Utc::now();
    let expires = now + Duration::days(DAYS);
    // After the `#` it stays in the browser: no server and no proxy writes it to a log.
    let link = format!("{}/invite#{token}", app.config.base_url.trim_end_matches('/'));
    let shown = expires.format("%Y-%m-%d %H:%M").to_string();

    mail::send(app, &message(&caller.name, &person.name, &email, &link, &shown, has_work, input.language == "pl"))?;

    let invitation = Invitation {
        email,
        sent_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        expires_at: expires.to_rfc3339_opts(SecondsFormat::Millis, true),
    };

    app.db.write(|tx| {
        may_be_invited(tx, user_id)?;
        tx.execute(
            "INSERT INTO invitation (user_id, token_hash, email, invited_by, sent_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (user_id) DO UPDATE SET token_hash = ?2, email = ?3, invited_by = ?4, sent_at = ?5, expires_at = ?6",
            (user_id, auth::digest(&token), &invitation.email, caller.id, &invitation.sent_at, &invitation.expires_at),
        )?;

        Ok(())
    })?;

    Ok(invitation)
}

fn find(connection: &Connection, token: &str) -> ApiResult<(Id, String, String)> {
    query_one(
        connection,
        "SELECT i.user_id, i.email, u.name FROM invitation i JOIN user u ON u.id = i.user_id WHERE i.token_hash = ?1 AND i.expires_at > ?2",
        (auth::digest(token.trim()), now_iso()),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?
    .ok_or_else(|| ApiError::new(axum::http::StatusCode::NOT_FOUND, "no_invitation", "This invitation does not work any more; ask for a new one"))
}

/// Whom an invitation is for, for whoever opened its link.
pub fn offer(connection: &Connection, token: &str) -> ApiResult<InvitationOffer> {
    find(connection, token).map(|(_, email, name)| InvitationOffer { name, email })
}

/// Sets the password, lets the account in and signs it in.
pub fn accept(tx: &Connection, token: &str, password: &str) -> ApiResult<(Id, Session)> {
    let (user_id, email, _) = find(tx, token)?;
    taken(tx, &email, user_id)?;

    tx.execute("UPDATE user SET email = ?1, password_hash = ?2, active = 1 WHERE id = ?3", (&email, auth::hash_password(password)?, user_id))?;
    // What an account had before it was switched off does not come back with it.
    tx.execute("DELETE FROM session WHERE user_id = ?1", [user_id])?;
    tx.execute("DELETE FROM api_token WHERE user_id = ?1", [user_id])?;
    forget(tx, user_id)?;

    Ok((user_id, auth::create_session(tx, user_id)?))
}
