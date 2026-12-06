//! Messages to people, sent through Resend (https://resend.com/docs/api-reference/emails/send-email).

use std::thread;
use std::time::Duration;

use axum::http::StatusCode;
use hub_core::{MailSettings, MailSuppression};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{get_setting, set_setting, App};
use crate::db::{query_all, query_one};
use crate::auth;
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_secret, get_secret, secret_hint, set_secret};

const KEY_SECRET: &str = "mail:resend";
const WEBHOOK_SECRET: &str = "mail:resend-webhook";
/// How far a webhook's timestamp may be from now, as Standard Webhooks advises.
const WEBHOOK_TOLERANCE: i64 = 5 * 60;
const FROM_SETTING: &str = "mail.from";
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long sending pauses after Resend says a quota is used up, when it does not say.
const QUOTA_WAIT: Duration = Duration::from_secs(60 * 60);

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
    /// Resend refuses the account itself: the key was revoked or restricted, the domain is no
    /// longer verified. Nothing goes until somebody fixes it.
    Account { said: String },
    /// The settings could not be read or the key decrypted here.
    Broken { said: String },
    /// Too many messages for now: nothing should be sent before `wait` is over.
    Slow { wait: Duration, said: String },
    /// This message did not go. `again`: the network or Resend failed, so trying later may work.
    Failed { said: String, again: bool },
}

impl Refusal {
    fn into_error(self) -> ApiError {
        match self {
            Self::NotSetUp => ApiError::conflict("Sending e-mail is not set up; an administrator can do that in Settings → E-mail"),
            Self::Broken { said } => ApiError::internal(said),
            Self::Account { said } => ApiError::upstream(said),
            Self::Slow { said, .. } | Self::Failed { said, .. } => ApiError::upstream(said),
        }
    }
}

/// Whether there is a key and a sender to send with, read without decrypting the key.
pub fn ready(connection: &Connection) -> ApiResult<bool> {
    Ok(secret_hint(connection, KEY_SECRET)?.is_some() && !get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default().is_empty())
}

