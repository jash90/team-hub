//! A message of the instance's administrator, in Polish and English, to every account or to the owners
//! of organizations (TEAM-200): new terms, lower limits, the end of a contract.
//!
//! It goes through the queue every mail goes through (`outbox`), one row of `mail_outbox` for each
//! account, all made in the transaction that stores the message. So it goes on after a restart, and to
//! nobody twice: a message has one row for an account, and the key the page made for it makes one
//! message. Whoever registers later is not told.
//!
//! Those rows are also the record of whom it went to and when, since the periods in the terms run from
//! that day. They are forgotten after a month as others are (`outbox`), or go with the account. The
//! administrator, who has no list of accounts (`accounts`), sees only how many went, wait and did not
//! arrive.
//!
//! It concerns the contract, so it goes to whoever has one and can be told, whatever mail they switched
//! off: an account that is not deleted, has a password and an address mail can reach, a suspended one
//! too. An address that was never confirmed gets it: such an account can sign in (`users::login`).
//!
//! "Sent" is handed to the mail server. That it came back later only Resend tells, by its webhook
//! (`came_back`).

use hub_core::{Id, InstanceMessage, MessageAudience, MessageLetter, MessagePreview};
use rusqlite::Connection;
use serde::Deserialize;

use crate::app::{App, Tx};
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::mail::{self, Message, Refusal};
use crate::services::membership::CLAIMED;
use crate::services::{invitations, outbox};

const KIND: &str = "instance_message";
const LONGEST_SUBJECT: usize = 200;
/// The complete terms of teamhub.pl fit more than twice: they are 21,449 characters in English.
const LONGEST_BODY: usize = 50_000;
const LONGEST_KEY: usize = 100;

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceMessageInput {
    /// Made by the page when the form opens and sent with every try: one key makes one message.
    pub key: String,
    pub audience: MessageAudience,
    /// Whose owners get it, for `MessageAudience::Organization`.
    #[serde(default)]
    #[ts(optional)]
    pub org_id: Option<Id>,
    pub subject_pl: String,
    pub body_pl: String,
    pub subject_en: String,
    pub body_en: String,
}

/// The message as it is kept and sent: each subject on one line, each text without the space around it.
fn clean(input: InstanceMessageInput) -> ApiResult<InstanceMessageInput> {
    let subject = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let body = |text: &str| text.replace("\r\n", "\n").trim().to_string();
    let fits = |text: &str, longest: usize| !text.is_empty() && text.chars().count() <= longest;
    let org_id = match input.audience {
        MessageAudience::Organization => Some(input.org_id.ok_or_else(|| ApiError::bad_request("Choose the organization whose owners get the message"))?),
        MessageAudience::Accounts | MessageAudience::Owners => None,
    };
    let message = InstanceMessageInput {
        org_id,
        subject_pl: subject(&input.subject_pl),
        body_pl: body(&input.body_pl),
        subject_en: subject(&input.subject_en),
        body_en: body(&input.body_en),
        ..input
    };

    if !fits(&message.subject_pl, LONGEST_SUBJECT) || !fits(&message.subject_en, LONGEST_SUBJECT) {
        return Err(ApiError::bad_request("A message needs a subject of 1 to 200 characters in both languages"));
    }

    if !fits(&message.body_pl, LONGEST_BODY) || !fits(&message.body_en, LONGEST_BODY) {
        return Err(ApiError::bad_request("A message needs a text of 1 to 50,000 characters in both languages"));
    }

    Ok(message)
}

