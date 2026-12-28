//! Messages to people: the settings, sending, and why mail stands still. What carries them is
//! Resend (`resend`) or an SMTP server (`smtp`), as the instance's administrator chose.

mod resend;
mod smtp;

use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant};

use hub_core::text::truncate;
use hub_core::{MailSettings, MailSuppression, MailTransport, MailTrouble, MailTroubleCause, SmtpSettings};
use regex::{NoExpand, Regex};
use rusqlite::Connection;
use serde::Deserialize;

use crate::app::{get_setting, set_setting, App};
use crate::db::{now_iso, query_all, query_one};
use crate::auth;
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_secret, secret_hint, set_secret};

pub(crate) use resend::tag;
pub use resend::{record_event, webhook_signed};
use resend::{webhook_key, KEY_SECRET, WEBHOOK_SECRET};
use smtp::{SmtpPatch, PASSWORD_SECRET};

const FROM_SETTING: &str = "mail.from";
/// What carries mail (`MailTransport`); Resend until something else is chosen.
const TRANSPORT_SETTING: &str = "mail.transport";
/// Why mail stands still (`MailTrouble`), while it does.
const TROUBLE_SETTING: &str = "mail.trouble";
/// A pause this long is trouble; a shorter one is Resend setting the pace.
const LONG_PAUSE: Duration = Duration::from_secs(60);
/// `send` tries again only when the first try failed sooner: somebody may wait for the answer.
const SOON: Duration = Duration::from_secs(20);
/// The most characters kept of what was said about mail that stands still.
const LONGEST_SAID: usize = 300;
/// The at sign as an answer may write it: as it is, in a link, in HTML, in JSON.
const AT_SIGNS: [&str; 7] = ["@", "%40", "%2540", "&#64;", "&#x40;", "&commat;", "\\u0040"];
/// What stands in quotes before an at sign, spaces and all: `"anna nowak"@example.com`, and the name
/// of `"Anna Nowak" <anna@example.com>`.
static QUOTED_BEFORE_AT: LazyLock<Regex> = LazyLock::new(|| {
    let at_signs = AT_SIGNS.map(regex::escape).join("|");

    Regex::new(&format!(r#"(?i)"(?:[^"\\]|\\.)*"(?:\s*<[^\s<>"]*)?(?:{at_signs})"#)).expect("a pattern of our own")
});

pub struct Message {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
    /// Extra headers, such as `List-Unsubscribe`.
    pub headers: Vec<(String, String)>,
}

/// The header that says where a reply goes, when not to the address the mail comes from.
pub const REPLY_TO: &str = "Reply-To";

impl Message {
    /// The same mail, a reply to which reaches `contact` when that is a mailbox: a header takes ASCII
    /// alone, and nobody replies to a page.
    pub(crate) fn answered_by(mut self, contact: Option<&str>) -> Self {
        if let Some(mailbox) = contact.filter(|contact| contact.is_ascii() && !contact.starts_with("https://")) {
            self.headers.push((REPLY_TO.to_string(), mailbox.to_string()));
        }

        self
    }
}

/// Why a message did not go.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Sending is not set up (Settings → E-mail).
    NotSetUp,
    /// Resend refuses the account itself: the key is wrong, revoked or restricted, the domain is
    /// not verified. Nothing goes until somebody fixes it.
    Account { said: String, cause: MailTroubleCause },
    /// The settings could not be read, or the key or the password decrypted here.
    Broken { said: String },
    /// Too many messages for now: nothing should be sent before `wait` is over.
    Slow { wait: Duration, said: String },
    /// The SMTP server took no message at all: it could not be reached, did not encrypt the
    /// connection, or refused the sign-in or the sender. The next one would meet the same, so
    /// nothing should be sent before `wait` is over.
    Server { said: String, cause: MailTroubleCause, wait: Duration },
    /// The SMTP server took the sender, and then not this message, for a reason that holds for others
    /// too. They are sent all the same, and this one is tried again later. `lost`: it was handed over
    /// and no answer came, so it may have arrived.
    NotTaken { said: String, cause: MailTroubleCause, lost: bool },
    /// This message did not go. `again`: the network or whatever carries mail failed, so trying later
    /// may work. `trouble`: what is wrong for other messages too; none when only this one was refused.
    Failed { said: String, again: bool, trouble: Option<MailTroubleCause> },
}

impl Refusal {
    pub(crate) fn into_error(self) -> ApiError {
        match self {
            Self::NotSetUp => ApiError::conflict("Sending e-mail is not set up; an administrator can do that in Settings → E-mail"),
            Self::Broken { said } => ApiError::internal(said),
            // What the server said is about the instance, and for its administrator (`send_test`).
            Self::Server { .. } | Self::NotTaken { .. } => ApiError::upstream(
                "The mail server of this instance did not take the message; its administrator sees why in Settings → E-mail",
            ),
            Self::Account { said, .. } | Self::Slow { said, .. } | Self::Failed { said, .. } => ApiError::upstream(said),
        }
    }

    /// Whether mail stands still, and why: whether the next message, to anybody, would meet the
    /// same.
    ///
    /// - The account is refused, or the key cannot be read here: until somebody changes something.
    /// - A pause of a minute or more: a used up quota. One of seconds is only the pace.
    /// - No answer, a server that fails, an address where nobody answers as Resend does.
    /// - The SMTP server takes nothing, or says of one message what holds for others too: that it
    ///   does not take the sender, passes no mail on, or is broken.
    ///
    /// A message refused for what is in it, such as an address that cannot exist, is not: the
    /// others go. Nor is sending that was never set up, which the settings say themselves.
    fn trouble(&self) -> Option<(MailTroubleCause, &str)> {
        match self {
            Self::NotSetUp => None,
            Self::Account { said, cause } | Self::Server { said, cause, .. } | Self::NotTaken { said, cause, .. } => Some((*cause, said)),
            Self::Broken { said } => Some((MailTroubleCause::Key, said)),
            Self::Slow { wait, said } => (*wait >= LONG_PAUSE).then_some((MailTroubleCause::Other, said)),
            Self::Failed { said, trouble, .. } => trouble.map(|cause| (cause, said.as_str())),
        }
    }
}

fn transport(connection: &Connection) -> ApiResult<MailTransport> {
    Ok(get_setting(connection, TRANSPORT_SETTING)?.unwrap_or_default())
}

/// Whether there is a sender, and a key or a server to send with, read without decrypting the key
/// or the password.
pub fn ready(connection: &Connection) -> ApiResult<bool> {
    let carried = match transport(connection)? {
        MailTransport::Resend => secret_hint(connection, KEY_SECRET)?.is_some(),
        MailTransport::Smtp => smtp::ready(connection)?,
    };

    Ok(carried && !get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default().is_empty())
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
    let password_stored = secret_hint(connection, PASSWORD_SECRET)?.is_some();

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
        transport: transport(connection)?,
        smtp: smtp::server(connection)?.map(|server| SmtpSettings {
            host: server.host,
            port: server.port,
            security: server.security,
            username: server.username,
            password_stored,
        }),
    })
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MailPatch {
    /// An empty one forgets the key.
    pub api_key: Option<String>,
    pub from: Option<String>,
    /// The signing secret of Resend's webhook (`whsec_…`); an empty one forgets it.
    pub webhook_secret: Option<String>,
    /// What carries mail from now on. The settings of the other one stay.
    pub transport: Option<MailTransport>,
    pub smtp: Option<SmtpPatch>,
}

