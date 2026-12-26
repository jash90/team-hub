//! Mail about issues (TEAM-69): what each person wants mailed, the queue, and the sender that
//! works through it at the pace the operator set. A queued mail keeps the news, not words: it is
//! written when it goes out, in the language the person has then, and only if they still want
//! it and may still read the issue. Mail about who is let into an organization and about a suspension
//! goes through the same queue, and only while what it tells still holds.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use hmac::{Hmac, Mac};
use hub_core::Id;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::access;
use crate::app::{App, Tx};
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::mail::{self, escape, Message, Refusal};
use crate::services::{accounts, invitations, messages, orgs};

/// The kinds of news that are mailed. `watching` (comments and status changes of issues one
/// watches, and the status of issues one reported) waits a few minutes, so that the changes
/// of an issue come in one mail.
pub const KINDS: [&str; 4] = ["assigned", "mention", "agent", "watching"];
/// Mail about a request to join an organization (TEAM-62): to each of its owners when somebody
/// asks, and to whoever asked when an owner answers. It is about who is let into an organization,
/// as an invitation is, so nobody chooses it off or into the daily summary, and it carries no
/// unsubscribe link.
pub const JOIN_REQUEST: &str = "join_request";
pub const JOIN_ANSWER: &str = "join_answer";
/// Mail to each active owner of an organization when somebody joins it by accepting an invitation:
/// who, and with what role. Like the mail about a request to join, it is about who is let into an
/// organization, so nobody chooses it off or into the daily summary, and it carries no unsubscribe
/// link.
pub const MEMBER_JOINED: &str = "member_joined";
/// The topic of [`MEMBER_JOINED`], where the role stands otherwise, about somebody the organization's
/// identity provider let in without an invitation (TEAM-220).
pub const THROUGH_PROVIDER: &str = "sso";
/// Mail with the reason of a suspension (TEAM-199): to the person of a suspended account, who cannot
/// sign in to read it, and to each active owner of a suspended organization. It tells of a decision
/// about them, so nobody chooses it off, and it carries no unsubscribe link.
pub const ACCOUNT_SUSPENDED: &str = "account_suspended";
pub const ORG_SUSPENDED: &str = "org_suspended";
const GROUPED: &str = "watching";
const GROUP_MINUTES: i64 = 5;
/// The first organization of the person `p.user_id`, as `orgs::home_org` picks it.
const HOME_ORG: &str = "(SELECT min(m.org_id) FROM org_member m WHERE m.user_id = p.user_id AND m.active = 1)";
/// The daily summary goes out at this time, in the time zone of the schedule of the person's first organization.
pub const DIGEST_TIME: (u32, u32) = (8, 0);
/// A summary that failed waits this long before it is tried again.
const DIGEST_RETRY_MINUTES: i64 = 10;
/// The unsubscribe link of a daily summary stops every kind that comes in it.
const DIGEST: &str = "digest";
/// After this many failed tries a mail is given up. Each try uses the row's own idempotency
/// key, which Resend honours for a day: a try whose answer was lost is not sent again by the
/// next one. Only a mail held back more than a day after such a try (a long pause of the whole
/// queue, or a server down that long) could go twice. An SMTP server keeps no such key: there each
/// try whose answer was lost may bring the mail once more, under the same Message-ID.
const MAX_ATTEMPTS: i64 = 8;
const BACKOFF_MINUTES: [i64; 7] = [1, 5, 15, 60, 180, 360, 720];
/// How long the sender rests with nothing to send, and after sending is found not set up or
/// the Resend account refused.
const IDLE: Duration = Duration::from_secs(5);
const NOT_SET_UP: Duration = Duration::from_secs(5 * 60);
/// How long a mail that went out, or was given up, stays in the queue's table.
const KEPT_DAYS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum Delivery {
    /// A mail as soon as it happens.
    Now,
    /// In the daily summary (TEAM-70): nothing is mailed at once.
    Digest,
    Off,
}

impl Delivery {
    fn as_str(self) -> &'static str {
        match self {
            Self::Now => "now",
            Self::Digest => "digest",
            Self::Off => "off",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "digest" => Self::Digest,
            "off" => Self::Off,
            _ => Self::Now,
        }
    }
}

/// What a mail says beside its kind, written out in the person's language when it goes out.
/// `topic` tells news of one kind apart (`comment` or `description` for a mention; `finished`,
/// `failed`, `asks` or `proposes` for the agent); `excerpt` is quoted as it is.
#[derive(Debug, Clone, Copy, Default)]
pub struct News<'a> {
    pub topic: &'a str,
    pub excerpt: &'a str,
}

/// How `user_id` wants news of `kind`; `now` until they say otherwise.
pub fn delivery(connection: &Connection, user_id: Id, kind: &str) -> ApiResult<Delivery> {
    let stored = query_one(connection, "SELECT delivery FROM mail_preference WHERE user_id = ?1 AND kind = ?2", (user_id, kind), |row| {
        row.get::<_, String>(0)
    })?;

    Ok(stored.as_deref().map_or(Delivery::Now, Delivery::parse))
}

/// Somebody who signed in at least once and still may: a person imported or invited who never
/// came in gets no mail about the work they were given. A newcomer in no organization yet
/// (TEAM-64) hears the answer to their request to join.
fn receives(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    use crate::services::membership::{CAN_SIGN_IN, NEWCOMER};

    let sql = format!("SELECT ({CAN_SIGN_IN}) OR ({NEWCOMER}) FROM user u WHERE u.id = ?1");
    let found = query_one(connection, &sql, [user_id], |row| row.get(0))?;

    Ok(found.unwrap_or(false))
}

/// Queues a mail about `issue_id` for `user_id`, in the transaction that made the news: a
/// mail server that is down cannot hold up the change. Nothing is queued while sending is not set
/// up, for news the person made themselves (the agent's excepted: a runner carries the
/// requester's own token), or for news they do not want mailed at once.
pub fn queue(tx: &Tx, user_id: Id, kind: &str, issue_id: Id, news: News) -> ApiResult<()> {
    if !KINDS.contains(&kind) || (kind != "agent" && tx.actor.user_id == Some(user_id)) {
        return Ok(());
    }

    if !mail::ready(tx)? || !receives(tx, user_id)? || delivery(tx, user_id, kind)? != Delivery::Now {
        return Ok(());
    }

    let due = match DateTime::parse_from_rfc3339(&tx.now) {
        Ok(now) if kind == GROUPED => iso(now.with_timezone(&Utc) + chrono::Duration::minutes(GROUP_MINUTES)),
        _ => tx.now.clone(),
    };

    tx.execute(
        "INSERT INTO mail_outbox (user_id, issue_id, kind, topic, excerpt, actor_id, created_at, next_attempt_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (user_id, issue_id, kind, news.topic, news.excerpt, tx.actor.user_id, &tx.now, due),
    )?;

    Ok(())
}

