//! Each organization's registration of Jira's dynamic webhooks (TEAM-57), whose deliveries come to
//! `/hooks/jira/events` (webhook.rs).
//!
//! Atlassian's guide: https://developer.atlassian.com/cloud/jira/platform/webhooks/ ("Registering
//! a webhook using the REST API (for Connect and OAuth 2.0 apps)"); its reference:
//! https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-webhooks/. Only an OAuth
//! 2.0 app may register them, so only an organization whose Jira goes through its Atlassian
//! connection has them; Jira Server and Data Center, and Jira Cloud with an API token, are read on
//! a timer as before.
//!
//! - They are registered with the grant of the owner who connected the organization to Atlassian
//!   (`atlassian_connection.connected_by`): the connection's tokens are that person's. When that
//!   grant can no longer be used (they left the organization or were switched off, the connection
//!   broke or waits for its site, or it was made before the app asked for `manage:jira-webhook`),
//!   nothing more is asked of Jira, the reason is stored, and Jira is read on a timer until an
//!   owner connects again.
//! - They cover every project of the organization tied to a project of that site (whether its
//!   changes go to Jira or not), and only those, with `project IN (…)`: issue and comment events.
//!   Sprint and version events take no filter (Jira sends them all), so they are asked of the
//!   first webhook only; the receiver matches them to projects. A filter that would grow past
//!   [`MAX_JQL_CHARS`] goes on the next webhook, up to [`MAX_WEBHOOKS`]: Jira allows an OAuth 2.0
//!   app 5 per user on a site. Projects beyond that are left out and said so.
//! - When that set of projects, the site, the person or the instance's address changes, they are
//!   registered again: the old ones are deleted first (Jira ignores ids it does not know), then
//!   the new ones made.
//! - Jira lets them run out 30 days after they were made or last refreshed; they are refreshed once
//!   fewer than [`REFRESH_WITHIN`] are left. Refreshing ignores ids Jira no longer knows, so the
//!   app's webhooks are listed first, and missing ones are registered again.
//! - When an owner disconnects, they are deleted while the tokens still work
//!   ([`disconnecting`]). Only ids of this organization's own row are ever deleted, and only on
//!   the site they were registered on (after a reconnect to another site the old ones are left to
//!   run out): two organizations a person connected to one site share Jira's limit, never each
//!   other's webhooks.
//! - A failure is stored in `jira_webhook.error`, tried again after [`RETRY_AFTER`] (at once when
//!   an owner connects again), and never touches the pull of the projects. A refresh that fails
//!   for a moment (the listing or the refresh itself) while the stored webhooks are the wanted ones
//!   and have not run out leaves them shown as registered, the error a note of what is tried again
//!   ([`status`]): they keep sending. They count as failed once they run out, or once Jira no
//!   longer lists them all (`expires_at` is cleared then, before anything else is asked).
//! - An organization waiting to be deleted (TEAM-63) is left as it is: nothing is registered,
//!   refreshed or deleted for it, and its row goes with it (`services::org_deletion`). So is a
//!   suspended one (TEAM-178): restored, what ran out meanwhile is registered again.
//!
//! [`reconcile`] does all of it for one organization from what is stored, so the worker only
//! calls it for each, once a minute.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use hub_app::db::{query_all, query_one};
use hub_app::services::atlassian::{self, WEBHOOK_SCOPE};
use hub_app::services::audit::{self, Target};
use hub_app::services::org_deletion;
use hub_app::{Actor, ApiError, ApiResult, App};
use hub_core::{AtlassianState, AuditKind, Id};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::client::{origin, Client, WebhookSpec, AMBIGUOUS};
use crate::types::{JiraWebhookState, JiraWebhookStatus};

/// Where the deliveries go, under the instance's address.
pub const DELIVERY_PATH: &str = "/hooks/jira/events";

/// What happens to an issue or its comments, filtered by the webhook's JQL.
pub const ISSUE_EVENTS: &[&str] = &["jira:issue_created", "jira:issue_updated", "jira:issue_deleted", "comment_created", "comment_updated", "comment_deleted"];

/// What happens to sprints and versions. Jira does not apply the JQL filter to them ("These events
/// are delivered regardless of the JQL expression"), so only the first webhook asks for them.
pub const SITE_EVENTS: &[&str] = &[
    "sprint_created",
    "sprint_updated",
    "sprint_started",
    "sprint_closed",
    "sprint_deleted",
    "jira:version_created",
    "jira:version_updated",
    "jira:version_released",
    "jira:version_unreleased",
    "jira:version_moved",
    "jira:version_merged",
    "jira:version_deleted",
];

