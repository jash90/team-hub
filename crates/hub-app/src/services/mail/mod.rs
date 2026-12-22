//! Messages to people: the settings, sending, and why mail stands still. What carries them is
//! Resend (`resend`).

mod resend;

use std::thread;
use std::time::Duration;

use hub_core::text::truncate;
use hub_core::{MailSettings, MailSuppression, MailTrouble, MailTroubleCause};
use rusqlite::Connection;
use serde::Deserialize;

use crate::app::{get_setting, set_setting, App};
use crate::db::{now_iso, query_all, query_one};
use crate::auth;
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_secret, secret_hint, set_secret};

pub use resend::{record_event, webhook_signed};
use resend::{webhook_key, KEY_SECRET, WEBHOOK_SECRET};

const FROM_SETTING: &str = "mail.from";
/// Why mail stands still (`MailTrouble`), while it does.
const TROUBLE_SETTING: &str = "mail.trouble";
/// A pause this long is trouble; a shorter one is Resend setting the pace.
const LONG_PAUSE: Duration = Duration::from_secs(60);
/// The most characters kept of what was said about mail that stands still.
const LONGEST_SAID: usize = 300;
/// The at sign as an answer may write it: as it is, in a link, in HTML, in JSON.
const AT_SIGNS: [&str; 7] = ["@", "%40", "%2540", "&#64;", "&#x40;", "&commat;", "\\u0040"];

pub struct Message {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
    /// Extra headers, such as `List-Unsubscribe`.
    pub headers: Vec<(String, String)>,
}

/// Why Resend did not take a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Sending is not set up (Settings → E-mail).
    NotSetUp,
    /// Resend refuses the account itself: the key is wrong, revoked or restricted, the domain is
    /// not verified. Nothing goes until somebody fixes it.
    Account { said: String, cause: MailTroubleCause },
    /// The settings could not be read or the key decrypted here.
    Broken { said: String },
    /// Too many messages for now: nothing should be sent before `wait` is over.
    Slow { wait: Duration, said: String },
    /// This message did not go. `again`: the network or Resend failed, so trying later may work.
    /// `trouble`: what is wrong for any other message too; none when only this one was refused.
    Failed { said: String, again: bool, trouble: Option<MailTroubleCause> },
}

impl Refusal {
    fn into_error(self) -> ApiError {
        match self {
            Self::NotSetUp => ApiError::conflict("Sending e-mail is not set up; an administrator can do that in Settings → E-mail"),
            Self::Broken { said } => ApiError::internal(said),
            Self::Account { said, .. } | Self::Slow { said, .. } | Self::Failed { said, .. } => ApiError::upstream(said),
        }
    }

    /// Whether mail stands still, and why: whether the next message, to anybody, would meet the
    /// same.
    ///
    /// - The account is refused, or the key cannot be read here: until somebody changes something.
    /// - A pause of a minute or more: a used up quota. One of seconds is only the pace.
    /// - No answer, a server that fails, an address where nobody answers as Resend does.
    ///
    /// A message refused for what is in it, such as an address that cannot exist, is not: the
    /// others go. Nor is sending that was never set up, which the settings say themselves.
    fn trouble(&self) -> Option<(MailTroubleCause, &str)> {
        match self {
            Self::NotSetUp => None,
            Self::Account { said, cause } => Some((*cause, said)),
            Self::Broken { said } => Some((MailTroubleCause::Key, said)),
            Self::Slow { wait, said } => (*wait >= LONG_PAUSE).then_some((MailTroubleCause::Other, said)),
            Self::Failed { said, trouble, .. } => trouble.map(|cause| (cause, said.as_str())),
        }
    }
}

/// Whether there is a key and a sender to send with, read without decrypting the key.
pub fn ready(connection: &Connection) -> ApiResult<bool> {
    Ok(secret_hint(connection, KEY_SECRET)?.is_some() && !get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default().is_empty())
}