/// Queues a mail about the request to join `request_id` for `user_id` (`JOIN_REQUEST` or
/// `JOIN_ANSWER`), in the transaction that made the news. Nothing is queued while sending is not
/// set up, for somebody who cannot sign in, or for news the person made themselves. What it says is
/// written when it goes out, and only if it still holds then (`about_request`).
pub fn queue_about_request(tx: &Tx, user_id: Id, kind: &str, request_id: Id) -> ApiResult<()> {
    if tx.actor.user_id == Some(user_id) || !mail::ready(tx)? || !receives(tx, user_id)? {
        return Ok(());
    }

    tx.execute(
        "INSERT INTO mail_outbox (user_id, request_id, kind, actor_id, created_at, next_attempt_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        (user_id, request_id, kind, tx.actor.user_id, &tx.now),
    )?;

    Ok(())
}

/// Queues a mail for `owner` telling them that `member_id` joined `org_id` by accepting an
/// invitation, with `role` (`owner` or `member`), or that the identity provider let them in as a
/// member ([`THROUGH_PROVIDER`]), in the transaction that let them in. Nothing is
/// queued while sending is not set up, for somebody who cannot sign in, or for the person who
/// joined. What it says is written when it goes out, and only if it still holds then
/// (`about_arrival`); the role is the one they joined with.
pub fn queue_about_arrival(tx: &Tx, owner: Id, org_id: Id, member_id: Id, role: &str) -> ApiResult<()> {
    if owner == member_id || !mail::ready(tx)? || !receives(tx, owner)? {
        return Ok(());
    }

    tx.execute(
        "INSERT INTO mail_outbox (user_id, org_id, kind, topic, actor_id, created_at, next_attempt_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        (owner, org_id, MEMBER_JOINED, role, member_id, &tx.now),
    )?;

    Ok(())
}

/// Queues a mail for `user_id` about the suspension made in this transaction: of their account
/// (`ACCOUNT_SUSPENDED`), or of `org_id`, which they own (`ORG_SUSPENDED`). Nothing is queued while
/// sending is not set up. The reason is not kept here: `about_suspension` reads it when the mail goes
/// out, and knows the suspension by its time, which is the time of the row.
pub fn queue_about_suspension(tx: &Tx, user_id: Id, org_id: Id, kind: &str) -> ApiResult<()> {
    if !mail::ready(tx)? {
        return Ok(());
    }

    tx.execute(
        "INSERT INTO mail_outbox (user_id, org_id, kind, created_at, next_attempt_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        (user_id, org_id, kind, &tx.now),
    )?;

    Ok(())
}

// ---------- the person's settings ----------

#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MailPreferences {
    /// `pl` or `en`; empty until the person's browser said.
    pub language: String,
    /// Whether this instance can send mail at all (Settings → E-mail).
    pub ready: bool,
    /// For each kind in `KINDS`, how it is delivered.
    pub kinds: BTreeMap<String, Delivery>,
}

#[derive(Debug, Clone, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct MailPreferencesPatch {
    #[ts(optional)]
    pub language: Option<String>,
    /// Only the kinds named change.
    pub kinds: BTreeMap<String, Delivery>,
}

pub fn preferences(connection: &Connection, user_id: Id) -> ApiResult<MailPreferences> {
    let language = query_one(connection, "SELECT language FROM user WHERE id = ?1", [user_id], |row| row.get(0))?.unwrap_or_default();
    let kinds = KINDS.iter().map(|kind| Ok((kind.to_string(), delivery(connection, user_id, kind)?))).collect::<ApiResult<_>>()?;

    Ok(MailPreferences { language, ready: mail::ready(connection)?, kinds })
}

pub fn save_preferences(connection: &Connection, user_id: Id, patch: &MailPreferencesPatch) -> ApiResult<MailPreferences> {
    if let Some(language) = &patch.language {
        if !matches!(language.as_str(), "pl" | "en") {
            return Err(ApiError::bad_request("The language has to be pl or en"));
        }

        connection.execute("UPDATE user SET language = ?1 WHERE id = ?2", (language, user_id))?;
    }

    for (kind, delivery) in &patch.kinds {
        if !KINDS.contains(&kind.as_str()) {
            return Err(ApiError::bad_request(format!("No mail is sent about \"{kind}\"")));
        }

        set_delivery(connection, user_id, kind, *delivery)?;
    }

    preferences(connection, user_id)
}

fn set_delivery(connection: &Connection, user_id: Id, kind: &str, delivery: Delivery) -> ApiResult<()> {
    connection.execute(
        "INSERT INTO mail_preference (user_id, kind, delivery) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id, kind) DO UPDATE SET delivery = excluded.delivery",
        (user_id, kind, delivery.as_str()),
    )?;

    Ok(())
}

// ---------- leaving a kind of mail from the mail itself ----------

fn signer(app: &App) -> Hmac<Sha256> {
    // A key of its own, derived from the instance's: a signature here is good for nothing else.
    let mut derive = Hmac::<Sha256>::new_from_slice(&app.config.secret_key).expect("any key length");
    derive.update(b"team-hub mail unsubscribe");

    Hmac::<Sha256>::new_from_slice(&derive.finalize().into_bytes()).expect("any key length")
}

fn signature(app: &App, user_id: Id, kind: &str) -> String {
    let mut mac = signer(app);
    mac.update(format!("{user_id}:{kind}").as_bytes());

    hex::encode(mac.finalize().into_bytes())
}

/// The address that stops mail of `kind` for `user_id`, without signing in.
pub fn unsubscribe_url(app: &App, user_id: Id, kind: &str) -> String {
    format!("{}/api/mail/unsubscribe?user={user_id}&kind={kind}&sig={}", app.config.base_url.trim_end_matches('/'), signature(app, user_id, kind))
}

/// Whether the link names a person and a kind it was made for.
pub fn unsubscribe_signed(app: &App, user_id: Id, kind: &str, sig: &str) -> bool {
    let (Ok(sig), true) = (hex::decode(sig), KINDS.contains(&kind) || kind == DIGEST) else {
        return false;
    };
    let mut mac = signer(app);
    mac.update(format!("{user_id}:{kind}").as_bytes());

    mac.verify_slice(&sig).is_ok()
}

/// Stops mail of `kind` for `user_id`; its language, for the page that says so.
pub fn unsubscribe(app: &App, user_id: Id, kind: &str) -> ApiResult<String> {
    app.db.write(|connection| {
        if kind == DIGEST {
            connection.execute("UPDATE mail_preference SET delivery = 'off' WHERE user_id = ?1 AND delivery = 'digest'", [user_id])?;
        } else {
            set_delivery(connection, user_id, kind, Delivery::Off)?;
        }

        Ok(query_one(connection, "SELECT language FROM user WHERE id = ?1", [user_id], |row| row.get(0))?.unwrap_or_default())
    })
}

/// The language of the person a link was made for, for the page that asks to confirm.
pub fn language_of(app: &App, user_id: Id) -> ApiResult<String> {
    app.read(|connection| Ok(query_one(connection, "SELECT language FROM user WHERE id = ?1", [user_id], |row| row.get(0))?.unwrap_or_default()))
}

// ---------- the sender ----------