/// The sender's own name, as `mail.from` gives it (`TeamHub <hello@example.com>` → `TeamHub`).
pub fn sender_name(connection: &Connection) -> ApiResult<Option<String>> {
    let from = get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default();

    Ok(from.rsplit_once('<').map(|(name, _)| name.trim().trim_matches('"').trim().to_string()).filter(|name| !name.is_empty()))
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn settings(app: &App, connection: &Connection) -> ApiResult<MailSettings> {
    let key_hint = secret_hint(connection, KEY_SECRET)?;
    let from = get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default();

    let base_url = app.config.base_url.trim_end_matches('/').to_string();

    Ok(MailSettings {
        ready: key_hint.is_some() && !from.is_empty(),
        key_hint,
        from,
        webhook_hint: secret_hint(connection, WEBHOOK_SECRET)?,
        webhook_url: format!("{base_url}/api/mail/resend"),
        suppressed: query_all(connection, "SELECT email, reason, detail, at FROM mail_suppression ORDER BY at DESC, email", [], |row| {
            Ok(MailSuppression { email: row.get(0)?, reason: row.get(1)?, detail: row.get(2)?, at: row.get(3)? })
        })?,
        base_url,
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
    if let Some(from) = patch.from.as_deref().map(str::trim) {
        let address = from.rsplit_once('<').map_or(from, |(_, rest)| rest.trim_end_matches('>'));

        if !from.is_empty() && (super::users::clean_email(address).is_err() || from.chars().any(char::is_control)) {
            return Err(ApiError::bad_request("The sender has to be an address, or a name with an address: TeamHub <hello@example.com>"));
        }

        set_setting(connection, FROM_SETTING, &from)?;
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
/// take as long as the network does.
pub fn send(app: &App, message: &Message) -> ApiResult<()> {
    // Asked again after a lost answer, Resend does not send a second message.
    let once = auth::random_token()?;

    match deliver(app, message, &once) {
        Err(Refusal::Slow { .. } | Refusal::Failed { again: true, .. }) => {
            thread::sleep(Duration::from_secs(1));
            deliver(app, message, &once).map_err(Refusal::into_error)
        }
        result => result.map_err(Refusal::into_error),
    }
}

/// One request to Resend, under an idempotency key: the same key within a day does not send
/// the message twice. Never inside a transaction.
pub fn deliver(app: &App, message: &Message, idempotency_key: &str) -> Result<(), Refusal> {
    let read = app.read(|connection| {
        Ok((get_secret(connection, &app.config.secret_key, KEY_SECRET)?, get_setting::<String>(connection, FROM_SETTING)?.unwrap_or_default()))
    });
    let (key, from) = read.map_err(|error| Refusal::Broken { said: error.message })?;
    let (Some(key), false) = (key, from.is_empty()) else {
        return Err(Refusal::NotSetUp);
    };
    let url = format!("{}/emails", app.config.resend_url.trim_end_matches('/'));
    let mut config = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(TIMEOUT)).user_agent("team-hub").max_redirects(0);

    if url.starts_with("http://127.0.0.1") {
        config = config.proxy(None);
    }

    let agent = ureq::Agent::new_with_config(config.build());
    let mut body = json!({ "from": from, "to": [message.to], "subject": message.subject, "text": message.text, "html": message.html });

    if !message.headers.is_empty() {
        body["headers"] = message.headers.iter().map(|(name, value)| (name.clone(), Value::String(value.clone()))).collect();
    }

    let answer = agent.post(&url).header("Authorization", &format!("Bearer {key}")).header("Idempotency-Key", idempotency_key).send_json(&body);
    let mut answer = answer.map_err(|error| Refusal::Failed { said: format!("Could not reach Resend: {error}"), again: true })?;

    if answer.status().is_success() {
        return Ok(());
    }

    let status = answer.status();
    let retry_after = answer.headers().get("retry-after").and_then(|value| value.to_str().ok()).and_then(|value| value.trim().parse::<u64>().ok());
    let told: Value = answer.body_mut().with_config().limit(64 * 1024).read_json().unwrap_or_default();
    let said = match told["message"].as_str().map(str::trim).filter(|said| !said.is_empty()) {
        Some(said) => format!("Resend did not send the message: {said}"),
        None => format!("Resend did not send the message: HTTP {}", status.as_u16()),
    };

    let name = told["name"].as_str().unwrap_or_default();

    if status == StatusCode::TOO_MANY_REQUESTS {
        // Over the day's or the month's quota, a second's wait does not help.
        let quota = name.contains("quota");
        let asked = Duration::from_secs(retry_after.unwrap_or(1)).clamp(Duration::from_secs(1), QUOTA_WAIT);
        let wait = if quota { asked.max(QUOTA_WAIT) } else { asked };

        return Err(Refusal::Slow { wait, said });
    }

    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(Refusal::Account { said });
    }

    // Another request with the same key is still being handled: Resend says to try later.
    let again = status.is_server_error() || name == "concurrent_idempotent_requests";

    Err(Refusal::Failed { said, again })
}

// ---------- what Resend tells about mail that went out ----------

fn webhook_key(secret: &str) -> Option<Vec<u8>> {
    use base64::Engine;

    let encoded = secret.strip_prefix("whsec_")?;
    let key = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;

    (!key.is_empty()).then_some(key)
}

/// Whether a webhook request is Resend's: signed with the stored secret (Standard Webhooks:
/// HMAC-SHA256 of `id.timestamp.body`, base64, as `v1,…` in `svix-signature`), and recent.
pub fn webhook_signed(app: &App, id: &str, timestamp: &str, signatures: &str, body: &[u8], now: i64) -> ApiResult<bool> {
    use base64::Engine;
    use hmac::{Hmac, Mac};

    let Some(secret) = app.read(|connection| get_secret(connection, &app.config.secret_key, WEBHOOK_SECRET))? else {
        return Ok(false);
    };
    let (Some(key), Ok(sent)) = (webhook_key(&secret), timestamp.trim().parse::<i64>()) else {
        return Ok(false);
    };

    if (now - sent).abs() > WEBHOOK_TOLERANCE || id.is_empty() {
        return Ok(false);
    }

    let mut signed = format!("{id}.{timestamp}.").into_bytes();
    signed.extend_from_slice(body);

    Ok(signatures.split_whitespace().filter_map(|entry| entry.strip_prefix("v1,")).any(|given| {
        let Ok(given) = base64::engine::general_purpose::STANDARD.decode(given) else {
            return false;
        };
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&key).expect("any key length");
        mac.update(&signed);

        mac.verify_slice(&given).is_ok()
    }))
}

/// Records what a verified event says: a mail that bounced for good, or that its reader called
/// spam, stops notification mail to its addresses. Other events are of no interest here.
pub fn record_event(connection: &Connection, event: &Value, now: &str) -> ApiResult<()> {
    let data = &event["data"];
    let (reason, detail) = match event["type"].as_str() {
        // A temporary bounce (a full mailbox) is tried again by the receiving side.
        Some("email.bounced") if data["bounce"]["type"].as_str() == Some("Permanent") => ("bounced", data["bounce"]["message"].as_str().unwrap_or_default()),
        Some("email.complained") => ("complained", ""),
        _ => return Ok(()),
    };

    for email in data["to"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let address = email.rsplit_once('<').map_or(email, |(_, rest)| rest.trim_end_matches('>')).trim();

        if address.is_empty() {
            continue;
        }

        connection.execute(
            "INSERT INTO mail_suppression (email, reason, detail, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (email) DO UPDATE SET reason = excluded.reason, detail = excluded.detail, at = excluded.at",
            (address, reason, detail.chars().take(500).collect::<String>(), now),
        )?;
    }

    Ok(())
}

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