/// The accounts `message` goes to, each once, with their addresses. An error when it cannot go at all.
fn recipients(connection: &Connection, message: &InstanceMessageInput) -> ApiResult<Vec<(Id, String)>> {
    if !mail::ready(connection)? {
        return Err(Refusal::NotSetUp.into_error());
    }

    if let Some(org_id) = message.org_id {
        query_one(connection, "SELECT 1 FROM organization WHERE id = ?1", [org_id], |row| row.get::<_, i64>(0))?
            .ok_or_else(|| ApiError::not_found("Organization"))?;
    }

    // The owners that the list of organizations names (`suspension::organizations`).
    let mut found: Vec<(Id, String)> = query_all(
        connection,
        &format!(
            "SELECT u.id, u.email FROM user u
             WHERE u.deleted_at IS NULL AND {CLAIMED}
               AND (?1 OR EXISTS (SELECT 1 FROM org_member m WHERE m.user_id = u.id AND m.role = 'owner' AND m.active = 1 AND (?2 IS NULL OR m.org_id = ?2)))
             ORDER BY u.id"
        ),
        (message.audience == MessageAudience::Accounts, message.org_id),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    found.retain(|(_, email)| !invitations::unreachable(email));

    if found.is_empty() {
        return Err(ApiError::conflict("Nobody would get this message"));
    }

    Ok(found)
}

/// What sending `input` would do: how many accounts get it, and the letter in each language.
pub fn preview(app: &App, connection: &Connection, input: InstanceMessageInput) -> ApiResult<MessagePreview> {
    let message = clean(input)?;
    let recipients = recipients(connection, &message)?.len() as i64;
    let letters = [("pl", &message.subject_pl, &message.body_pl), ("en", &message.subject_en, &message.body_en)]
        .into_iter()
        .map(|(language, subject, body)| {
            let mail = compose(app, message.audience, language, "", subject.clone(), body);

            MessageLetter { language: language.to_string(), subject: mail.subject, html: mail.html }
        })
        .collect();

    Ok(MessagePreview { recipients, letters })
}

/// Stores a message and queues it for everybody it goes to. Asked again under the same key, it answers
/// with the message there is.
pub fn send(tx: &Tx, input: InstanceMessageInput) -> ApiResult<InstanceMessage> {
    let message = clean(input)?;

    if message.key.trim().is_empty() || message.key.len() > LONGEST_KEY {
        return Err(ApiError::bad_request("A message needs a key of 1 to 100 characters"));
    }

    let before: Option<(Id, bool)> = query_one(
        tx,
        "SELECT id, audience = ?2 AND org_id IS ?3 AND subject_pl = ?4 AND body_pl = ?5 AND subject_en = ?6 AND body_en = ?7 FROM instance_message WHERE key = ?1",
        (&message.key, message.audience.as_str(), message.org_id, &message.subject_pl, &message.body_pl, &message.subject_en, &message.body_en),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let id = match before {
        Some((id, true)) => id,
        Some((_, false)) => return Err(ApiError::conflict("This message was sent already, with other words or to others; open the form again to send another one")),
        None => queue(tx, &message)?,
    };

    messages(tx, Some(id))?.pop().ok_or_else(|| ApiError::not_found("Message"))
}

fn queue(tx: &Tx, message: &InstanceMessageInput) -> ApiResult<Id> {
    let recipients = recipients(tx, message)?;
    tx.execute(
        "INSERT INTO instance_message (key, audience, org_id, subject_pl, body_pl, subject_en, body_en, author_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        (
            &message.key,
            message.audience.as_str(),
            message.org_id,
            &message.subject_pl,
            &message.body_pl,
            &message.subject_en,
            &message.body_en,
            tx.actor.user_id,
            &tx.now,
        ),
    )?;
    let id = tx.last_insert_rowid();

    for (user_id, address) in &recipients {
        tx.execute(
            "INSERT INTO mail_outbox (user_id, message_id, address, kind, created_at, next_attempt_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            (user_id, id, address, KIND, &tx.now),
        )?;
    }

    tracing::info!("the administrator sends message {id} to {} accounts", recipients.len());

    Ok(id)
}

/// The messages sent, the last one first.
pub fn list(connection: &Connection) -> ApiResult<Vec<InstanceMessage>> {
    messages(connection, None)
}

fn messages(connection: &Connection, id: Option<Id>) -> ApiResult<Vec<InstanceMessage>> {
    query_all(
        connection,
        "SELECT m.id, m.audience, o.name, m.subject_pl, m.subject_en, m.created_at,
                (SELECT count(*) FROM mail_outbox r WHERE r.message_id = m.id AND r.sent_at IS NOT NULL AND r.bounced_at IS NULL),
                (SELECT count(*) FROM mail_outbox r WHERE r.message_id = m.id AND r.sent_at IS NULL AND r.given_up_at IS NULL AND r.bounced_at IS NULL),
                (SELECT count(*) FROM mail_outbox r WHERE r.message_id = m.id AND (r.given_up_at IS NOT NULL OR r.bounced_at IS NOT NULL))
         FROM instance_message m LEFT JOIN organization o ON o.id = m.org_id WHERE ?1 IS NULL OR m.id = ?1 ORDER BY m.id DESC",
        [id],
        |row| {
            Ok(InstanceMessage {
                id: row.get(0)?,
                audience: MessageAudience::parse(&row.get::<_, String>(1)?).unwrap_or(MessageAudience::Accounts),
                organization: row.get(2)?,
                subject_pl: row.get(3)?,
                subject_en: row.get(4)?,
                created_at: row.get(5)?,
                sent: row.get(6)?,
                waiting: row.get(7)?,
                undelivered: row.get(8)?,
            })
        },
    )
}

/// The mail of the queue's row `id`, or why it cannot go. It is addressed to the account's address of now,
/// which is written down first: the record says where the mail went.
pub(crate) fn letter(app: &App, id: Id) -> ApiResult<Result<Message, &'static str>> {
    app.db.write(|connection| {
        connection.execute("UPDATE mail_outbox SET address = (SELECT u.email FROM user u WHERE u.id = user_id) WHERE id = ?1", [id])?;

        Ok(())
    })?;
    app.read(|connection| {
        let found = query_one(
            connection,
            "SELECT r.address, u.language, m.audience, CASE u.language WHEN 'pl' THEN m.subject_pl ELSE m.subject_en END, CASE u.language WHEN 'pl' THEN m.body_pl ELSE m.body_en END
             FROM mail_outbox r JOIN user u ON u.id = r.user_id JOIN instance_message m ON m.id = r.message_id WHERE r.id = ?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?)),
        )?;
        let Some((address, language, audience, subject, body)) = found else {
            return Ok(Err("The message is gone"));
        };

        if invitations::unreachable(&address) {
            return Ok(Err("No message can reach that address"));
        }

        if mail::suppressed(connection, &address)? {
            return Ok(Err("Mail to this address bounced or was reported as spam"));
        }

        Ok(Ok(compose(app, MessageAudience::parse(&audience).unwrap_or(MessageAudience::Accounts), &language, &address, subject, &body)))
    })
}