#[derive(Clone)]
struct Queued {
    id: Id,
    user_id: Id,
    /// None for news about a request to join, which `request_id` names instead, for news of somebody
    /// who joined or of a suspension, which `org_id` names, and for an administrator's message, `message_id`.
    issue_id: Option<Id>,
    kind: String,
    topic: String,
    excerpt: String,
    actor_id: Option<Id>,
    created_at: String,
    attempts: i64,
    request_id: Option<Id>,
    org_id: Option<Id>,
    message_id: Option<Id>,
}

/// The idempotency key of the queue's row `id`, made at `created_at`.
pub(crate) fn key(id: Id, created_at: &str) -> String {
    format!("team-hub-mail-{id}-{created_at}")
}

fn queued_row(row: &rusqlite::Row) -> rusqlite::Result<Queued> {
    Ok(Queued {
        id: row.get(0)?,
        user_id: row.get(1)?,
        issue_id: row.get(2)?,
        kind: row.get(3)?,
        topic: row.get(4)?,
        excerpt: row.get(5)?,
        actor_id: row.get(6)?,
        created_at: row.get(7)?,
        attempts: row.get(8)?,
        request_id: row.get(9)?,
        org_id: row.get(10)?,
        message_id: row.get(11)?,
    })
}

/// Works through the queue on a thread of its own, at most `limits::mail_per_second` mails a second
/// (`TEAM_HUB_MAIL_PER_SECOND`, or what the instance's administrator set), read every round.
pub struct Postman {
    app: App,
    clock: Box<dyn Fn() -> DateTime<Utc> + Send>,
    /// When the queue was last cleared of mail long sent or given up.
    pruned: std::cell::Cell<Option<DateTime<Utc>>>,
}