/// The longest filter one webhook gets. Atlassian documents no limit for a dynamic webhook's
/// `jqlFilter` (the Connect module's filter takes 10 000 characters); this stays well below it.
pub const MAX_JQL_CHARS: usize = 2000;
/// "For an OAuth 2.0 app, the limit is 5 webhooks per app per user on a tenant."
pub const MAX_WEBHOOKS: usize = 5;
/// "The expiration period is 30 days from the time the webhook was created or refreshed."
const LIFETIME_DAYS: i64 = 30;
/// Refreshed once fewer days than this are left.
pub const REFRESH_WITHIN: Duration = Duration::days(7);
/// A failed registration or refresh is tried again after this long.
pub const RETRY_AFTER: Duration = Duration::hours(1);
/// How often the worker looks.
const TICK: StdDuration = StdDuration::from_secs(60);

const OWNER_LEFT: &str = "The owner who connected Atlassian is no longer in this organization, so Jira's webhooks stopped; an owner connects to Atlassian again";
const NO_WEBHOOK_SCOPE: &str = "Reconnect to Atlassian to grant manage:jira-webhook: the organization's connection was made before Jira's webhooks needed it";
const CHOOSING: &str = "An owner still has to choose the Atlassian site of this organization";
const BROKEN: &str = "The connection to Atlassian has stopped working; an owner of the organization connects it again";
/// Why nothing more is asked of Jira: stored as the row's error, and no failure of a refresh.
const STOPPED: [&str; 4] = [OWNER_LEFT, NO_WEBHOOK_SCOPE, CHOOSING, BROKEN];

// ---- What is wanted ----

