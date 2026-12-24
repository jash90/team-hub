//! Resend (https://resend.com/docs/api-reference/emails/send-email): the request that sends a mail,
//! what its refusals mean, and what its webhook tells about mail that went out.

use std::time::Duration;

use axum::http::StatusCode;
use hub_core::MailTroubleCause;
use rusqlite::Connection;
use serde_json::{json, Value};

use super::{Message, Refusal, FROM_SETTING, REPLY_TO};
use crate::app::{get_setting, App};
use crate::error::ApiResult;
use crate::secrets::get_secret;
use crate::services::messages;

pub(super) const KEY_SECRET: &str = "mail:resend";
pub(super) const WEBHOOK_SECRET: &str = "mail:resend-webhook";
/// How far a webhook's timestamp may be from now, as Standard Webhooks advises.
const WEBHOOK_TOLERANCE: i64 = 5 * 60;
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long sending pauses after Resend says a quota is used up, when it does not say.
const QUOTA_WAIT: Duration = Duration::from_secs(60 * 60);
/// What Resend answers when it is the one mail it will not take: a field it finds wrong, such as
/// an address that cannot exist, a mail too large, an idempotency key used before, what looks
/// unsafe. Anything else it refuses with would meet the next mail too, and so would a 400 or 422
/// that names the API key or the sender, which `deliver` tells apart by what is said.
const ABOUT_ONE_MAIL: [u16; 5] = [400, 409, 413, 422, 451];
/// The name of the tag that says which mail it is.
const TAG: &str = "mail";

/// The idempotency key of a mail as a tag, which Resend hands back when it tells what became of the mail.
/// A tag takes ASCII letters, digits, `_` and `-` only.
pub(crate) fn tag(idempotency_key: &str) -> String {
    idempotency_key.chars().map(|character| if character.is_ascii_alphanumeric() || character == '_' { character } else { '-' }).collect()
}

/// One request to Resend, under an idempotency key: the same key within a day does not send
/// the message twice.
pub(super) fn deliver(app: &App, message: &Message, idempotency_key: &str) -> Result<(), Refusal> {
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
    let mut body = json!({
        "from": from,
        "to": [message.to],
        "subject": message.subject,
        "text": message.text,
        "html": message.html,
        "tags": [{ "name": TAG, "value": tag(idempotency_key) }],
    });

    for (name, value) in &message.headers {
        // Resend has a field of its own for it.
        let place = if name == REPLY_TO { &mut body["reply_to"] } else { &mut body["headers"][name] };
        *place = json!(value);
    }

    let answer = agent.post(&url).header("Authorization", &format!("Bearer {key}")).header("Idempotency-Key", idempotency_key).send_json(&body);
    let mut answer = answer.map_err(|error| Refusal::Failed {
        said: format!("Could not reach Resend: {error}"),
        again: true,
        trouble: Some(MailTroubleCause::Connection),
    })?;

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
    let says = |start: &str| told["message"].as_str().is_some_and(|said| said.starts_with(start));

    if status == StatusCode::TOO_MANY_REQUESTS {
        // Over the day's or the month's quota, a second's wait does not help.
        let quota = name.contains("quota");
        let asked = Duration::from_secs(retry_after.unwrap_or(1)).clamp(Duration::from_secs(1), QUOTA_WAIT);
        let wait = if quota { asked.max(QUOTA_WAIT) } else { asked };

        return Err(Refusal::Slow { wait, said });
    }

    // A key that is not even written as one, such as one pasted with its quotes, gets 400, not 401.
    let key_refused = status == StatusCode::UNAUTHORIZED || says("API key is invalid");
    // A sender that is not written as one gets 400 or 422, as a wrong recipient does, but it is the
    // same in every mail.
    let sender_refused = says("Invalid `from`");

    if key_refused || sender_refused || status == StatusCode::FORBIDDEN {
        let cause = if key_refused || name.ends_with("_api_key") {
            MailTroubleCause::Key
        } else if sender_refused || name == "validation_error" {
            // The sender's domain is not verified, or there is none: then Resend writes only to
            // the owner of its account.
            MailTroubleCause::Sender
        } else {
            MailTroubleCause::Other
        };

        return Err(Refusal::Account { said, cause });
    }

    // Another request with the same key is still being handled: Resend says to try later.
    let again = status.is_server_error() || name == "concurrent_idempotent_requests";
    let trouble = (!ABOUT_ONE_MAIL.contains(&status.as_u16())).then_some(MailTroubleCause::Other);

    Err(Refusal::Failed { said, again, trouble })
}

// ---------- what Resend tells about mail that went out ----------

pub(super) fn webhook_key(secret: &str) -> Option<Vec<u8>> {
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
/// spam, stops notification mail to its addresses. A mail of an administrator's message that bounced so,
/// or that Resend took and then did not send, did not arrive (`messages::came_back`); one called spam did.
/// Other events are of no interest here.
pub fn record_event(connection: &Connection, event: &Value, now: &str) -> ApiResult<()> {
    let data = &event["data"];
    let lost = match event["type"].as_str() {
        Some("email.bounced") => data["bounce"]["type"].as_str() == Some("Permanent"),
        // The address is on Resend's own list of those that bounced or complained; or it did not send the mail.
        Some("email.suppressed" | "email.failed") => true,
        _ => false,
    };

    if let (true, Some(tag)) = (lost, data["tags"][TAG].as_str()) {
        messages::came_back(connection, tag, now)?;
    }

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