fn iso(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl Postman {
    pub fn new(app: &App, clock: impl Fn() -> DateTime<Utc> + Send + 'static) -> Self {
        Self { app: app.clone(), clock: Box::new(clock), pruned: std::cell::Cell::new(None) }
    }

    /// Forgets mail sent or given up a month ago, at most once an hour, and an administrator's message with
    /// the last of its mail.
    fn prune(&self, now: DateTime<Utc>) -> ApiResult<()> {
        if self.pruned.get().is_some_and(|last| now - last < chrono::Duration::hours(1)) {
            return Ok(());
        }

        self.pruned.set(Some(now));
        self.app.db.write(|connection| {
            let before = iso(now - chrono::Duration::days(KEPT_DAYS));
            connection.execute("DELETE FROM mail_outbox WHERE coalesce(sent_at, given_up_at) < ?1", [&before])?;
            connection.execute(
                "DELETE FROM instance_message WHERE created_at < ?1 AND NOT EXISTS (SELECT 1 FROM mail_outbox r WHERE r.message_id = instance_message.id)",
                [&before],
            )?;

            Ok(())
        })
    }

    /// Sends what is due, at most one second's worth, and says how long to wait before the
    /// next round. Resend asking to slow down, an SMTP server that takes no mail at all, or sending
    /// not being set up pauses the whole queue without counting a try against any mail. The mail of an
    /// administrator's message goes after all other: there may be thousands of them.
    pub fn round(&self) -> ApiResult<Duration> {
        if let Some(pause) = self.digests((self.clock)())? {
            return Ok(pause);
        }

        let now = iso((self.clock)());
        let due = self.app.read(|connection| {
            query_all(
                connection,
                "SELECT id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, request_id, org_id, message_id FROM mail_outbox
                 WHERE sent_at IS NULL AND given_up_at IS NULL AND next_attempt_at <= ?1 AND (batch_id IS NULL OR batch_id = id)
                 ORDER BY message_id IS NOT NULL, id LIMIT ?2",
                (&now, crate::services::limits::value(connection, &self.app.config, crate::services::limits::Knob::MailPerSecond)?.max(1)),
                queued_row,
            )
        })?;

        if due.is_empty() {
            self.prune((self.clock)())?;

            return Ok(IDLE);
        }

        let mut handled = std::collections::HashSet::new();

        for queued in due {
            if !handled.insert(queued.id) {
                continue;
            }

            let batch = self.batch(&queued, &now)?;
            handled.extend(batch.iter().map(|member| member.id));
            let letter = match queued.message_id {
                Some(_) => messages::letter(&self.app, queued.id)?,
                None => self.app.read(|connection| letter(&self.app, connection, &batch))?,
            };
            let message = match letter {
                Ok(message) => message,
                Err(reason) => {
                    self.finish(queued.id, "given_up_at", Some(reason), &now)?;
                    continue;
                }
            };

            match mail::deliver(&self.app, &message, &key(queued.id, &queued.created_at)) {
                Ok(()) => self.finish(queued.id, "sent_at", None, &now)?,
                // Nothing can go until somebody fixes the settings or the Resend account.
                Err(Refusal::NotSetUp | Refusal::Account { .. } | Refusal::Broken { .. }) => return Ok(NOT_SET_UP),
                Err(Refusal::Slow { wait, .. } | Refusal::Server { wait, .. }) => return Ok(wait),
                // Such as a daily limit, which says nothing about the address: a message to everybody may
                // need days under one, so its mail is tried on, twice a day at the last.
                Err(Refusal::NotTaken { said, lost: false, .. }) if queued.message_id.is_some() => {
                    self.failed(&Queued { attempts: queued.attempts.min(MAX_ATTEMPTS - 2), ..queued }, &said, true)?
                }
                Err(Refusal::NotTaken { said, .. }) => self.failed(&queued, &said, true)?,
                Err(Refusal::Failed { said, again, .. }) => self.failed(&queued, &said, again)?,
            }
        }

        Ok(Duration::from_secs(1))
    }

    /// The rows that go in one mail with `head`: itself, and for news that waits to be grouped,
    /// every later row about the same issue for the same person, taken in the first time the
    /// head is tried and kept together from then on.
    fn batch(&self, head: &Queued, now: &str) -> ApiResult<Vec<Queued>> {
        if head.kind != GROUPED {
            return Ok(vec![head.clone()]);
        }

        self.app.db.write(|connection| {
            connection.execute(
                "UPDATE mail_outbox SET batch_id = ?1
                 WHERE user_id = ?2 AND issue_id = ?3 AND kind = ?4 AND sent_at IS NULL AND given_up_at IS NULL AND batch_id IS NULL AND created_at <= ?5",
                (head.id, head.user_id, head.issue_id, &head.kind, now),
            )?;

            query_all(
                connection,
                "SELECT id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, request_id, org_id, message_id FROM mail_outbox
                 WHERE batch_id = ?1 OR id = ?1 ORDER BY id",
                [head.id],
                queued_row,
            )
        })
    }

    fn finish(&self, id: Id, column: &str, error: Option<&str>, now: &str) -> ApiResult<()> {
        self.app.db.write(|connection| {
            connection.execute(&format!("UPDATE mail_outbox SET {column} = ?1, error = ?2 WHERE id = ?3 OR batch_id = ?3"), (now, error, id))?;

            Ok(())
        })
    }

    fn failed(&self, queued: &Queued, said: &str, again: bool) -> ApiResult<()> {
        let attempts = queued.attempts + 1;
        let now = (self.clock)();

        if !again || attempts >= MAX_ATTEMPTS {
            return self.app.db.write(|connection| {
                connection.execute(
                    "UPDATE mail_outbox SET attempts = ?1, given_up_at = ?2, error = ?3 WHERE id = ?4 OR batch_id = ?4",
                    (attempts, iso(now), said, queued.id),
                )?;

                Ok(())
            });
        }

        let wait = BACKOFF_MINUTES[(attempts - 1) as usize];
        let next = iso(now + chrono::Duration::minutes(wait));

        self.app.db.write(|connection| {
            connection.execute(
                "UPDATE mail_outbox SET attempts = ?1, next_attempt_at = ?2, error = ?3 WHERE id = ?4 OR batch_id = ?4",
                (attempts, next, said, queued.id),
            )?;

            Ok(())
        })
    }

    /// Sends the daily summaries that are due: once the day's summary time has passed, to each
    /// person who chose one for some kind of news and has not had today's yet. A summary with
    /// nothing in it is not sent. What pauses the queue for any mail pauses it here too.
    fn digests(&self, now: DateTime<Utc>) -> ApiResult<Option<Duration>> {
        let at = chrono::NaiveTime::from_hms_opt(DIGEST_TIME.0, DIGEST_TIME.1, 0).expect("a time of day");
        // The time of day is that of the person's first organization, in its time zone (TEAM-55).
        let homes: Vec<(Id, String)> = self.app.read(|connection| {
            let orgs: Vec<Id> = query_all(
                connection,
                &format!(
                    "SELECT DISTINCT {HOME_ORG} AS home FROM mail_preference p WHERE p.delivery = 'digest' AND {HOME_ORG} IS NOT NULL ORDER BY home"
                ),
                [],
                |row| row.get(0),
            )?;

            orgs.into_iter().map(|org_id| Ok((org_id, crate::services::schedule::settings(connection, org_id)?.timezone))).collect()
        })?;
        let mut room = crate::services::limits::mail_per_second(&self.app);

        for (org_id, timezone) in homes {
            if room <= 0 {
                break;
            }

            let Some(mark) = hub_core::schedule::last_local_time(&timezone, at, now) else { continue };
            let people: Vec<(Id, Option<String>)> = self.app.read(|connection| {
                query_all(
                    connection,
                    &format!(
                        "SELECT DISTINCT p.user_id, d.sent_at FROM mail_preference p LEFT JOIN mail_digest d ON d.user_id = p.user_id
                         WHERE p.delivery = 'digest' AND {HOME_ORG} = ?4
                           AND (d.sent_at IS NULL OR d.sent_at < ?1) AND (d.tried_at IS NULL OR d.tried_at < ?2)
                         ORDER BY p.user_id LIMIT ?3"
                    ),
                    (iso(mark), iso(now - chrono::Duration::minutes(DIGEST_RETRY_MINUTES)), room, org_id),
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })?;
            room -= people.len() as i64;

            if let Some(wait) = self.send_digests(people, mark, now)? {
                return Ok(Some(wait));
            }
        }

        Ok(None)
    }

    /// Sends the summaries of `people`, due since `mark`. Some when the queue has to wait.
    fn send_digests(&self, people: Vec<(Id, Option<String>)>, mark: DateTime<Utc>, now: DateTime<Utc>) -> ApiResult<Option<Duration>> {
        for (user_id, last) in people {
            let since = last.unwrap_or_else(|| iso(mark - chrono::Duration::days(1)));
            let digest = self.app.read(|connection| digest(&self.app, connection, user_id, &since, &iso(now)))?;
            let record = |column: &str, error: Option<&str>| {
                self.app.db.write(|connection| {
                    connection.execute(
                        &format!(
                            "INSERT INTO mail_digest (user_id, {column}, error) VALUES (?1, ?2, ?3)
                             ON CONFLICT (user_id) DO UPDATE SET {column} = excluded.{column}, error = excluded.error"
                        ),
                        (user_id, iso(now), error),
                    )?;

                    Ok(())
                })
            };
            let Some(message) = digest else {
                record("sent_at", None)?;
                continue;
            };

            match mail::deliver(&self.app, &message, &format!("team-hub-digest-{user_id}-{}", iso(mark))) {
                Ok(()) => record("sent_at", None)?,
                Err(Refusal::NotSetUp | Refusal::Account { .. } | Refusal::Broken { .. }) => return Ok(Some(NOT_SET_UP)),
                Err(Refusal::Slow { wait, .. } | Refusal::Server { wait, .. }) => return Ok(Some(wait)),
                // Refused for good: today's is given up; tomorrow's is another mail. So is one that may
                // have arrived: nothing counts the tries of a summary, and each could bring it again.
                Err(Refusal::Failed { said, again: false, .. } | Refusal::NotTaken { said, lost: true, .. }) => record("sent_at", Some(&said))?,
                Err(Refusal::Failed { said, again: true, .. } | Refusal::NotTaken { said, lost: false, .. }) => record("tried_at", Some(&said))?,
            }
        }

        Ok(None)
    }

    /// Sends from now on, on a thread of its own.
    pub fn start(self) {
        let spawned = std::thread::Builder::new().name("mail".to_string()).spawn(move || loop {
            let wait = self.round().unwrap_or_else(|error| {
                tracing::warn!("mail: {}", error.message);
                Duration::from_secs(30)
            });

            std::thread::sleep(wait);
        });

        if let Err(error) = spawned {
            tracing::error!("could not start sending mail: {error}");
        }
    }
}

/// The mail for a queued row and those grouped with it, or why it is no longer to be sent.
fn letter(app: &App, connection: &Connection, batch: &[Queued]) -> ApiResult<Result<Message, &'static str>> {
    let queued = &batch[0];
    let suspension = matches!(queued.kind.as_str(), ACCOUNT_SUSPENDED | ORG_SUSPENDED);

    if !suspension && !receives(connection, queued.user_id)? {
        return Ok(Err("The person no longer has an account that signs in"));
    }

    let email: String = query_one(connection, "SELECT email FROM user WHERE id = ?1", [queued.user_id], |row| row.get(0))?.unwrap_or_default();

    if mail::suppressed(connection, &email)? {
        return Ok(Err("Mail to this address bounced or was reported as spam"));
    }

    if suspension {
        return about_suspension(app, connection, queued, email);
    }

    if let Some(request_id) = queued.request_id {
        return about_request(app, connection, queued, request_id, email);
    }

    if let Some(org_id) = queued.org_id {
        return about_arrival(app, connection, queued, org_id, email);
    }

    if delivery(connection, queued.user_id, &queued.kind)? != Delivery::Now {
        return Ok(Err("The person no longer wants this mail at once"));
    }

    let issue = query_one(connection, "SELECT i.key, i.summary, i.project_id, p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = ?1", [queued.issue_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Id>(2)?, row.get::<_, Id>(3)?))
    })?;
    let Some((key, summary, project_id, org_id)) = issue else {
        return Ok(Err("The issue is gone"));
    };

    if !access::user_sees_project(connection, queued.user_id, project_id)? {
        return Ok(Err("The person may no longer read the issue"));
    }

    let language: String = query_one(connection, "SELECT language FROM user WHERE id = ?1", [queued.user_id], |row| row.get(0))?.unwrap_or_default();
    let name_of = |actor: Option<Id>| -> ApiResult<Option<String>> {
        match actor.filter(|actor| *actor != queued.user_id) {
            Some(actor) => query_one(connection, "SELECT name FROM user WHERE id = ?1", [actor], |row| row.get::<_, String>(0)),
            None => Ok(None),
        }
    };
    let base = app.config.base_url.trim_end_matches('/');
    let company = match mail::sender_name(connection)? {
        Some(name) => name,
        None => base.split("://").nth(1).unwrap_or(base).split('/').next().unwrap_or(base).to_string(),
    };
    let words = Words::of(&language);
    let unsubscribe = unsubscribe_url(app, queued.user_id, &queued.kind);
    let link = orgs::issue_url(base, &key, org_id);
    let mut lines = Vec::new();

    if queued.kind == GROUPED {
        lines.push(words.changes(&key, batch.len()));
        lines.push(format!("{key} {summary}"));

        for change in batch {
            lines.push(words.change(&change.topic, change.excerpt.trim(), name_of(change.actor_id)?.as_deref()));
        }
    } else {
        lines.push(words.headline(&queued.kind, &queued.topic, &key));
        lines.push(format!("{key} {summary}"));

        if !queued.excerpt.trim().is_empty() {
            lines.push(words.quote(queued.excerpt.trim()));
        }

        if let Some(actor) = name_of(queued.actor_id)? {
            lines.push(words.by(&actor));
        }
    }

    let button = words.open(&key);
    let footer = words.footer();
    let paragraphs: String = lines.iter().map(|line| format!("<p style=\"white-space:pre-wrap\">{}</p>", escape(line))).collect();

    Ok(Ok(Message {
        to: email,
        subject: format!("[{company}] {key}: {summary}"),
        text: format!("{}\n\n{button}:\n{link}\n\n--\n{footer}\n{}: {unsubscribe}\n", lines.join("\n\n"), words.unsubscribe()),
        html: format!(
            "<div style=\"font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#1f2430;max-width:520px\">{paragraphs}\
             <p><a href=\"{link}\" style=\"display:inline-block;padding:10px 18px;border-radius:6px;background:#4f46e5;color:#ffffff;text-decoration:none\">{}</a></p>\
             <p style=\"font-size:13px;color:#667085\">{} <a href=\"{unsubscribe}\" style=\"color:#667085\">{}</a></p></div>",
            escape(&button),
            escape(&footer),
            escape(words.unsubscribe()),
        ),
        headers: vec![
            ("List-Unsubscribe".to_string(), format!("<{unsubscribe}>")),
            ("List-Unsubscribe-Post".to_string(), "List-Unsubscribe=One-Click".to_string()),
        ],
    }))
}