/// The mail itself: the text as the administrator typed it, and why the person gets it. Nobody switches it
/// off, so it has no link to do that.
fn compose(app: &App, audience: MessageAudience, language: &str, address: &str, subject: String, body: &str) -> Message {
    let base = app.config.base_url.trim_end_matches('/');
    let host = base.split("://").nth(1).unwrap_or(base).split('/').next().unwrap_or(base);
    let (hello, button, ending) = if language == "pl" {
        let why = if audience == MessageAudience::Accounts { "masz tam konto" } else { "prowadzisz tam organizację" };

        (
            "Cześć!",
            "Przejdź do TeamHub",
            format!("Dostajesz tę wiadomość od administratora {host}, bo {why}. Nie zależy ona od ustawień powiadomień i nie można jej wyłączyć."),
        )
    } else {
        let why = if audience == MessageAudience::Accounts { "have an account there" } else { "own an organization there" };

        (
            "Hello,",
            "Go to TeamHub",
            format!("The administrator of {host} sends you this message because you {why}. It does not depend on your notification settings and cannot be switched off."),
        )
    };

    invitations::compose(address, subject, hello.to_string(), vec![body.to_string()], button, ending, base).answered_by(app.config.contact.as_deref())
}

/// Resend tells that the mail tagged `tag` (`mail::tag`) did not arrive after all. A mail that is no
/// message's, a row that is gone and one that is marked already stay as they are.
pub(crate) fn came_back(connection: &Connection, tag: &str, now: &str) -> ApiResult<()> {
    let Some(id) = tag.strip_prefix("team-hub-mail-").and_then(|rest| rest.split('-').next()).and_then(|id| id.parse::<Id>().ok()) else {
        return Ok(());
    };
    let queued_at: Option<String> = query_one(connection, "SELECT created_at FROM mail_outbox WHERE id = ?1 AND message_id IS NOT NULL", [id], |row| row.get(0))?;

    // SQLite gives a new row the number of a deleted one, so the time has to be the same too.
    if queued_at.is_some_and(|queued_at| mail::tag(&outbox::key(id, &queued_at)) == tag) {
        connection.execute("UPDATE mail_outbox SET bounced_at = ?1 WHERE id = ?2 AND bounced_at IS NULL", (now, id))?;
    }

    Ok(())
}