/// A project key in a JQL filter, always quoted: a key may be one of JQL's reserved words (`CF`,
/// `GO`, `SET`, `IN`), which Jira takes only in quotes.
fn quoted(key: &str) -> String {
    format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The webhooks that cover `keys` (sorted, without repeats), and how many keys are left out.
pub fn specs(keys: &[String]) -> (Vec<WebhookSpec>, usize) {
    let filter = |keys: &[String]| format!("project IN ({})", keys.iter().map(|key| quoted(key)).collect::<Vec<_>>().join(", "));
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut left_out = 0;

    for key in keys {
        let mut longer = current.clone();
        longer.push(key.clone());

        if current.is_empty() || filter(&longer).len() <= MAX_JQL_CHARS {
            current = longer;
            continue;
        }

        if groups.len() + 1 < MAX_WEBHOOKS {
            groups.push(std::mem::replace(&mut current, vec![key.clone()]));
        } else {
            left_out += 1;
        }
    }

    if !current.is_empty() {
        groups.push(current);
    }

    let specs = groups
        .iter()
        .enumerate()
        .map(|(index, group)| WebhookSpec {
            jql: filter(group),
            events: if index == 0 { ISSUE_EVENTS.iter().chain(SITE_EVENTS).copied().collect() } else { ISSUE_EVENTS.to_vec() },
        })
        .collect();

    (specs, left_out)
}

/// The filters of the webhooks as one text, as `jira_webhook.jql` keeps them.
fn joined(specs: &[WebhookSpec]) -> String {
    specs.iter().map(|spec| spec.jql.as_str()).collect::<Vec<_>>().join("\n")
}

/// What the organization's webhooks should be now.
enum Plan {
    /// None: Jira is not reached through the Atlassian connection, or no project of its site is
    /// tied to Jira here.
    Nothing,
    /// Wanted, but the connection's grant cannot be used for them now, for this reason.
    Stopped(&'static str),
    Wanted(Wanted),
}

struct Wanted {
    cloud_id: String,
    /// Whose grant the connection is, and when it was made: a newer one is tried at once.
    owner: Id,
    connected_at: String,
    specs: Vec<WebhookSpec>,
    projects: usize,
    left_out: usize,
}

/// The keys in Jira of the organization's projects tied to a project of the site `site` (any site:
/// `None`), the module on for them: sorted, upper case, without repeats. One with no address stored
/// (from a CSV file) may name a key the site does not have, so it is left out.
fn tied_keys(connection: &Connection, org_id: Id, site: Option<&str>) -> ApiResult<Vec<String>> {
    let tied: Vec<(String, String)> = query_all(
        connection,
        &format!(
            "SELECT j.remote_key, j.base_url FROM jira_project j JOIN project p ON p.id = j.project_id WHERE p.org_id = ?1 AND {}",
            hub_app::services::project_modules::on_in_project("jira", "p.id")
        ),
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let site = site.map(|site| origin(site.trim().trim_end_matches('/')));
    let mut keys: Vec<String> = tied
        .into_iter()
        .filter(|(key, base_url)| {
            !key.trim().is_empty() && !base_url.trim().is_empty() && site.as_ref().is_none_or(|site| &origin(base_url.trim().trim_end_matches('/')) == site)
        })
        .map(|(key, _)| key.trim().to_uppercase())
        .collect();

    keys.sort();
    keys.dedup();

    Ok(keys)
}

/// Whether `user_id` can still act in `org_id`: one of its people, switched on there, with an
/// account that is switched on.
fn still_in(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<bool> {
    let found: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM org_member m JOIN user u ON u.id = m.user_id WHERE m.org_id = ?1 AND m.user_id = ?2 AND m.active = 1 AND u.active = 1",
        (org_id, user_id),
        |row| row.get(0),
    )?;

    Ok(found.is_some())
}

fn plan(app: &App, connection: &Connection, org_id: Id) -> ApiResult<Plan> {
    // Through the connection only: Jira Server or Data Center keeps its address and token, and so
    // does a connection granted less of Jira than it needs.
    let crate::client::Reach::Atlassian(linked) = crate::client::reach(connection, &app.config.secret_key, org_id)? else {
        return Ok(Plan::Nothing);
    };

    // A connection that cannot be used stops the webhooks it has or would have, and keeps their ids
    // for when an owner connects again. While an owner picks the site there is none to compare the
    // projects with, so a project tied to any site counts.
    if linked.state != AtlassianState::Connected {
        let registered = row(connection, org_id)?.is_some_and(|row| !row.ids.is_empty());

        if !registered && tied_keys(connection, org_id, linked.site_url.as_deref())?.is_empty() {
            return Ok(Plan::Nothing);
        }

        return Ok(Plan::Stopped(if linked.state == AtlassianState::Choosing { CHOOSING } else { BROKEN }));
    }

    let keys = match &linked.site_url {
        Some(site) => tied_keys(connection, org_id, Some(site))?,
        None => Vec::new(),
    };

    if keys.is_empty() {
        return Ok(Plan::Nothing);
    }

    let made: Option<(Option<Id>, String)> =
        query_one(connection, "SELECT connected_by, connected_at FROM atlassian_connection WHERE org_id = ?1", [org_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let (Some((Some(owner), connected_at)), Some(cloud_id)) = (made, linked.cloud_id.clone()) else {
        return Ok(Plan::Stopped(OWNER_LEFT));
    };

    if !still_in(connection, org_id, owner)? {
        return Ok(Plan::Stopped(OWNER_LEFT));
    }

    if !linked.grants(WEBHOOK_SCOPE) {
        return Ok(Plan::Stopped(NO_WEBHOOK_SCOPE));
    }

    let (specs, left_out) = specs(&keys);

    Ok(Plan::Wanted(Wanted { cloud_id, owner, connected_at, projects: keys.len() - left_out, specs, left_out }))
}

// ---- What is stored ----

struct Row {
    cloud_id: String,
    ids: Vec<i64>,
    /// Where they send their deliveries.
    url: String,
    jql: String,
    expires_at: Option<DateTime<Utc>>,
    registered_by: Option<Id>,
    registered_at: String,
    tried_at: Option<DateTime<Utc>>,
    error: Option<String>,
}

fn moment(text: Option<&str>) -> Option<DateTime<Utc>> {
    text.and_then(|text| DateTime::parse_from_rfc3339(text).ok()).map(|at| at.with_timezone(&Utc))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn row(connection: &Connection, org_id: Id) -> ApiResult<Option<Row>> {
    query_one(
        connection,
        "SELECT cloud_id, webhook_ids, jql, expires_at, registered_by, registered_at, tried_at, error, url FROM jira_webhook WHERE org_id = ?1",
        [org_id],
        |row| {
            let ids: String = row.get(1)?;
            let expires_at: Option<String> = row.get(3)?;
            let tried_at: Option<String> = row.get(6)?;

            Ok(Row {
                cloud_id: row.get(0)?,
                ids: serde_json::from_str(&ids).unwrap_or_default(),
                jql: row.get(2)?,
                expires_at: moment(expires_at.as_deref()),
                registered_by: row.get(4)?,
                registered_at: row.get(5)?,
                tried_at: moment(tried_at.as_deref()),
                error: row.get(7)?,
                url: row.get(8)?,
            })
        },
    )
}

/// One entry of the organization's log: Jira's webhooks went from the filters `from` to `to`
/// (none: there were none, or are none now). Nobody did it by hand: it follows the projects and the
/// connection.
fn log(connection: &Connection, org_id: Id, from: Option<&str>, to: Option<&str>) -> ApiResult<()> {
    let value = |jql: Option<&str>| jql.filter(|jql| !jql.is_empty()).map(Value::from).unwrap_or(Value::Null);

    if value(from) == value(to) {
        return Ok(());
    }

    audit::record(
        connection,
        &Actor::system("Jira"),
        org_id,
        AuditKind::SettingsChanged,
        Target::new("settings", None, "jira"),
        json!({ "changes": { "jira:webhook": audit::change(value(from), value(to)) } }),
    )
}

/// What a registration came to, stored as the organization's row.
struct Registered {
    ids: Vec<i64>,
    error: Option<String>,
}

fn store(app: &App, org_id: Id, wanted: &Wanted, before: Option<&Row>, outcome: &Registered, now: DateTime<Utc>) -> ApiResult<()> {
    let jql = joined(&wanted.specs);
    let expires = (!outcome.ids.is_empty()).then(|| iso(now + Duration::days(LIFETIME_DAYS)));

    app.db.write(|tx| {
        tx.execute(
            "INSERT INTO jira_webhook (org_id, cloud_id, webhook_ids, jql, expires_at, registered_by, registered_at, tried_at, error, url)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9)
             ON CONFLICT (org_id) DO UPDATE SET cloud_id = excluded.cloud_id, webhook_ids = excluded.webhook_ids, jql = excluded.jql,
                 expires_at = excluded.expires_at, registered_by = excluded.registered_by, registered_at = excluded.registered_at,
                 tried_at = excluded.tried_at, error = excluded.error, url = excluded.url",
            (org_id, &wanted.cloud_id, serde_json::to_string(&outcome.ids)?, &jql, expires, wanted.owner, iso(now), &outcome.error, delivery_url(app)),
        )?;

        let had = before.filter(|row| !row.ids.is_empty()).map(|row| row.jql.as_str());
        log(tx, org_id, had, (!outcome.ids.is_empty()).then_some(jql.as_str()))
    })
}

/// Notes a failure of what was asked of Jira, and when: tried again after [`RETRY_AFTER`].
fn failed(app: &App, org_id: Id, error: &ApiError, now: DateTime<Utc>) -> ApiResult<()> {
    tracing::warn!("Jira's webhooks of organization {org_id}: {}", error.message);
    app.db.write(|tx| Ok(tx.execute("UPDATE jira_webhook SET error = ?2, tried_at = ?3 WHERE org_id = ?1", (org_id, &error.message, iso(now)))?))?;

    Ok(())
}

/// Forgets the organization's row, and logs the webhooks it had as gone.
fn forget(app: &App, org_id: Id, before: &Row) -> ApiResult<()> {
    app.db.write(|tx| {
        tx.execute("DELETE FROM jira_webhook WHERE org_id = ?1", [org_id])?;
        log(tx, org_id, (!before.ids.is_empty()).then_some(before.jql.as_str()), None)
    })
}

// ---- Asking Jira ----

/// A client through the organization's Atlassian connection, whatever Jira's settings say (the only
/// one webhooks may be asked of), for the site `cloud_id`; none when the connection reaches another
/// site now. The access is read once and the client made from it, so every request it makes goes
/// to the site compared here (a reconnect after this makes them fail, not go elsewhere). An error
/// when the connection does not work.
fn client_for(app: &App, org_id: Id, cloud_id: &str) -> ApiResult<Option<Client>> {
    let access = atlassian::access(app, org_id)?;

    if access.cloud_id != cloud_id {
        return Ok(None);
    }

    Client::through_atlassian(app, org_id, &access).map(Some)
}

/// Deletes the webhooks of the organization's row at Jira, through its connection, when that still
/// reaches the site they were registered on. Ids of another site mean nothing on this one (and may
/// be somebody else's there): they are only forgotten, and their site lets them run out.
fn delete_stored(app: &App, org_id: Id, row: &Row) -> ApiResult<()> {
    if row.ids.is_empty() {
        return Ok(());
    }

    match client_for(app, org_id, &row.cloud_id)? {
        Some(client) => client.delete_webhooks(&row.ids),
        None => Ok(()),
    }
}

fn delivery_url(app: &App) -> String {
    format!("{}{DELIVERY_PATH}", app.config.base_url.trim_end_matches('/'))
}

/// Registers the wanted webhooks, after deleting the organization's old ones (`before`). An error
/// only when the old ones were not deleted: once they are, what came of the new ones is the answer,
/// none made included.
fn register(app: &App, org_id: Id, client: &Client, wanted: &Wanted, before: Option<&Row>) -> ApiResult<Registered> {
    // Only on the site they were registered on: there, the ids are this organization's.
    if let Some(before) = before.filter(|row| !row.ids.is_empty() && row.cloud_id == wanted.cloud_id) {
        client.delete_webhooks(&before.ids)?;
    }

    match made(app, org_id, client, wanted) {
        Ok(registered) => Ok(registered),
        Err(error) => Ok(Registered { ids: Vec::new(), error: Some(error.message) }),
    }
}

/// Asks Jira to make the wanted webhooks.
fn made(app: &App, org_id: Id, client: &Client, wanted: &Wanted) -> ApiResult<Registered> {
    let url = delivery_url(app);
    let results = match client.register_webhooks(&url, &wanted.specs) {
        Ok(results) => results,
        // Jira may have made them all the same: those it lists with this address and these filters
        // that no organization's row names are taken as made, rather than made twice.
        Err(error) if error.code == AMBIGUOUS => {
            let filters: Vec<&str> = wanted.specs.iter().map(|spec| spec.jql.as_str()).collect();
            let known: HashSet<i64> = app.read(|connection| {
                let rows: Vec<String> = query_all(connection, "SELECT webhook_ids FROM jira_webhook WHERE org_id != ?1", [org_id], |row| row.get(0))?;

                Ok(rows.iter().flat_map(|ids| serde_json::from_str::<Vec<i64>>(ids).unwrap_or_default()).collect())
            })?;
            let made: Vec<i64> = client
                .webhooks()?
                .into_iter()
                .filter(|webhook| webhook.url == url && filters.contains(&webhook.jql.as_str()) && !known.contains(&webhook.id))
                .map(|webhook| webhook.id)
                .collect();

            if made.is_empty() {
                return Err(error);
            }

            // Fewer than asked for count as refused, so that they are registered again later.
            let short = made.len() < wanted.specs.len();
            let error = short.then(|| ApiError::upstream(format!("Jira registered only {} of {} webhooks", made.len(), wanted.specs.len())).message);

            return Ok(Registered { ids: made, error });
        }
        Err(error) => return Err(error),
    };
    let ids: Vec<i64> = results.iter().filter_map(|result| result.as_ref().ok().copied()).collect();
    let refused: Vec<&str> = results.iter().filter_map(|result| result.as_ref().err().map(String::as_str)).collect();
    let error = (!refused.is_empty()).then(|| ApiError::upstream(format!("Jira did not register the webhooks: {}", refused.join("; "))).message);

    Ok(Registered { ids, error })
}

/// Refreshes the organization's webhooks, or registers them again when Jira no longer has them all.
fn refresh(app: &App, org_id: Id, client: &Client, wanted: &Wanted, row: &Row, now: DateTime<Utc>) -> ApiResult<()> {
    let known: HashSet<i64> = client.webhooks()?.into_iter().map(|webhook| webhook.id).collect();

    if row.ids.iter().any(|id| !known.contains(id)) {
        // Jira no longer has them all: they are not kept alive any more, whatever comes of
        // registering them again (deleting the old ones first may fail).
        app.db.write(|tx| Ok(tx.execute("UPDATE jira_webhook SET expires_at = NULL WHERE org_id = ?1", [org_id])?))?;

        let outcome = register(app, org_id, client, wanted, Some(row))?;
        return store(app, org_id, wanted, Some(row), &outcome, now);
    }

    let expires = client.refresh_webhooks(&row.ids)?.unwrap_or(now + Duration::days(LIFETIME_DAYS));

    app.db.write(|tx| {
        Ok(tx.execute("UPDATE jira_webhook SET expires_at = ?2, tried_at = ?3, error = NULL WHERE org_id = ?1", (org_id, iso(expires), iso(now)))?)
    })?;

    Ok(())
}

// ---- One organization ----

/// The organizations whose webhooks are being worked on right now, per database: the worker, and
/// an owner disconnecting, take turns.
static BUSY: LazyLock<(Mutex<HashSet<(PathBuf, Id)>>, Condvar)> = LazyLock::new(|| (Mutex::new(HashSet::new()), Condvar::new()));

/// An organization's turn; the next one waits until it is dropped.
pub struct Turn {
    key: (PathBuf, Id),
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (busy, freed) = &*BUSY;

        busy.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key);
        freed.notify_all();
    }
}

fn turn(app: &App, org_id: Id) -> Turn {
    let key = (app.config.database_path(), org_id);
    let (busy, freed) = &*BUSY;
    let mut taken = busy.lock().unwrap_or_else(PoisonError::into_inner);

    while taken.contains(&key) {
        taken = freed.wait(taken).unwrap_or_else(PoisonError::into_inner);
    }

    taken.insert(key.clone());

    Turn { key }
}

/// Brings the organization's webhooks to what they should be at `now`: registers, registers again,
/// refreshes or removes them, or stores why it cannot. Asks Jira only when something is to be done.
/// Call it from a thread that may block, outside any transaction.
pub fn reconcile(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<()> {
    let _turn = turn(app, org_id);
    // An organization waiting to be deleted (TEAM-63) or suspended (TEAM-178) is not changed:
    // nothing is registered, refreshed or removed for it.
    let Some((plan, row)) = app.read(|connection| {
        if org_deletion::is_frozen(connection, org_id)? {
            return Ok(None);
        }

        Ok(Some((plan(app, connection, org_id)?, row(connection, org_id)?)))
    })?
    else {
        return Ok(());
    };

    match plan {
        Plan::Nothing => {
            let Some(row) = row else { return Ok(()) };

            if !row.ids.is_empty() {
                // Without a working connection nothing can delete them: Jira lets them run out.
                let connected = app.read(|connection| atlassian::is_connected(connection, org_id))?;

                if connected {
                    if cooling(&row, None, now) {
                        return Ok(());
                    }

                    if let Err(error) = delete_stored(app, org_id, &row) {
                        return failed(app, org_id, &error, now);
                    }
                }
            }

            forget(app, org_id, &row)
        }
        Plan::Stopped(reason) => {
            // The ids stay: an owner connecting again with the same account can still delete them.
            if let Some(row) = row.filter(|row| row.error.as_deref() != Some(reason)) {
                app.db.write(|tx| Ok(tx.execute("UPDATE jira_webhook SET error = ?2 WHERE org_id = ?1", (org_id, reason))?))?;
                tracing::info!("Jira's webhooks of organization {org_id} stopped: {reason} (registered {})", row.registered_at);
            }

            Ok(())
        }
        Plan::Wanted(wanted) => {
            let renew = row.as_ref().is_none_or(|row| renews(app, row, &wanted));
            let refresh_due = row.as_ref().is_some_and(|row| row.error.is_some() || row.expires_at.is_none_or(|at| at - now < REFRESH_WITHIN));

            if !(renew || refresh_due) || row.as_ref().is_some_and(|row| cooling(row, Some(&wanted.connected_at), now)) {
                return Ok(());
            }

            let client = match client_for(app, org_id, &wanted.cloud_id) {
                Ok(Some(client)) => client,
                // An owner connected another site since the plan was read: the next look plans
                // for that one.
                Ok(None) => return Ok(()),
                Err(error) => return note_failure(app, org_id, &wanted, row.as_ref(), &error, now),
            };
            let done = match (&row, renew) {
                (Some(row), false) => refresh(app, org_id, &client, &wanted, row, now),
                _ => register(app, org_id, &client, &wanted, row.as_ref()).and_then(|outcome| store(app, org_id, &wanted, row.as_ref(), &outcome, now)),
            };

            match done {
                Ok(()) => Ok(()),
                Err(error) => note_failure(app, org_id, &wanted, row.as_ref(), &error, now),
            }
        }
    }
}

/// Whether the stored webhooks are not the wanted ones, so that they are registered again rather
/// than refreshed. Some refused at the last registration count as not made.
fn renews(app: &App, row: &Row, wanted: &Wanted) -> bool {
    row.cloud_id != wanted.cloud_id
        || row.url != delivery_url(app)
        || row.registered_by != Some(wanted.owner)
        || row.jql != joined(&wanted.specs)
        || row.ids.is_empty()
        || (row.error.is_some() && row.ids.len() < wanted.specs.len())
}

/// Whether the row's failure is one of refreshing webhooks that still send at `now`: they are the
/// wanted ones, all made, and have not run out. Then it is tried again, and they are not shown as
/// failed meanwhile.
fn still_sending(app: &App, row: &Row, wanted: &Wanted, now: DateTime<Utc>) -> bool {
    row.error.as_deref().is_some_and(|error| !STOPPED.contains(&error)) && !renews(app, row, wanted) && row.expires_at.is_some_and(|at| at > now)
}

/// Whether a failure is recent enough not to be tried again yet: within [`RETRY_AFTER`], and not
/// since an owner connected again (`connected_at`).
fn cooling(row: &Row, connected_at: Option<&str>, now: DateTime<Utc>) -> bool {
    let Some(tried) = row.tried_at.filter(|_| row.error.is_some()) else { return false };
    let reconnected = moment(connected_at).is_some_and(|connected| connected > tried);

    now - tried < RETRY_AFTER && !reconnected
}

/// Stores a failure: on the row there is, or on a new one that says what was wanted.
fn note_failure(app: &App, org_id: Id, wanted: &Wanted, row: Option<&Row>, error: &ApiError, now: DateTime<Utc>) -> ApiResult<()> {
    match row {
        Some(_) => failed(app, org_id, error, now),
        None => {
            tracing::warn!("Jira's webhooks of organization {org_id}: {}", error.message);
            store(app, org_id, wanted, None, &Registered { ids: Vec::new(), error: Some(error.message.clone()) }, now)
        }
    }
}

/// Deletes the organization's webhooks while its connection still works, as an owner disconnects
/// it, and forgets them; the turn it answers is held until the connection is gone. What Jira does
/// not delete it lets run out.
pub fn disconnecting(app: &App, org_id: Id) -> Turn {
    let turn = turn(app, org_id);
    let found = app.read(|connection| row(connection, org_id));

    if let Ok(Some(row)) = found {
        if !row.ids.is_empty() {
            if let Err(error) = delete_stored(app, org_id, &row) {
                tracing::warn!("Jira's webhooks of organization {org_id} were not deleted as it disconnected: {}", error.message);
            }
        }

        if let Err(error) = forget(app, org_id, &row) {
            tracing::error!("Jira's webhooks of organization {org_id} were not forgotten: {}", error.message);
        }
    }

    turn
}

// ---- The worker ----

static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Asks the worker to look now rather than at the next tick.
pub fn wake() {
    let (woken, signal) = &WAKE;

    *woken.lock().unwrap_or_else(PoisonError::into_inner) = true;
    signal.notify_all();
}

fn wait() {
    let (woken, signal) = &WAKE;
    let guard = woken.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut guard, _) = signal.wait_timeout_while(guard, TICK, |woken| !*woken).unwrap_or_else(PoisonError::into_inner);

    *guard = false;
}

/// Every organization that has, or may want, webhooks, once each.
pub fn reconcile_all(app: &App, now: DateTime<Utc>) {
    if !app.module_enabled("jira") {
        return;
    }

    let orgs: Vec<Id> = match app.read(|connection| {
        query_all(connection, "SELECT org_id FROM atlassian_connection UNION SELECT org_id FROM jira_webhook ORDER BY 1", [], |row| row.get(0))
    }) {
        Ok(orgs) => orgs,
        Err(error) => {
            tracing::error!("could not read whose Jira webhooks to look after: {}", error.message);
            return;
        }
    };

    for org_id in orgs {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reconcile(app, org_id, now))) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::error!("Jira's webhooks of organization {org_id}: {}", error.message),
            Err(_) => tracing::error!("looking after Jira's webhooks of organization {org_id} stopped unexpectedly"),
        }
    }
}

/// Starts the thread that registers and refreshes the organizations' webhooks.
pub fn start(app: &App) {
    let app = app.clone();
    let started = std::thread::Builder::new().name("jira-webhooks".to_string()).spawn(move || loop {
        reconcile_all(&app, Utc::now());
        wait();
    });

    if let Err(error) = started {
        tracing::error!("Jira's webhooks will not be registered: {error}");
    }
}

// ---- What the pull makes of them ----

/// The webhooks count as working while a delivery came within this long, and after they were
/// registered: until then, and once they fall silent, the projects are read every 5 minutes.
pub const HEARD_WITHIN: Duration = Duration::hours(2);

/// An organization's webhooks that are working: what the projects they cover are known by.
pub struct Live {
    /// The origin of the site they were registered on.
    site: String,
    /// Their filters, as `jira_webhook.jql` keeps them.
    jql: String,
}

impl Live {
    /// Whether they cover the tied project with key `remote_key` in Jira, imported from `base_url`:
    /// one of their site whose key is in a filter (not one Jira took no more webhooks for).
    pub fn covers(&self, remote_key: &str, base_url: &str) -> bool {
        let base_url = base_url.trim().trim_end_matches('/');

        !base_url.is_empty() && origin(base_url) == self.site && self.jql.contains(&quoted(&remote_key.trim().to_uppercase()))
    }
}

/// The organization's webhooks, when they are working at `now`: wanted and registered as planned
/// (the connection usable, on the same site), without a failure (a refresh that failed for a moment
/// while they still send, [`still_sending`], is none), not run out, and heard from within
/// [`HEARD_WITHIN`] since they were registered. A registration alone proves nothing: a webhook
/// Jira stopped sending would keep the projects waiting for an hour.
pub fn live(app: &App, connection: &Connection, org_id: Id, now: DateTime<Utc>) -> ApiResult<Option<Live>> {
    let Plan::Wanted(wanted) = plan(app, connection, org_id)? else { return Ok(None) };
    let Some(row) = row(connection, org_id)? else { return Ok(None) };

    if row.ids.is_empty() || (row.error.is_some() && !still_sending(app, &row, &wanted, now)) || row.cloud_id != wanted.cloud_id || row.expires_at.is_none_or(|at| at <= now) {
        return Ok(None);
    }

    let heard: Option<String> = connection.query_row(
        "SELECT max(j.webhook_at) FROM jira_project j JOIN project p ON p.id = j.project_id WHERE p.org_id = ?1",
        [org_id],
        |row| row.get(0),
    )?;
    let heard = moment(heard.as_deref());
    let registered = moment(Some(&row.registered_at));

    if !heard.is_some_and(|heard| heard > now - HEARD_WITHIN && registered.is_none_or(|registered| heard >= registered)) {
        return Ok(None);
    }

    let site = crate::client::reach(connection, &app.config.secret_key, org_id)?.site();

    if site.is_empty() {
        return Ok(None);
    }

    Ok(Some(Live { site: origin(&site), jql: row.jql }))
}

// ---- What the owners see ----

/// Where the organization's webhooks stand, for the Jira settings.
pub fn status(app: &App, connection: &Connection, org_id: Id) -> ApiResult<JiraWebhookStatus> {
    let plan = plan(app, connection, org_id)?;
    let row = row(connection, org_id)?;
    let registered_by: Option<String> = match row.as_ref().and_then(|row| row.registered_by) {
        Some(user_id) => query_one(connection, "SELECT name FROM user WHERE id = ?1", [user_id], |row| row.get(0))?,
        None => None,
    };
    let last_delivery_at: Option<String> = connection.query_row(
        "SELECT max(j.webhook_at) FROM jira_project j JOIN project p ON p.id = j.project_id WHERE p.org_id = ?1",
        [org_id],
        |row| row.get(0),
    )?;
    let alive = row.as_ref().filter(|row| !row.ids.is_empty());
    let mut status = JiraWebhookStatus {
        state: JiraWebhookState::Polling,
        error: None,
        retrying: None,
        projects: 0,
        left_out: 0,
        expires_at: alive.and_then(|row| row.expires_at).map(iso),
        registered_at: alive.map(|row| row.registered_at.clone()),
        registered_by: alive.and(registered_by),
        last_delivery_at,
        live: live(app, connection, org_id, Utc::now())?.is_some(),
    };

    match plan {
        Plan::Nothing => {}
        Plan::Stopped(reason) => {
            status.state = JiraWebhookState::Failed;
            status.error = Some(reason.to_string());
        }
        Plan::Wanted(wanted) => {
            status.projects = wanted.projects as i64;
            status.left_out = wanted.left_out as i64;
            (status.state, status.error, status.retrying) = match &row {
                // A refresh failed for a moment: they still send, and it is tried again.
                Some(row) if still_sending(app, row, &wanted, Utc::now()) => (JiraWebhookState::Registered, None, row.error.clone()),
                Some(row) if row.error.is_some() => (JiraWebhookState::Failed, row.error.clone(), None),
                Some(row) if !row.ids.is_empty() => (JiraWebhookState::Registered, None, None),
                _ => (JiraWebhookState::Pending, None, None),
            };
        }
    }

    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn working_webhooks_cover_the_projects_of_their_site_in_their_filters_only() {
        let (specs, _) = specs(&keys(&["AB", "WEB"]));
        let live = Live { site: origin("https://acme.atlassian.net"), jql: joined(&specs) };

        assert!(live.covers("WEB", "https://acme.atlassian.net"));
        assert!(live.covers("web", "https://ACME.atlassian.net/"));
        // Not a key of the filters, though it is the start of one.
        assert!(!live.covers("A", "https://acme.atlassian.net"));
        assert!(!live.covers("OPS", "https://acme.atlassian.net"));
        // Of another site, or of a file.
        assert!(!live.covers("WEB", "https://elsewhere.atlassian.net"));
        assert!(!live.covers("WEB", ""));
    }

    #[test]
    fn one_webhook_covers_the_projects_and_asks_for_sprints_and_versions() {
        let (specs, left_out) = specs(&keys(&["OPS", "WEB"]));

        assert_eq!(left_out, 0);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].jql, r#"project IN ("OPS", "WEB")"#);

        for event in ISSUE_EVENTS.iter().chain(SITE_EVENTS) {
            assert!(specs[0].events.contains(event), "{event}");
        }
    }

    #[test]
    fn every_key_is_quoted_reserved_words_of_jql_included() {
        assert_eq!(quoted("WEB2"), "\"WEB2\"");
        assert_eq!(quoted("A_B"), "\"A_B\"");
        assert_eq!(quoted("CF"), "\"CF\"");
        assert_eq!(specs(&keys(&["CF", "GO"])).0[0].jql, r#"project IN ("CF", "GO")"#);
        assert_eq!(quoted("2WEB"), "\"2WEB\"");
        assert_eq!(quoted("WE B"), "\"WE B\"");
        assert_eq!(quoted("W\"X"), "\"W\\\"X\"");
    }

    #[test]
    fn a_long_list_is_split_and_only_the_first_webhook_asks_for_sprints_and_versions() {
        // 1 000 keys of 9 characters, quoted: about 150 fit in a filter of 2 000 characters, 750 in five.
        let many: Vec<String> = (0..1000).map(|index| format!("PROJ{index:05}")).collect();
        let (specs, left_out) = specs(&many);

        assert!(specs.len() > 1 && specs.len() <= MAX_WEBHOOKS, "{}", specs.len());
        assert!(specs.iter().all(|spec| spec.jql.len() <= MAX_JQL_CHARS));
        assert!(specs[0].events.contains(&"sprint_started") && specs[0].events.contains(&"jira:version_released"));
        assert!(specs[1..].iter().all(|spec| spec.events == ISSUE_EVENTS));

        // Every key is in exactly one filter, or left out and counted.
        let covered: usize = specs.iter().map(|spec| spec.jql.matches("PROJ").count()).sum();
        assert_eq!(covered + left_out, many.len());
        assert!(left_out > 0, "five filters of 2 000 characters cannot take 1 000 keys");

        // A few fit in one.
        assert_eq!(specs_len(&many[..10]), 1);
    }

    fn specs_len(keys: &[String]) -> usize {
        specs(keys).0.len()
    }

    #[test]
    fn the_reasons_name_what_to_grant() {
        assert!(NO_WEBHOOK_SCOPE.contains(WEBHOOK_SCOPE));
    }

    #[test]
    fn a_failure_waits_an_hour_unless_an_owner_connects_again() {
        let now = Utc::now();
        let row = |tried: DateTime<Utc>, error: Option<&str>| Row {
            cloud_id: String::new(),
            ids: Vec::new(),
            url: String::new(),
            jql: String::new(),
            expires_at: None,
            registered_by: None,
            registered_at: String::new(),
            tried_at: Some(tried),
            error: error.map(String::from),
        };
        let recent = now - Duration::minutes(5);

        assert!(cooling(&row(recent, Some("refused")), None, now));
        assert!(!cooling(&row(recent, None), None, now));
        assert!(!cooling(&row(now - Duration::hours(2), Some("refused")), None, now));
        assert!(!cooling(&row(recent, Some("refused")), Some(&iso(now - Duration::minutes(1))), now));
        assert!(cooling(&row(recent, Some("refused")), Some(&iso(now - Duration::days(1))), now));
    }
}