/// The mail about a request to join, or why it is no longer to be sent: one to an owner goes only
/// while the request still waits and they still own the organization; the answer goes to whoever
/// asked once an owner gave one (a withdrawn request is answered by nobody).
fn about_request(app: &App, connection: &Connection, queued: &Queued, request_id: Id, email: String) -> ApiResult<Result<Message, &'static str>> {
    let found = query_one(
        connection,
        "SELECT r.org_id, o.name, u.name, u.email, r.decision FROM org_join_request r
         JOIN organization o ON o.id = r.org_id JOIN user u ON u.id = r.user_id WHERE r.id = ?1",
        [request_id],
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, Option<String>>(4)?)),
    )?;
    let Some((org_id, organization, name, address, decision)) = found else {
        return Ok(Err("The request is gone"));
    };
    let language: String = query_one(connection, "SELECT language FROM user WHERE id = ?1", [queued.user_id], |row| row.get(0))?.unwrap_or_default();
    let words = Words::of(&language);
    let base = app.config.base_url.trim_end_matches('/');

    let (subject, lines, button, link) = match (queued.kind.as_str(), decision.as_deref()) {
        (JOIN_REQUEST, None) => {
            let owns: Option<i64> = query_one(
                connection,
                "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2 AND role = 'owner' AND active = 1",
                (org_id, queued.user_id),
                |row| row.get(0),
            )?;

            if owns.is_none() {
                return Ok(Err("The person no longer owns the organization"));
            }

            let (subject, lines, button) = words.asks_to_join(&name, &address, &organization);
            (subject, lines, button, format!("{base}/settings/organization?org={org_id}"))
        }
        (JOIN_REQUEST, Some(_)) => return Ok(Err("The request was answered or withdrawn meanwhile")),
        (JOIN_ANSWER, Some("approved")) => {
            let (subject, lines, button) = words.join_answer(&organization, true);
            (subject, lines, button, format!("{base}/"))
        }
        (JOIN_ANSWER, Some("rejected")) => {
            let (subject, lines, button) = words.join_answer(&organization, false);
            (subject, lines, button, format!("{base}/settings/profile"))
        }
        _ => return Ok(Err("There is no answer to tell")),
    };
    let footer = words.organization_footer();
    let paragraphs: String = lines.iter().map(|line| format!("<p>{}</p>", escape(line))).collect();

    Ok(Ok(Message {
        to: email,
        subject,
        text: format!("{}\n\n{button}:\n{link}\n\n--\n{footer}\n", lines.join("\n\n")),
        html: format!(
            "<div style=\"font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#1f2430;max-width:520px\">{paragraphs}\
             <p><a href=\"{link}\" style=\"display:inline-block;padding:10px 18px;border-radius:6px;background:#4f46e5;color:#ffffff;text-decoration:none\">{}</a></p>\
             <p style=\"font-size:13px;color:#667085\">{}</p></div>",
            escape(&button),
            escape(&footer),
        ),
        headers: Vec::new(),
    }))
}

/// The mail to an owner about somebody who joined by accepting an invitation, or why it is no longer
/// to be sent: it goes only while they still own the organization and the person is still active
/// in it.
fn about_arrival(app: &App, connection: &Connection, queued: &Queued, org_id: Id, email: String) -> ApiResult<Result<Message, &'static str>> {
    if queued.kind != MEMBER_JOINED {
        return Ok(Err("There is nothing to tell"));
    }

    let owns: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2 AND role = 'owner' AND active = 1",
        (org_id, queued.user_id),
        |row| row.get(0),
    )?;

    if owns.is_none() {
        return Ok(Err("The person no longer owns the organization"));
    }

    let found = query_one(
        connection,
        "SELECT o.name, u.name, u.email FROM org_member m JOIN organization o ON o.id = m.org_id JOIN user u ON u.id = m.user_id
         WHERE m.org_id = ?1 AND m.user_id = ?2 AND m.active = 1",
        (org_id, queued.actor_id),
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
    )?;
    let Some((organization, name, address)) = found else {
        return Ok(Err("The person who joined is no longer one of the organization's people"));
    };
    let language: String = query_one(connection, "SELECT language FROM user WHERE id = ?1", [queued.user_id], |row| row.get(0))?.unwrap_or_default();
    let words = Words::of(&language);
    let base = app.config.base_url.trim_end_matches('/');
    let (subject, lines, button) = words.joined(&name, &address, &organization, &queued.topic);
    let link = format!("{base}/settings/organization?org={org_id}");
    let footer = words.organization_footer();
    let paragraphs: String = lines.iter().map(|line| format!("<p>{}</p>", escape(line))).collect();

    Ok(Ok(Message {
        to: email,
        subject,
        text: format!("{}\n\n{button}:\n{link}\n\n--\n{footer}\n", lines.join("\n\n")),
        html: format!(
            "<div style=\"font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#1f2430;max-width:520px\">{paragraphs}\
             <p><a href=\"{link}\" style=\"display:inline-block;padding:10px 18px;border-radius:6px;background:#4f46e5;color:#ffffff;text-decoration:none\">{}</a></p>\
             <p style=\"font-size:13px;color:#667085\">{}</p></div>",
            escape(&button),
            escape(&footer),
        ),
        headers: Vec::new(),
    }))
}