pub fn save_settings(app: &App, patch: &MailPatch) -> ApiResult<MailSettings> {
    // Before the transaction: it may wait for the server's name to be looked up.
    let server = patch.smtp.as_ref().map(|smtp| smtp::checked(app, &smtp.server)).transpose()?;

    app.db.write(|tx| store_settings(app, tx, patch, server.as_ref()))
}

/// Stores `patch`, whose SMTP server is `server` once it was checked.
fn store_settings(app: &App, connection: &Connection, patch: &MailPatch, server: Option<&smtp::Server>) -> ApiResult<MailSettings> {
    let before = transport(connection)?;
    let transport = patch.transport.unwrap_or(before);
    let mut renewed = transport != before || (transport == MailTransport::Resend && patch.api_key.is_some());

    if transport != before {
        set_setting(connection, TRANSPORT_SETTING, &transport)?;
    }

    if let (Some(server), Some(smtp)) = (server, &patch.smtp) {
        renewed |= smtp::save(app, connection, server, smtp.password.as_deref())? && transport == MailTransport::Smtp;
    }

    if let Some(from) = patch.from.as_deref().map(str::trim) {
        if !from.is_empty() && (super::users::clean_email(sender_parts(from).1).is_err() || from.chars().any(char::is_control)) {
            return Err(ApiError::bad_request("The sender has to be an address, or a name with an address: TeamHub <hello@example.com>"));
        }

        renewed |= get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default() != from;
        set_setting(connection, FROM_SETTING, &from)?;
    }

    // What stood in the way of the old key, server or sender says nothing about the new one.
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

/// Sends a message and returns once Resend or the SMTP server has taken it. Never inside a
/// transaction: it can take as long as the network does, and it writes down whether mail stands
/// still.
pub fn send(app: &App, message: &Message) -> ApiResult<()> {
    try_twice(app, message).map_err(|refusal| logged(refusal.into_error(), message))
}

/// `error` about `message`, which the log shows without addresses: an answer may name the recipient.
fn logged(error: ApiError, message: &Message) -> ApiError {
    let text = presentable(&error.message, message);

    error.logged_as(text)
}

/// Sends a message, once more after a second when that may help.
fn try_twice(app: &App, message: &Message) -> Result<(), Refusal> {
    // Asked again after a lost answer, Resend does not send a second message.
    let once = auth::random_token().map_err(|error| Refusal::Broken { said: error.message })?;
    let began = Instant::now();
    let mut sent = attempt(app, message, &once, Duration::ZERO);
    let may_pass = match &sent {
        Err(Refusal::Slow { .. } | Refusal::NotTaken { .. } | Refusal::Failed { again: true, .. }) => true,
        Err(Refusal::Server { wait, .. }) => *wait <= smtp::MAY_PASS,
        _ => false,
    };

    if may_pass && began.elapsed() < SOON {
        thread::sleep(Duration::from_secs(1));
        sent = attempt(app, message, &once, Duration::ZERO);
    }

    note_trouble(app, message, &sent);

    sent
}

/// One try to send a message, for the queue, which tries again by itself. The same idempotency
/// key within a day does not have Resend send the message twice; an SMTP server keeps no such key
/// (`smtp::deliver`). Never inside a transaction, as `send`.
pub fn deliver(app: &App, message: &Message, idempotency_key: &str) -> Result<(), Refusal> {
    let sent = attempt(app, message, idempotency_key, smtp::QUEUE_WAITS);
    note_trouble(app, message, &sent);

    sent
}

/// `longer`: how much longer than usual an SMTP server may take to say what became of the message.
fn attempt(app: &App, message: &Message, idempotency_key: &str, longer: Duration) -> Result<(), Refusal> {
    match app.read(transport).map_err(|error| Refusal::Broken { said: error.message })? {
        MailTransport::Resend => resend::deliver(app, message, idempotency_key),
        MailTransport::Smtp => smtp::deliver(app, message, idempotency_key, longer),
    }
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
/// capitals, with percent signs, its domain in ASCII, its name in quotes). Cut last: half an
/// address would no longer be known for one.
fn presentable(said: &str, message: &Message) -> String {
    let said = if message.subject.is_empty() { said.to_string() } else { said.replace(&message.subject, "[subject]") };
    let said = QUOTED_BEFORE_AT.replace_all(&said, NoExpand("@"));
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

/// To the instance's administrator who asks, so that they see the settings work, or hear what the
/// server said.
pub fn send_test(app: &App, to: &str, language: &str) -> ApiResult<()> {
    let (subject, text) = match language {
        "pl" => ("Wiadomość próbna z TeamHub", "Wysyłanie wiadomości z TeamHub działa."),
        _ => ("A test message from TeamHub", "Sending messages from TeamHub works."),
    };

    let message = Message { to: to.to_string(), subject: subject.to_string(), text: text.to_string(), html: format!("<p>{text}</p>"), headers: Vec::new() };

    try_twice(app, &message).map_err(|refusal| {
        let error = match refusal {
            Refusal::Server { said, .. } | Refusal::NotTaken { said, .. } => ApiError::upstream(said),
            refusal => refusal.into_error(),
        };

        logged(error, &message)
    })
}