/// The two parts of a sender, its name when it has one and its address (`TeamHub <hello@example.com>`).
fn sender_parts(from: &str) -> (Option<&str>, &str) {
    match from.rsplit_once('<') {
        Some((name, rest)) => (Some(name.trim().trim_matches('"').trim()).filter(|name| !name.is_empty()), rest.trim_end_matches('>')),
        None => (None, from),
    }
}

/// The sender's own name, as `mail.from` gives it (`TeamHub <hello@example.com>` → `TeamHub`).
pub fn sender_name(connection: &Connection) -> ApiResult<Option<String>> {
    let from = get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default();

    Ok(sender_parts(&from).0.map(str::to_string))
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn settings(app: &App, connection: &Connection) -> ApiResult<MailSettings> {
    let base_url = app.config.base_url.trim_end_matches('/').to_string();

    Ok(MailSettings {
        ready: ready(connection)?,
        key_hint: secret_hint(connection, KEY_SECRET)?,
        from: get_setting(connection, FROM_SETTING)?.unwrap_or_default(),
        webhook_hint: secret_hint(connection, WEBHOOK_SECRET)?,
        webhook_url: format!("{base_url}/api/mail/resend"),
        suppressed: query_all(connection, "SELECT email, reason, detail, at FROM mail_suppression ORDER BY at DESC, email", [], |row| {
            Ok(MailSuppression { email: row.get(0)?, reason: row.get(1)?, detail: row.get(2)?, at: row.get(3)? })
        })?,
        base_url,
        trouble: get_setting(connection, TROUBLE_SETTING)?,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MailPatch {
    /// An empty one forgets the key.
    pub api_key: Option<String>,
    pub from: Option<String>,
    /// The signing secret of Resend's webhook (`whsec_…`); an empty one forgets it.
    pub webhook_secret: Option<String>,
}

pub fn save_settings(app: &App, connection: &Connection, patch: &MailPatch) -> ApiResult<MailSettings> {
    let mut renewed = patch.api_key.is_some();

    if let Some(from) = patch.from.as_deref().map(str::trim) {
        if !from.is_empty() && (super::users::clean_email(sender_parts(from).1).is_err() || from.chars().any(char::is_control)) {
            return Err(ApiError::bad_request("The sender has to be an address, or a name with an address: TeamHub <hello@example.com>"));
        }

        renewed |= get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default() != from;
        set_setting(connection, FROM_SETTING, &from)?;
    }

    // What stood in the way of the old key or sender says nothing about the new one.
    if renewed {
        clear_trouble(connection)?;
    }

    match patch.api_key.as_deref().map(str::trim) {
        Some("") => clear_secret(connection, KEY_SECRET)?,
        Some(key) => set_secret(connection, &app.config.secret_key, KEY_SECRET, key)?,
        None => {}
    }

    match patch.webhook_secret.as_deref().map(str::trim) {
        Some("") => clear_secret(connection, WEBHOOK_SECRET)?,
        Some(secret) if webhook_key(secret).is_none() => {
            return Err(ApiError::bad_request("That is not a webhook signing secret: Resend shows one starting with whsec_"));
        }
        Some(secret) => set_secret(connection, &app.config.secret_key, WEBHOOK_SECRET, secret)?,
        None => {}
    }

    settings(app, connection)
}

/// Sends a message and returns once Resend has taken it. Never inside a transaction: it can
/// take as long as the network does, and it writes down whether mail stands still.
pub fn send(app: &App, message: &Message) -> ApiResult<()> {
    // Asked again after a lost answer, Resend does not send a second message.
    let once = auth::random_token()?;
    let mut sent = resend::deliver(app, message, &once);

    if matches!(sent, Err(Refusal::Slow { .. } | Refusal::Failed { again: true, .. })) {
        thread::sleep(Duration::from_secs(1));
        sent = resend::deliver(app, message, &once);
    }

    note_trouble(app, message, &sent);

    sent.map_err(Refusal::into_error)
}

/// One try to send a message, for the queue, which tries again by itself. The same idempotency
/// key within a day does not send the message twice. Never inside a transaction, as `send`.
pub fn deliver(app: &App, message: &Message, idempotency_key: &str) -> Result<(), Refusal> {
    let sent = resend::deliver(app, message, idempotency_key);
    note_trouble(app, message, &sent);

    sent
}

// ---------- why mail stands still ----------

/// Keeps for the instance's administrator why mail stands still, when that is what refused
/// `message`, and forgets it once a message got through. Every mail comes this way, the queue's
/// and the others': the queue alone would say nothing on an instance with nothing in it yet.
/// A failure here is only logged: whoever sends hears what became of the message, not of this.
fn note_trouble(app: &App, message: &Message, sent: &Result<(), Refusal>) {
    let noted = match sent.as_ref().map_err(Refusal::trouble) {
        // Read first, so that mail that goes out as it should never waits for the writing connection.
        Ok(()) => match app.read(|connection| get_setting::<MailTrouble>(connection, TROUBLE_SETTING)) {
            Ok(Some(_)) => app.db.write(|tx| clear_trouble(tx)),
            read => read.map(|_| ()),
        },
        Err(Some((cause, said))) => {
            let said = presentable(said, message);

            app.db.write(|tx| {
                let before = get_setting::<MailTrouble>(tx, TROUBLE_SETTING)?;

                if before.as_ref().is_none_or(|before| before.said != said) {
                    tracing::warn!("mail stands still: {said}");
                }

                set_setting(tx, TROUBLE_SETTING, &MailTrouble { cause, said, since: before.map_or_else(now_iso, |before| before.since) })
            })
        }
        Err(None) => Ok(()),
    };

    if let Err(error) = noted {
        tracing::warn!("could not note whether mail stands still: {}", error.message);
    }
}

fn clear_trouble(connection: &Connection) -> ApiResult<()> {
    connection.execute("DELETE FROM setting WHERE key = ?1", [TROUBLE_SETTING])?;

    Ok(())
}

/// What was said about `message`, fit for the administrator, who sees nothing of what
/// organizations write and to whom: without the message's subject and without addresses. Every
/// address goes, not only the recipient's, since an answer may write that one in many ways (in
/// capitals, with percent signs, its domain in ASCII). Cut last: half an address would no longer
/// be known for one.
fn presentable(said: &str, message: &Message) -> String {
    let said = if message.subject.is_empty() { said.to_string() } else { said.replace(&message.subject, "[subject]") };
    let words: Vec<&str> = said
        .split_whitespace()
        .map(|word| {
            let lower = word.to_lowercase();

            if AT_SIGNS.iter().any(|at| lower.contains(at)) { "[address]" } else { word }
        })
        .collect();

    truncate(&words.join(" "), LONGEST_SAID)
}

// ---------- addresses that get no notification mail ----------

/// Whether notification mail to `email` is stopped.
pub fn suppressed(connection: &Connection, email: &str) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT 1 FROM mail_suppression WHERE email = ?1", [email], |_| Ok(()))?.is_some())
}

/// Lets notification mail go to `email` again, once its owner has fixed the mailbox.
pub fn lift_suppression(connection: &Connection, email: &str) -> ApiResult<()> {
    connection.execute("DELETE FROM mail_suppression WHERE email = ?1", [email])?;

    Ok(())
}

/// To whoever asks, so that they see the settings work.
pub fn send_test(app: &App, to: &str, language: &str) -> ApiResult<()> {
    let (subject, text) = match language {
        "pl" => ("Wiadomość próbna z TeamHub", "Wysyłanie wiadomości z TeamHub działa."),
        _ => ("A test message from TeamHub", "Sending messages from TeamHub works."),
    };

    send(
        app,
        &Message { to: to.to_string(), subject: subject.to_string(), text: text.to_string(), html: format!("<p>{text}</p>"), headers: Vec::new() },
    )
}