/// The mail about a suspension, or why it is no longer to be sent: it goes only while the suspension
/// it was queued for lasts, and an organization's only to somebody who still owns it.
fn about_suspension(app: &App, connection: &Connection, queued: &Queued, email: String) -> ApiResult<Result<Message, &'static str>> {
    if invitations::unreachable(&email) {
        return Ok(Err("No message can reach that address"));
    }

    let row = |row: &rusqlite::Row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?.unwrap_or_default(), row.get::<_, String>(2)?));
    let owned = queued.org_id.filter(|_| queued.kind == ORG_SUSPENDED);
    let found = match owned {
        Some(org_id) => query_one(
            connection,
            "SELECT o.name, o.suspension_reason, u.language FROM org_member m
             JOIN organization o ON o.id = m.org_id JOIN user u ON u.id = m.user_id
             WHERE m.user_id = ?1 AND m.org_id = ?2 AND m.role = 'owner' AND m.active = 1 AND o.suspended_at = ?3",
            (queued.user_id, org_id, &queued.created_at),
            row,
        )?,
        None => query_one(
            connection,
            "SELECT email, suspension_reason, language FROM user WHERE id = ?1 AND suspended_at = ?2",
            (queued.user_id, &queued.created_at),
            row,
        )?,
    };
    let Some((name, reason, language)) = found else {
        return Ok(Err("The suspension is over, or no longer this person's to hear of"));
    };
    let words = Words::of(&language);
    let since = queued.created_at.get(..16).unwrap_or(&queued.created_at).replace('T', " ");
    let base = app.config.base_url.trim_end_matches('/');
    let ((subject, mut lines, button, ending), link) = match owned {
        Some(org_id) => (words.organization_suspended(&name, &since, &reason), format!("{base}/settings/organization?org={org_id}")),
        None => (words.account_suspended(&name, &since, &reason), format!("{base}/login")),
    };
    let contact = app.config.contact.as_deref();
    lines.push(words.ask_for_a_review(contact));

    Ok(Ok(invitations::compose(&email, subject, words.hello().to_string(), lines, button, ending.to_string(), &link).answered_by(contact)))
}

/// What a person heard of since `since`, in the kinds they want in the daily summary, by issue:
/// none when there is nothing (or nobody to send it to). What they read in the app already, and
/// issues they may no longer read, are left out.
fn digest(app: &App, connection: &Connection, user_id: Id, since: &str, now: &str) -> ApiResult<Option<Message>> {
    if !receives(connection, user_id)? {
        return Ok(None);
    }

    let (email, language): (String, String) =
        query_one(connection, "SELECT email, language FROM user WHERE id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?.unwrap_or_default();

    if mail::suppressed(connection, &email)? {
        return Ok(None);
    }

    let wanted: Vec<String> = KINDS
        .iter()
        .filter(|kind| delivery(connection, user_id, kind).is_ok_and(|delivery| delivery == Delivery::Digest))
        .map(|kind| kind.to_string())
        .collect();
    let news: Vec<(Id, String)> = query_all(
        connection,
        "SELECT issue_id, kind FROM notification
         WHERE user_id = ?1 AND issue_id IS NOT NULL AND read_at IS NULL AND created_at > ?2 AND created_at <= ?3 ORDER BY id",
        (user_id, since, now),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    // Issue → counts by notification kind, in the order the issues first came up.
    let mut issues: Vec<(Id, BTreeMap<String, usize>)> = Vec::new();

    for (issue_id, kind) in news {
        let mail_kind = match kind.as_str() {
            "comment" | "status" => "watching",
            other => other,
        };

        if !wanted.iter().any(|wanted| wanted == mail_kind) {
            continue;
        }

        match issues.iter_mut().find(|(id, _)| *id == issue_id) {
            Some((_, counts)) => *counts.entry(kind).or_default() += 1,
            None => issues.push((issue_id, BTreeMap::from([(kind, 1)]))),
        }
    }

    let words = Words::of(&language);
    let base = app.config.base_url.trim_end_matches('/');
    let mut entries = Vec::new();

    for (issue_id, counts) in issues {
        let issue = query_one(
            connection,
            "SELECT i.key, i.summary, i.project_id, s.name, p.org_id FROM issue i JOIN status s ON s.id = i.status_id JOIN project p ON p.id = i.project_id WHERE i.id = ?1",
            [issue_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Id>(2)?, row.get::<_, String>(3)?, row.get::<_, Id>(4)?)),
        )?;
        let Some((key, summary, project_id, status, org_id)) = issue else { continue };

        // One summary covers every organization of the person: each issue's link names its own.
        if access::user_sees_project(connection, user_id, project_id)? {
            entries.push((orgs::issue_url(base, &key, org_id), key, summary, words.counts(&counts, &status)));
        }
    }

    if entries.is_empty() {
        return Ok(None);
    }

    let company = match mail::sender_name(connection)? {
        Some(name) => name,
        None => base.split("://").nth(1).unwrap_or(base).split('/').next().unwrap_or(base).to_string(),
    };
    let unsubscribe = unsubscribe_url(app, user_id, DIGEST);
    let headline = words.digest_headline();
    let text_entries: Vec<String> = entries.iter().map(|(link, key, summary, counts)| format!("{key} {summary}\n{counts}\n{link}")).collect();
    let html_entries: String = entries
        .iter()
        .map(|(link, key, summary, counts)| {
            format!(
                "<p><a href=\"{link}\" style=\"color:#4f46e5;text-decoration:none;font-weight:600\">{}</a> {}<br><span style=\"color:#667085\">{}</span></p>",
                escape(key),
                escape(summary),
                escape(counts)
            )
        })
        .collect();
    let footer = words.digest_footer();

    Ok(Some(Message {
        to: email,
        subject: format!("[{company}] {}", words.digest_subject(entries.len())),
        text: format!("{headline}\n\n{}\n\n--\n{footer}\n{}: {unsubscribe}\n", text_entries.join("\n\n"), words.unsubscribe()),
        html: format!(
            "<div style=\"font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#1f2430;max-width:520px\"><p>{}</p>{html_entries}\
             <p style=\"font-size:13px;color:#667085\">{} <a href=\"{unsubscribe}\" style=\"color:#667085\">{}</a></p></div>",
            escape(&headline),
            escape(&footer),
            escape(words.unsubscribe()),
        ),
        headers: vec![
            ("List-Unsubscribe".to_string(), format!("<{unsubscribe}>")),
            ("List-Unsubscribe-Post".to_string(), "List-Unsubscribe=One-Click".to_string()),
        ],
    }))
}

/// The words of a mail, in Polish or in English.
struct Words {
    polish: bool,
}

impl Words {
    fn of(language: &str) -> Self {
        Self { polish: language == "pl" }
    }

    fn headline(&self, kind: &str, topic: &str, key: &str) -> String {
        let (polish, english) = match (kind, topic) {
            ("assigned", _) => ("Przypisano Ci zadanie {key}.", "{key} was assigned to you."),
            ("mention", "comment") => ("Wspomniano o Tobie w komentarzu do {key}.", "You were mentioned in a comment on {key}."),
            ("mention", _) => ("Wspomniano o Tobie w opisie {key}.", "You were mentioned in the description of {key}."),
            ("agent", "finished") => ("Agent skończył pracę nad {key}.", "The agent finished its work on {key}."),
            ("agent", "failed") => ("Przebieg agenta przy {key} się nie powiódł.", "The agent run on {key} failed."),
            ("agent", "asks") => ("Agent pracujący nad {key} zadaje Ci pytanie.", "The agent working on {key} asks you a question."),
            ("agent", "proposes") => ("Agent pracujący nad {key} czeka na Twoją decyzję.", "The agent working on {key} waits for your decision."),
            _ => ("Wiadomość o {key}.", "News about {key}."),
        };

        if self.polish { polish } else { english }.replace("{key}", key)
    }

    fn digest_subject(&self, issues: usize) -> String {
        if self.polish {
            format!("Podsumowanie dnia: zadania ({issues})")
        } else {
            format!("Daily summary: {issues} issue{}", if issues == 1 { "" } else { "s" })
        }
    }

    fn digest_headline(&self) -> String {
        if self.polish {
            "Co się działo w Twoich zadaniach od poprzedniego podsumowania:".to_string()
        } else {
            "What happened in your issues since the last summary:".to_string()
        }
    }

    fn digest_footer(&self) -> String {
        if self.polish {
            "Dostajesz to podsumowanie zgodnie z ustawieniami powiadomień.".to_string()
        } else {
            "You get this summary because of your notification settings.".to_string()
        }
    }

    /// What happened to one issue, counted: `comment: 2` → "comments: 2", and so on.
    fn counts(&self, counts: &BTreeMap<String, usize>, status: &str) -> String {
        let parts: Vec<String> = ["assigned", "mention", "comment", "status", "agent"]
            .iter()
            .filter_map(|kind| counts.get(*kind).map(|count| (*kind, *count)))
            .map(|(kind, count)| match (kind, self.polish) {
                ("assigned", true) => "przypisane Tobie".to_string(),
                ("assigned", false) => "assigned to you".to_string(),
                ("mention", true) => format!("wzmianki: {count}"),
                ("mention", false) => format!("mentions: {count}"),
                ("comment", true) => format!("komentarze: {count}"),
                ("comment", false) => format!("comments: {count}"),
                ("status", true) => format!("status teraz: {status}"),
                ("status", false) => format!("status now: {status}"),
                (_, true) => format!("wiadomości od agenta: {count}"),
                (_, false) => format!("news from the agent: {count}"),
            })
            .collect();

        parts.join(" · ")
    }

    fn changes(&self, key: &str, count: usize) -> String {
        match (self.polish, count) {
            (true, 1) => format!("Zmiana w {key}."),
            (true, _) => format!("Zmiany w {key} ({count})."),
            (false, 1) => format!("A change in {key}."),
            (false, _) => format!("Changes in {key} ({count})."),
        }
    }

    /// One change of a grouped mail: a comment (quoted) or a new status.
    fn change(&self, topic: &str, excerpt: &str, actor: Option<&str>) -> String {
        let what = match (topic, self.polish) {
            ("status", true) => format!("Status: {excerpt}"),
            ("status", false) => format!("Status: {excerpt}"),
            (_, true) => format!("Komentarz: {}", self.quote(excerpt)),
            (_, false) => format!("Comment: {}", self.quote(excerpt)),
        };

        match actor {
            Some(actor) => format!("{what}\n{}", self.by(actor)),
            None => what,
        }
    }

    fn quote(&self, excerpt: &str) -> String {
        if self.polish {
            format!("„{excerpt}”")
        } else {
            format!("“{excerpt}”")
        }
    }

    fn by(&self, actor: &str) -> String {
        if self.polish {
            format!("Od: {actor}")
        } else {
            format!("From: {actor}")
        }
    }

    fn open(&self, key: &str) -> String {
        if self.polish {
            format!("Otwórz {key}")
        } else {
            format!("Open {key}")
        }
    }

    fn footer(&self) -> String {
        if self.polish {
            "Dostajesz ten mail zgodnie z ustawieniami powiadomień.".to_string()
        } else {
            "You get this mail because of your notification settings.".to_string()
        }
    }

    /// Somebody asks to join: the subject, the lines and the button of the mail to an owner.
    fn asks_to_join(&self, name: &str, address: &str, organization: &str) -> (String, Vec<String>, String) {
        if self.polish {
            (
                format!("{name} prosi o dołączenie do organizacji „{organization}”"),
                vec![
                    format!("{name} ({address}) prosi o dołączenie do organizacji „{organization}” w TeamHub, używając jej kodu."),
                    "Prośba nie daje żadnego dostępu, dopóki któryś z właścicieli jej nie przyjmie. Możesz ją przyjąć albo odrzucić w ustawieniach, w zakładce Osoby.".to_string(),
                ],
                "Zobacz prośby".to_string(),
            )
        } else {
            (
                format!("{name} asks to join \u{201c}{organization}\u{201d}"),
                vec![
                    format!("{name} ({address}) asks to join the organization \u{201c}{organization}\u{201d} on TeamHub with its code."),
                    "The request gives no access until one of the owners accepts it. Accept or decline it in Settings, under People.".to_string(),
                ],
                "See the requests".to_string(),
            )
        }
    }

    /// The answer to a request: the subject, the lines and the button of the mail to whoever asked.
    fn join_answer(&self, organization: &str, accepted: bool) -> (String, Vec<String>, String) {
        match (self.polish, accepted) {
            (true, true) => (
                format!("Dołączasz do organizacji „{organization}”"),
                vec![format!("Twoja prośba o dołączenie do organizacji „{organization}” w TeamHub została przyjęta. Jesteś teraz jedną z jej osób.")],
                "Otwórz TeamHub".to_string(),
            ),
            (true, false) => (
                format!("Prośba o dołączenie do organizacji „{organization}”"),
                vec![format!("Twoja prośba o dołączenie do organizacji „{organization}” w TeamHub została odrzucona.")],
                "Otwórz profil".to_string(),
            ),
            (false, true) => (
                format!("You are joining \u{201c}{organization}\u{201d}"),
                vec![format!("Your request to join the organization \u{201c}{organization}\u{201d} on TeamHub was accepted. You are one of its people now.")],
                "Open TeamHub".to_string(),
            ),
            (false, false) => (
                format!("Your request to join \u{201c}{organization}\u{201d}"),
                vec![format!("Your request to join the organization \u{201c}{organization}\u{201d} on TeamHub was declined.")],
                "Open your profile".to_string(),
            ),
        }
    }

    /// Somebody joined by accepting an invitation, or through the organization's identity provider: the
    /// subject, the lines and the button of the mail to an owner. `topic` is the row's (`queue_about_arrival`).
    fn joined(&self, name: &str, address: &str, organization: &str, topic: &str) -> (String, Vec<String>, String) {
        let owner = topic == "owner";

        if self.polish {
            let role = if owner { "właściciel" } else { "członek" };
            let how = if topic == THROUGH_PROVIDER { "loguje się przez dostawcę tożsamości" } else { "przyjmuje zaproszenie" };

            (
                format!("{name} dołącza do organizacji „{organization}”"),
                vec![
                    format!("{name} ({address}) {how} i dołącza do organizacji „{organization}” w TeamHub."),
                    format!("Rola: {role}."),
                    "Rolę możesz zmienić, a osobę usunąć z organizacji w ustawieniach, w zakładce Osoby.".to_string(),
                ],
                "Zobacz osoby".to_string(),
            )
        } else {
            let role = if owner { "owner" } else { "member" };
            let how = if topic == THROUGH_PROVIDER { "signed in through the identity provider" } else { "accepted an invitation" };

            (
                format!("{name} joined \u{201c}{organization}\u{201d}"),
                vec![
                    format!("{name} ({address}) {how} and joined the organization \u{201c}{organization}\u{201d} on TeamHub."),
                    format!("Role: {role}."),
                    "Change the role, or remove the person from the organization, in Settings, under People.".to_string(),
                ],
                "See the people".to_string(),
            )
        }
    }

    fn hello(&self) -> &'static str {
        if self.polish {
            "Cześć!"
        } else {
            "Hello,"
        }
    }

    /// An account was suspended: the subject, the lines, the button and the ending of the mail to its
    /// address. One the program itself suspended (`accounts::pass_bar_on`) is told so.
    fn account_suspended(&self, email: &str, since: &str, reason: &str) -> (String, Vec<String>, &'static str, &'static str) {
        let barred = reason == accounts::BARRED;

        if self.polish {
            let what = if barred {
                format!("Program sam, bez udziału człowieka, zawiesił nowe konto z adresem {email}, gdy ktoś zaprosił ten adres do organizacji w TeamHub.")
            } else {
                format!("Administrator tego TeamHub zawiesił konto z adresem {email}.")
            };
            let reason = if barred { "Konto z tym adresem zostało usunięte, gdy było zawieszone." } else { reason };
            let means = if barred {
                "Na to konto nikt się teraz nie zaloguje, a zaproszenia do organizacji nie da się nim przyjąć."
            } else {
                "Na to konto nikt się teraz nie zaloguje, a jego tokeny API, połączone aplikacje i runnery nie działają. To, co konto zrobiło w organizacjach, zostaje na miejscu."
            };

            (
                "Twoje konto w TeamHub zostało zawieszone".to_string(),
                vec![format!("{what} Zawieszenie trwa od {since} (UTC), dopóki administrator go nie cofnie."), format!("Powód: {reason}"), means.to_string()],
                "Przejdź do TeamHub",
                "Powód wysyłamy tylko na ten adres. Organizacje go nie widzą.",
            )
        } else {
            let what = if barred {
                format!("The program itself, with no person involved, suspended the new account with the address {email} when somebody invited that address to an organization on TeamHub.")
            } else {
                format!("The administrator of this TeamHub suspended the account with the address {email}.")
            };
            let reason = if barred { format!("{reason}.") } else { reason.to_string() };
            let means = if barred {
                "Nobody can sign in to this account now, and it cannot accept the invitation to the organization."
            } else {
                "Nobody can sign in to this account now, and its API tokens, connected apps and runners do not work. What the account did in its organizations stays there."
            };

            (
                "Your TeamHub account is suspended".to_string(),
                vec![format!("{what} The suspension has lasted since {since} (UTC) and lasts until the administrator lifts it."), format!("Reason: {reason}"), means.to_string()],
                "Go to TeamHub",
                "The reason is sent to this address alone. Organizations do not see it.",
            )
        }
    }

    /// An organization was suspended: the subject, the lines, the button and the ending of the mail to
    /// an owner.
    fn organization_suspended(&self, organization: &str, since: &str, reason: &str) -> (String, Vec<String>, &'static str, &'static str) {
        if self.polish {
            (
                format!("Organizacja „{organization}” w TeamHub została zawieszona"),
                vec![
                    format!("Administrator tego TeamHub zawiesił organizację „{organization}”. Zawieszenie trwa od {since} (UTC), dopóki administrator go nie cofnie."),
                    format!("Powód: {reason}"),
                    "Jej dane można tylko czytać. Nikt do niej nie dołączy, a agenci, testy, zadania z harmonogramu, importy, synchronizacje i runnery stoją. Właściciele nadal mogą pobrać archiwum jej danych i usunąć organizację.".to_string(),
                ],
                "Zobacz organizację",
                "Tę wiadomość dostają właściciele organizacji. Powód widzi w TeamHub każda osoba z tej organizacji.",
            )
        } else {
            (
                format!("The organization \u{201c}{organization}\u{201d} on TeamHub is suspended"),
                vec![
                    format!("The administrator of this TeamHub suspended the organization \u{201c}{organization}\u{201d}. The suspension has lasted since {since} (UTC) and lasts until the administrator lifts it."),
                    format!("Reason: {reason}"),
                    "Its data can only be read. Nobody can join it, and its agents, tests, scheduled tasks, imports, syncs and runners stand still. Its owners can still download an archive of its data and delete the organization.".to_string(),
                ],
                "See the organization",
                "This message goes to the owners of the organization. Everybody in it sees the reason in TeamHub.",
            )
        }
    }

    /// How to have a suspension looked at again. It never says to reply: a reply reaches somebody only
    /// where the contact is a mailbox (`about_suspension`).
    fn ask_for_a_review(&self, contact: Option<&str>) -> String {
        match (self.polish, contact) {
            (true, Some(contact)) => format!("Żeby zapytać o tę decyzję albo poprosić o jej ponowne sprawdzenie, napisz do administratora: {contact}"),
            (true, None) => "Żeby zapytać o tę decyzję albo poprosić o jej ponowne sprawdzenie, napisz do administratora tego TeamHub.".to_string(),
            (false, Some(contact)) => format!("To ask about this decision or to have it looked at again, write to the administrator: {contact}"),
            (false, None) => "To ask about this decision or to have it looked at again, write to the administrator of this TeamHub.".to_string(),
        }
    }

    fn organization_footer(&self) -> String {
        if self.polish {
            "Ten mail dotyczy członkostwa w organizacjach w TeamHub.".to_string()
        } else {
            "This mail is about membership of organizations on TeamHub.".to_string()
        }
    }

    fn unsubscribe(&self) -> &'static str {
        if self.polish {
            "Wypisz się z takich maili"
        } else {
            "Stop mails like this"
        }
    }
}
