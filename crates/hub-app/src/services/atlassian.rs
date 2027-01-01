//! An organization's connection to Atlassian Cloud (TEAM-56): one consent, one site, for Jira and
//! Confluence together, made through the instance's OAuth 2.0 (3LO) app.
//!
//! The instance's administrator enters the app's client id and secret once. An owner of an
//! organization connects it: Atlassian asks for their consent, sends them back with a code, and
//! the code becomes an access token and a refresh token, sealed in `org_secret`. Which site they
//! reach and who granted them is in `atlassian_connection`.
//!
//! [`access`] hands out the access token, renewed first when it is about to run out. Atlassian
//! rotates refresh tokens: each renewal hands out a new one and disables the one it was asked
//! with. So renewals of one organization run one at a time, Atlassian is asked outside any write,
//! and the new pair is stored at once, only while the refresh token it was asked with is still the
//! stored one. When Atlassian refuses the refresh token itself, the connection is marked broken
//! and an owner connects it again; any other failure leaves it as it is.
//!
//! Tokens never appear in a message, in the log, or in an answer of the API.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_core::{AtlassianApp, AtlassianConnection, AtlassianSite, AtlassianState, AuditKind, Id};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{clear_org_setting, get_setting, set_setting, Actor, App};
use crate::auth::{digest, random_token, AuthUser};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_org_secret, clear_secret, get_org_secret, get_secret, secret_hint, set_org_secret, set_secret};
use crate::services::account_deletion::THEIR_ORGS;
use crate::services::audit::{self, Target};
use crate::services::signup;

/// The app's client id, among the instance's settings, and its secret, among its secrets.
pub const CLIENT_ID_SETTING: &str = "atlassian:client_id";
pub const CLIENT_SECRET: &str = "atlassian.client_secret";
/// An organization's tokens, among its secrets.
pub const ACCESS_TOKEN: &str = "atlassian.access_token";
pub const REFRESH_TOKEN: &str = "atlassian.refresh_token";
/// Where Atlassian sends the owner back. It has to be entered as the app's callback URL.
pub const CALLBACK_PATH: &str = "/api/atlassian/callback";
/// Where the owner lands back in team-hub. A fixed address of this instance: nothing in the
/// request chooses it.
pub const SETTINGS_PAGE: &str = "/settings/atlassian";
/// What the app asks for: offline access (the refresh token), Jira's work, people and agile
/// boards, and Confluence's spaces and pages. The Jira entries are those Atlassian's API
/// reference names for the endpoints the Jira client calls: `manage:jira-project` for the versions
/// and components write-back creates and edits, `read:board-scope.admin:jira-software` for a
/// board's configuration and features, `write:issue:jira-software` for ranking. The Confluence
/// entries are those its reference names for the endpoints the Confluence client calls: the spaces
/// (`read:confluence-space.summary`), the pages with their bodies (`read:confluence-content.summary`,
/// `read:confluence-content.all`) and a new version of a page (`write:confluence-content`). The
/// developer console has to grant the same; a scope added later takes every organization
/// connecting again, and until it does [`Linked::missing`] names what its grant lacks.
///
/// [`WEBHOOK_SCOPE`] is asked for too, but a grant without it still reaches Jira: only Jira's
/// webhooks need it (TEAM-57), and until an owner connects again Jira is read on a timer.
pub const SCOPES: &[&str] = &[
    "offline_access",
    "read:jira-work",
    "write:jira-work",
    "read:jira-user",
    "manage:jira-project",
    WEBHOOK_SCOPE,
    "read:board-scope:jira-software",
    "read:board-scope.admin:jira-software",
    "write:board-scope:jira-software",
    "read:sprint:jira-software",
    "write:sprint:jira-software",
    "write:issue:jira-software",
    "read:project:jira",
    "read:issue-details:jira",
    "read:jql:jira",
    "read:confluence-content.all",
    "read:confluence-content.summary",
    "read:confluence-space.summary",
    "read:confluence-user",
    "search:confluence",
    "write:confluence-content",
];

/// What registering, refreshing and deleting Jira's dynamic webhooks takes, besides
/// `read:jira-work`: "OAuth 2.0 scopes required: classic `read:jira-work`, `manage:jira-webhook`"
/// (https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-webhooks/).
pub const WEBHOOK_SCOPE: &str = "manage:jira-webhook";

/// Asked for, but not needed to reach the product: a grant without them works as before, and what
/// needs them asks [`Linked::grants`] itself.
const OPTIONAL_SCOPES: &[&str] = &[WEBHOOK_SCOPE];

/// A trip to Atlassian and back is good for this long.
const STATE_MINUTES: i64 = 15;
/// An access token with less than this left is renewed before it is handed out. Atlassian's live
/// an hour.
const REFRESH_MARGIN_SECONDS: i64 = 5 * 60;
/// When Atlassian does not say how long an access token lives.
const DEFAULT_LIFETIME_SECONDS: i64 = 3600;
/// At most this many sites are offered to choose from.
const MAX_SITES: usize = 50;

/// What a connected organization hands its Jira and Confluence clients: the access token, the
/// site's cloud id (the API is `…/ex/{jira|confluence}/{cloud_id}`) and the site's own address,
/// for links people open. Deliberately not `Debug`: it holds a token.
#[derive(Clone, PartialEq)]
pub struct CloudAccess {
    pub token: String,
    pub cloud_id: String,
    pub site_url: String,
}

/// What a code or a refresh token was traded for. Not `Debug`: it holds tokens.
struct Grant {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: i64,
    scope: String,
}

/// Atlassian's refusal of a request for a token: its error code and what it said.
struct Refusal {
    code: String,
    description: String,
}

fn agent(app: &App) -> ureq::Agent {
    app.config.outbound.unguarded_agent(ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

fn base(app: &App) -> String {
    app.config.base_url.trim_end_matches('/').to_string()
}

fn auth_url(app: &App) -> String {
    app.config.atlassian_auth_url.trim_end_matches('/').to_string()
}

fn api_url(app: &App) -> String {
    app.config.atlassian_api_url.trim_end_matches('/').to_string()
}

pub fn callback_url(app: &App) -> String {
    format!("{}{CALLBACK_PATH}", base(app))
}

fn at(seconds_from_now: i64) -> String {
    (Utc::now() + ChronoDuration::seconds(seconds_from_now)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn parse_time(text: Option<&str>) -> Option<DateTime<Utc>> {
    text.and_then(|text| DateTime::parse_from_rfc3339(text).ok()).map(|at| at.with_timezone(&Utc))
}

// ---- The instance's app ----

pub fn app_settings(app: &App, connection: &Connection) -> ApiResult<AtlassianApp> {
    let client_id = get_setting::<String>(connection, CLIENT_ID_SETTING)?.unwrap_or_default();
    let secret_hint = secret_hint(connection, CLIENT_SECRET)?;

    Ok(AtlassianApp {
        ready: !client_id.is_empty() && secret_hint.is_some(),
        client_id,
        secret_hint,
        callback_url: callback_url(app),
        scopes: SCOPES.iter().map(|scope| scope.to_string()).collect(),
    })
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppPatch {
    pub client_id: Option<String>,
    /// An empty one forgets the secret.
    pub client_secret: Option<String>,
}

pub fn save_app_settings(app: &App, connection: &Connection, patch: &AppPatch) -> ApiResult<AtlassianApp> {
    if let Some(client_id) = patch.client_id.as_deref().map(str::trim) {
        if client_id.len() > 200 || client_id.chars().any(|character| character.is_whitespace() || character.is_control()) {
            return Err(ApiError::bad_request("That is not a client id: copy it from the app's settings in Atlassian's developer console"));
        }

        set_setting(connection, CLIENT_ID_SETTING, &client_id)?;
    }

    match patch.client_secret.as_deref().map(str::trim) {
        Some("") => clear_secret(connection, CLIENT_SECRET)?,
        Some(secret) => set_secret(connection, &app.config.secret_key, CLIENT_SECRET, secret)?,
        None => {}
    }

    app_settings(app, connection)
}

/// The client id and secret, or the reason connecting cannot start.
fn credentials(app: &App) -> ApiResult<(String, String)> {
    app.read(|connection| {
        let client_id = get_setting::<String>(connection, CLIENT_ID_SETTING)?.unwrap_or_default();
        let secret = get_secret(connection, &app.config.secret_key, CLIENT_SECRET)?;

        match secret {
            Some(secret) if !client_id.is_empty() => Ok((client_id, secret)),
            _ => Err(ApiError::conflict("The administrator of this instance has not set up the Atlassian app yet")),
        }
    })
}

// ---- Talking to Atlassian ----

/// Asks Atlassian's token endpoint for a grant. `Err` for what says nothing about the code or the
/// refresh token (Atlassian unreachable or failing); `Ok(Err)` for its refusal of them.
fn token_grant(app: &App, mut body: Value) -> ApiResult<Result<Grant, Refusal>> {
    let (client_id, secret) = credentials(app)?;
    body["client_id"] = json!(client_id);
    body["client_secret"] = json!(secret);
    let mut response = agent(app).post(format!("{}/oauth/token", auth_url(app))).header("Accept", "application/json").send_json(body).map_err(|error| {
        tracing::warn!("Atlassian's token endpoint is unreachable: {error}");
        ApiError::upstream(UNREACHABLE)
    })?;
    let status = response.status().as_u16();
    let value: Value = serde_json::from_str(&response.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null);

    if let Some(access_token) = value["access_token"].as_str().filter(|token| !token.is_empty() && status < 300) {
        return Ok(Ok(Grant {
            access_token: access_token.to_string(),
            refresh_token: value["refresh_token"].as_str().filter(|token| !token.is_empty()).map(String::from),
            expires_in: value["expires_in"].as_i64().filter(|seconds| *seconds > 0).unwrap_or(DEFAULT_LIFETIME_SECONDS),
            scope: value["scope"].as_str().unwrap_or_default().to_string(),
        }));
    }

    if status >= 500 || status < 400 {
        tracing::warn!("Atlassian's token endpoint answered {status}");
        return Err(ApiError::upstream(UNREACHABLE));
    }

    let description: String = value["error_description"].as_str().unwrap_or_default().chars().take(300).collect();

    Ok(Err(Refusal { code: value["error"].as_str().unwrap_or_default().to_string(), description }))
}

/// Whether a refusal is of the refresh token itself: it expired, was used already, or the person
/// revoked the app's access or changed their password. Atlassian documents `invalid_grant` for
/// that, and answers `unauthorized_client` saying "refresh_token is invalid" as well. Only a new
/// consent helps then. Anything else (the app's own credentials refused, say) says nothing about
/// this organization's connection, and leaves it as it is: wrongly breaking it would throw its
/// tokens away.
fn refuses_refresh_token(refusal: &Refusal) -> bool {
    let description = refusal.description.to_ascii_lowercase();

    refusal.code == "invalid_grant"
        || (refusal.code == "unauthorized_client" && description.contains("refresh_token") && description.contains("invalid"))
}

#[derive(Deserialize)]
struct Resource {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
}

fn clean_cloud_id(id: &str) -> Option<String> {
    let id = id.trim();
    let valid = !id.is_empty() && id.len() <= 64 && id.chars().all(|character| character.is_ascii_alphanumeric() || character == '-');

    valid.then(|| id.to_string())
}

/// A site's address as people open it: HTTPS, a host, nothing after it.
fn clean_site_url(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let host = url.strip_prefix("https://")?;
    let valid = !host.is_empty() && host.chars().all(|character| character.is_ascii_alphanumeric() || ".-:".contains(character));

    valid.then(|| url.to_string())
}

/// The sites an access token reaches. Atlassian may list a site once for each product the app
/// reaches there; it is one site, by its cloud id.
fn accessible_sites(app: &App, access_token: &str) -> ApiResult<Vec<AtlassianSite>> {
    let mut response = agent(app)
        .get(format!("{}/oauth/token/accessible-resources", api_url(app)))
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .call()
        .map_err(|error| {
            tracing::warn!("Atlassian's list of sites is unreachable: {error}");
            ApiError::upstream(UNREACHABLE)
        })?;
    let status = response.status().as_u16();

    if status != 200 {
        tracing::warn!("Atlassian's list of sites answered {status}");
        return Err(ApiError::upstream("Atlassian did not list the sites the access reaches; connect again"));
    }

    let resources: Vec<Resource> = serde_json::from_str(&response.body_mut().read_to_string().unwrap_or_default())
        .map_err(|_| ApiError::upstream("Atlassian did not list the sites the access reaches; connect again"))?;
    let mut sites: Vec<AtlassianSite> = Vec::new();

    for resource in resources {
        let (Some(cloud_id), Some(url)) = (clean_cloud_id(&resource.id), clean_site_url(&resource.url)) else { continue };

        if sites.iter().all(|site| site.cloud_id != cloud_id) && sites.len() < MAX_SITES {
            let name = if resource.name.trim().is_empty() { url.trim_start_matches("https://").to_string() } else { resource.name.trim().to_string() };
            sites.push(AtlassianSite { cloud_id, name, url });
        }
    }

    Ok(sites)
}

// ---- Connecting ----

const NOT_STARTED_HERE: &str = "This connection did not start here, or took too long; connect again";
const OTHER_ORGANIZATION: &str = "This connection was started in another organization; switch back to it and connect again";
const NO_STATE: &str = "Atlassian did not send the connection back";
const NO_CODE: &str = "Atlassian did not send an authorization code";
const DECLINED: &str = "The access was not granted on Atlassian";
const UNREACHABLE: &str = "Atlassian cannot be reached; try again later";
const NO_SITE: &str = "The Atlassian account reaches no site this app may use; ask a site administrator to grant it access";
pub const SIGNED_OUT: &str = "Sign in to TeamHub, then connect to Atlassian again";

/// What the owner's return carries back to the settings page for `error`: a fixed code the page
/// puts in its own words, so the address cannot make the page say anything else.
pub fn return_code(error: &ApiError) -> &'static str {
    match error.message.as_str() {
        NOT_STARTED_HERE | NO_STATE | NO_CODE => "state",
        OTHER_ORGANIZATION => "organization",
        DECLINED => "declined",
        UNREACHABLE => "unreachable",
        NO_SITE => "no-site",
        SIGNED_OUT => "signed-out",
        _ => "failed",
    }
}

/// Where the owner goes to give their consent. The value handed to Atlassian is bound to them,
/// to the organization they act in and to this browser session (`session_hash`).
pub fn start(app: &App, user: &AuthUser, session_hash: &str) -> ApiResult<String> {
    user.require_owner()?;

    if user.via_token {
        return Err(ApiError::forbidden("An organization is connected to Atlassian in the browser, signed in, not with an API token"));
    }

    let (client_id, _) = credentials(app)?;
    let state = random_token()?;
    let cutoff = (Utc::now() - ChronoDuration::minutes(STATE_MINUTES)).to_rfc3339_opts(SecondsFormat::Millis, true);

    app.db.write(|tx| {
        tx.execute("DELETE FROM atlassian_oauth_state WHERE created_at < ?1", [&cutoff])?;
        tx.execute(
            "INSERT INTO atlassian_oauth_state (state_hash, org_id, user_id, session_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (digest(&state), user.org, user.id, session_hash, now_iso()),
        )?;

        Ok(())
    })?;

    Ok(format!(
        "{}/authorize?audience=api.atlassian.com&client_id={}&scope={}&redirect_uri={}&state={state}&response_type=code&prompt=consent",
        auth_url(app),
        encode(&client_id),
        encode(&SCOPES.join(" ")),
        encode(&callback_url(app)),
    ))
}

/// Uses up the value Atlassian sent back. It counts only for the owner who started the trip,
/// from the same session, while that session acts in the same organization, within 15 minutes.
/// `Err` when it is not theirs, and stays; `Ok(Err)` when it was theirs and is used up, but does
/// not count, so that the write deleting it still goes through.
fn take_state(connection: &Connection, state: &str, user: &AuthUser, session_hash: &str) -> ApiResult<ApiResult<()>> {
    let hash = digest(state);
    let found: Option<(Id, Id, String, String)> = query_one(
        connection,
        "SELECT org_id, user_id, session_hash, created_at FROM atlassian_oauth_state WHERE state_hash = ?1",
        [&hash],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let Some((org_id, user_id, started_in, created)) = found else {
        return Err(ApiError::forbidden(NOT_STARTED_HERE));
    };

    if user_id != user.id || started_in != session_hash {
        // Only the trip's owner uses it up: somebody else presenting it cannot spend it for them.
        return Err(ApiError::forbidden(NOT_STARTED_HERE));
    }

    connection.execute("DELETE FROM atlassian_oauth_state WHERE state_hash = ?1", [&hash])?;

    if org_id != user.org {
        return Ok(Err(ApiError::forbidden(OTHER_ORGANIZATION)));
    }

    let fresh = parse_time(Some(&created)).is_some_and(|at| Utc::now() - at < ChronoDuration::minutes(STATE_MINUTES));

    if !fresh {
        return Ok(Err(ApiError::forbidden(NOT_STARTED_HERE)));
    }

    Ok(Ok(()))
}

/// What the owner's return from Atlassian came to.
pub enum Finished {
    /// Connected to the one site the access reaches.
    Connected,
    /// The access reaches several sites; the owner picks one.
    Choosing,
}

/// Atlassian sent the owner back with `query`. Checks the state, trades the code for tokens, and
/// connects the organization to the site they reach, or lets the owner pick one of several.
pub fn finish(app: &App, user: &AuthUser, session_hash: &str, query: &HashMap<String, String>) -> ApiResult<Finished> {
    if user.via_token {
        return Err(ApiError::forbidden("An organization is connected to Atlassian in the browser, signed in, not with an API token"));
    }

    let state = query.get("state").ok_or_else(|| ApiError::bad_request(NO_STATE))?;
    app.db.write(|tx| take_state(tx, state, user, session_hash))??;
    // Read again now: who acts in the organization may have changed since the trip started.
    user.require_owner()?;

    if query.contains_key("error") {
        return Err(ApiError::forbidden(DECLINED));
    }

    let code = query.get("code").filter(|code| !code.is_empty()).ok_or_else(|| ApiError::bad_request(NO_CODE))?;
    let grant = token_grant(app, json!({ "grant_type": "authorization_code", "code": code, "redirect_uri": callback_url(app) }))?
        .map_err(|_| ApiError::upstream("Atlassian did not accept the authorization; connect again"))?;
    let sites = accessible_sites(app, &grant.access_token)?;

    if sites.is_empty() {
        return Err(ApiError::conflict(NO_SITE));
    }

    let choosing = sites.len() > 1;
    let site = (!choosing).then(|| sites[0].clone());

    app.db.write(|tx| {
        // A GET from Atlassian, which the freeze of an organization that is to be deleted (TEAM-63)
        // does not stop on its own.
        crate::services::org_deletion::refuse_if_frozen(tx, user.org)?;
        // The account may have been suspended or deleted while Atlassian was asked.
        crate::services::accounts::refuse_work(tx, user.id)?;
        store_tokens(app, tx, user.org, &grant)?;
        tx.execute(
            "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, site_name, sites, scopes, expires_at, connected_by, connected_at,
                                               refreshed_at, problem, problem_detail, problem_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL, NULL, NULL)
             ON CONFLICT (org_id) DO UPDATE SET state = excluded.state, cloud_id = excluded.cloud_id, site_url = excluded.site_url,
                 site_name = excluded.site_name, sites = excluded.sites, scopes = excluded.scopes, expires_at = excluded.expires_at,
                 connected_by = excluded.connected_by, connected_at = excluded.connected_at, refreshed_at = NULL,
                 problem = NULL, problem_detail = NULL, problem_at = NULL",
            (
                user.org,
                if choosing { AtlassianState::Choosing.as_str() } else { AtlassianState::Connected.as_str() },
                site.as_ref().map(|site| site.cloud_id.clone()),
                site.as_ref().map(|site| site.url.clone()),
                site.as_ref().map(|site| site.name.clone()),
                serde_json::to_string(&sites)?,
                &grant.scope,
                at(grant.expires_in),
                user.id,
                now_iso(),
            ),
        )?;
        // Its tokens are part of the connection, not keys of their own in the log.
        let target = Target::new("site", None, site.as_ref().map(|site| site.name.clone()).unwrap_or_default());
        audit::record(tx, &user.actor(), user.org, AuditKind::AtlassianConnected, target, json!({ "choosing": choosing }))?;

        Ok(())
    })?;

    Ok(if choosing { Finished::Choosing } else { Finished::Connected })
}

fn store_tokens(app: &App, connection: &Connection, org_id: Id, grant: &Grant) -> ApiResult<()> {
    set_org_secret(connection, &app.config.secret_key, org_id, ACCESS_TOKEN, &grant.access_token)?;

    match &grant.refresh_token {
        Some(refresh) => set_org_secret(connection, &app.config.secret_key, org_id, REFRESH_TOKEN, refresh),
        None => clear_org_secret(connection, org_id, REFRESH_TOKEN),
    }
}

/// The owner picks the site the organization's connection reaches, among those Atlassian listed
/// when they connected. Nothing the request says about a site but its cloud id is used. Once a
/// site is chosen it stays: another one takes connecting again.
pub fn choose_site(connection: &Connection, actor: &Actor, org_id: Id, cloud_id: &str) -> ApiResult<()> {
    let sites: Option<String> = query_one(
        connection,
        "SELECT sites FROM atlassian_connection WHERE org_id = ?1 AND state = ?2",
        (org_id, AtlassianState::Choosing.as_str()),
        |row| row.get(0),
    )?;
    let Some(sites) = sites else { return Err(ApiError::conflict("There is no site to choose: connect to Atlassian first")) };
    let sites: Vec<AtlassianSite> = serde_json::from_str(&sites).unwrap_or_default();
    let site = sites.iter().find(|site| site.cloud_id == cloud_id).ok_or_else(|| ApiError::bad_request("The access does not reach that site"))?;

    connection.execute(
        "UPDATE atlassian_connection SET state = ?2, cloud_id = ?3, site_url = ?4, site_name = ?5 WHERE org_id = ?1",
        (org_id, AtlassianState::Connected.as_str(), &site.cloud_id, &site.url, &site.name),
    )?;
    audit::record(connection, actor, org_id, AuditKind::AtlassianSiteChosen, Target::new("site", None, site.name.clone()), json!({ "url": site.url }))?;

    Ok(())
}

/// Forgets the organization's connection and its tokens.
pub fn disconnect(connection: &Connection, actor: &Actor, org_id: Id) -> ApiResult<()> {
    let site: Option<Option<String>> = query_one(connection, "SELECT site_name FROM atlassian_connection WHERE org_id = ?1", [org_id], |row| row.get(0))?;
    connection.execute("DELETE FROM atlassian_connection WHERE org_id = ?1", [org_id])?;
    clear_org_secret(connection, org_id, ACCESS_TOKEN)?;
    clear_org_secret(connection, org_id, REFRESH_TOKEN)?;

    // Only a connection there was is one that went.
    if let Some(site) = site {
        audit::record(connection, actor, org_id, AuditKind::AtlassianDisconnected, Target::new("site", None, site.unwrap_or_default()), json!({}))?;
    }

    Ok(())
}

/// The organizations connected to Atlassian with the consent of `user_id`, whose access the tokens are.
pub fn connected_by(connection: &Connection, user_id: Id) -> ApiResult<Vec<Id>> {
    query_all(connection, "SELECT org_id FROM atlassian_connection WHERE connected_by = ?1 ORDER BY org_id", [user_id], |row| row.get(0))
}

/// Where an organization `user_id` is in or has left keeps the address of their account for Jira or
/// Confluence: the organization, the product (`jira`, `confluence`), and whether an API token is beside
/// it. Atlassian gives such a token to a person, and it acts there as them.
///
/// An address the account was given and has not confirmed, while the instance sends mail, is taken for
/// theirs only in an organization they own: elsewhere anybody could take the organization's access away
/// by giving their account the address it uses.
pub fn tokens_of(connection: &Connection, user_id: Id) -> ApiResult<Vec<(Id, String, bool)>> {
    let sql = format!(
        "SELECT s.org_id, substr(s.key, 1, instr(s.key, ':') - 1), k.name IS NOT NULL
         FROM user u JOIN org_setting s ON s.key IN ('jira:email', 'confluence:email') AND lower(json_extract(s.value, '$')) = lower(u.email)
         LEFT JOIN org_secret k ON k.org_id = s.org_id AND k.name = substr(s.key, 1, instr(s.key, ':') - 1) || '.token'
         WHERE u.id = ?1 AND s.org_id IN ({THEIR_ORGS})
           AND (NOT ?2 OR s.org_id IN (SELECT org_id FROM org_member WHERE user_id = ?1 AND role = 'owner' AND active = 1))
         ORDER BY s.org_id, s.key"
    );

    query_all(connection, &sql, (user_id, signup::needs_confirmation(connection, user_id)?), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
}

/// Forgets the API token `org_id` reaches `product` with, and the address entered beside it, with
/// a token or without one.
pub fn forget_token(connection: &Connection, actor: &Actor, org_id: Id, product: &str, token: bool) -> ApiResult<()> {
    clear_org_setting(connection, org_id, &format!("{product}:email"))?;

    if token {
        let secret = format!("{product}.token");
        clear_org_secret(connection, org_id, &secret)?;
        audit::record(connection, actor, org_id, AuditKind::SecretRemoved, Target::new("secret", None, secret), json!({}))?;
    }

    Ok(())
}

/// The organization's connection as its owners see it.
pub fn status(app: &App, connection: &Connection, org_id: Id) -> ApiResult<AtlassianConnection> {
    let app_ready = app_settings(app, connection)?.ready;
    let found = query_one(
        connection,
        "SELECT c.state, c.cloud_id, c.site_url, c.site_name, c.sites, u.name, c.connected_at, c.problem, c.problem_detail, c.problem_at
         FROM atlassian_connection c LEFT JOIN user u ON u.id = c.connected_by WHERE c.org_id = ?1",
        [org_id],
        |row| {
            let state: String = row.get(0)?;
            let cloud_id: Option<String> = row.get(1)?;
            let site_url: Option<String> = row.get(2)?;
            let site_name: Option<String> = row.get(3)?;
            let sites: String = row.get(4)?;
            let state = AtlassianState::parse(&state).unwrap_or(AtlassianState::Broken);
            let site = match (cloud_id, site_url) {
                (Some(cloud_id), Some(url)) => Some(AtlassianSite { cloud_id, name: site_name.unwrap_or_else(|| url.clone()), url }),
                _ => None,
            };

            Ok(AtlassianConnection {
                app_ready,
                sites: if state == AtlassianState::Choosing { serde_json::from_str(&sites).unwrap_or_default() } else { Vec::new() },
                state,
                site,
                connected_by: row.get(5)?,
                connected_at: row.get(6)?,
                problem: row.get(7)?,
                problem_detail: row.get(8)?,
                problem_at: row.get(9)?,
            })
        },
    )?;

    Ok(found.unwrap_or(AtlassianConnection {
        app_ready,
        state: AtlassianState::NotConnected,
        site: None,
        sites: Vec::new(),
        connected_by: None,
        connected_at: None,
        problem: None,
        problem_detail: None,
        problem_at: None,
    }))
}

/// Whether the organization is connected and working: what the Jira and Confluence clients ask
/// before they go through the connection rather than an address and an API token.
pub fn is_connected(connection: &Connection, org_id: Id) -> ApiResult<bool> {
    let state: Option<String> = query_one(connection, "SELECT state FROM atlassian_connection WHERE org_id = ?1", [org_id], |row| row.get(0))?;

    Ok(state.as_deref() == Some(AtlassianState::Connected.as_str()))
}

/// Where the API of `product` (`jira`, `confluence`) of the site with `cloud_id` is.
pub fn api_base(app: &App, product: &str, cloud_id: &str) -> String {
    format!("{}/ex/{product}/{cloud_id}", api_url(app))
}

/// An organization's connection without its tokens: what decides whether its Jira and Confluence
/// clients go through it, and the site's address for the links people open.
#[derive(Debug, Clone, PartialEq)]
pub struct Linked {
    pub state: AtlassianState,
    pub cloud_id: Option<String>,
    pub site_url: Option<String>,
    /// What Atlassian said it granted, separated by spaces; empty when it did not say.
    pub scopes: String,
}

/// Product-specific settings stay in each integration's namespace.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProductSettings {
    pub base_url: String,
    pub email: String,
    pub token: Option<String>,
}

impl ProductSettings {
    pub fn load(connection: &Connection, key: &[u8; 32], org_id: Id, [url, email, token]: [&str; 3]) -> ApiResult<Self> {
        Ok(Self {
            base_url: crate::app::get_org_setting::<String>(connection, org_id, url)?.unwrap_or_default(),
            email: crate::app::get_org_setting::<String>(connection, org_id, email)?.unwrap_or_default(),
            token: get_org_secret(connection, key, org_id, token)?,
        })
    }

    pub fn has_token(&self) -> bool {
        !self.base_url.trim().is_empty() && self.token.as_deref().is_some_and(|token| !token.is_empty())
    }

    pub fn is_server(&self) -> bool {
        self.email.trim().is_empty() && self.has_token()
    }

    /// A local server never depends on the organization's cloud connection.
    /// A broken cloud link with sufficient grants must still report its own error.
    pub fn reach(self, product: &str, link: impl FnOnce() -> ApiResult<Option<Linked>>) -> ApiResult<Reach> {
        if self.is_server() {
            return Ok(Reach::Server(self));
        }
        let missing = match link()? {
            Some(linked) => {
                let missing = linked.missing(product);
                if missing.is_empty() {
                    return Ok(Reach::Atlassian(linked));
                }
                missing
            }
            None => Vec::new(),
        };
        Ok(Reach::Token { settings: self, missing })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reach {
    Server(ProductSettings),
    Atlassian(Linked),
    Token { settings: ProductSettings, missing: Vec<&'static str> },
}

impl Reach {
    /// The address of the site people open, for links; empty when none is known.
    pub fn site(&self) -> String {
        match self {
            Reach::Server(settings) | Reach::Token { settings, .. } => settings.base_url.trim().trim_end_matches('/').to_string(),
            Reach::Atlassian(linked) => linked.site_url.clone().unwrap_or_default(),
        }
    }
}

#[test]
fn product_connections_keep_server_cloud_and_missing_grants_distinct() {
    for product in ["jira", "confluence"] {
        let local = ProductSettings { base_url: "https://local/".into(), email: String::new(), token: Some("test".into()) };
        assert_eq!(local.reach(product, || panic!("local connection")).unwrap().site(), "https://local");
        let reach = |scopes: Option<&str>| {
            ProductSettings::default()
                .reach(product, || {
                    Ok(scopes.map(|value| Linked { scopes: value.into(), state: AtlassianState::Broken, site_url: None, cloud_id: None }))
                })
                .unwrap()
        };
        assert!(matches!(reach(None), Reach::Token { missing, .. } if missing.is_empty()));
        assert!(matches!(reach(Some("other")), Reach::Token { missing, .. } if !missing.is_empty()));
        assert!(matches!(reach(Some("")), Reach::Atlassian(_)));
    }
}

impl Linked {
    /// The scopes of `product` (`jira`, `confluence`) the app asks for now that the connection was
    /// not granted, in the order the app asks for them. One made before a scope was added lacks it
    /// until an owner connects again; one whose grant named no scopes is taken to have them all.
    /// Scopes only some feature needs (Jira's webhooks) are not counted: see [`Linked::grants`].
    pub fn missing(&self, product: &str) -> Vec<&'static str> {
        SCOPES.iter().copied().filter(|scope| scope.contains(product) && !OPTIONAL_SCOPES.contains(scope) && !self.grants(scope)).collect()
    }

    /// Whether the connection was granted `scope`; one whose grant named no scopes is taken to have
    /// them all.
    pub fn grants(&self, scope: &str) -> bool {
        let mut granted = self.scopes.split_whitespace().peekable();

        granted.peek().is_none() || granted.any(|granted| granted == scope)
    }

    /// Whether the connection was granted every Jira scope the app asks for now.
    pub fn grants_jira(&self) -> bool {
        self.missing("jira").is_empty()
    }

    /// Whether the connection was granted every Confluence scope the app asks for now.
    pub fn grants_confluence(&self) -> bool {
        self.missing("confluence").is_empty()
    }
}

/// The organization's connection, whatever its state; none when it has none.
pub fn linked(connection: &Connection, org_id: Id) -> ApiResult<Option<Linked>> {
    query_one(connection, "SELECT state, cloud_id, site_url, scopes FROM atlassian_connection WHERE org_id = ?1", [org_id], |row| {
        let state: String = row.get(0)?;

        Ok(Linked {
            state: AtlassianState::parse(&state).unwrap_or(AtlassianState::Broken),
            cloud_id: row.get(1)?,
            site_url: row.get(2)?,
            scopes: row.get(3)?,
        })
    })
}

// ---- The token source ----

/// What is stored of a connection that hands out tokens. Not `Debug`: it holds tokens.
struct Stored {
    state: String,
    cloud_id: Option<String>,
    site_url: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    token: Option<String>,
    refresh: Option<String>,
}

impl Stored {
    fn due(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_none_or(|at| at - now < ChronoDuration::seconds(REFRESH_MARGIN_SECONDS))
    }

    /// The access it hands out, or why it hands out none.
    fn access(&self) -> ApiResult<CloudAccess> {
        match AtlassianState::parse(&self.state) {
            Some(AtlassianState::Connected) => {}
            Some(AtlassianState::Choosing) => return Err(ApiError::conflict("An owner still has to choose the Atlassian site of this organization")),
            _ => return Err(broken()),
        }

        match (&self.token, &self.cloud_id, &self.site_url) {
            (Some(token), Some(cloud_id), Some(site_url)) => {
                Ok(CloudAccess { token: token.clone(), cloud_id: cloud_id.clone(), site_url: site_url.clone() })
            }
            _ => Err(broken()),
        }
    }
}

fn not_connected() -> ApiError {
    ApiError::conflict("This organization is not connected to Atlassian")
}

fn broken() -> ApiError {
    ApiError::conflict("The connection to Atlassian has stopped working; an owner of the organization connects it again")
}

fn stored(connection: &Connection, key: &[u8; 32], org_id: Id) -> ApiResult<Option<Stored>> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>)> = query_one(
        connection,
        "SELECT state, cloud_id, site_url, expires_at FROM atlassian_connection WHERE org_id = ?1",
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let Some((state, cloud_id, site_url, expires_at)) = row else { return Ok(None) };

    Ok(Some(Stored {
        state,
        cloud_id,
        site_url,
        expires_at: parse_time(expires_at.as_deref()),
        token: get_org_secret(connection, key, org_id, ACCESS_TOKEN)?,
        refresh: get_org_secret(connection, key, org_id, REFRESH_TOKEN)?,
    }))
}

fn read_stored(app: &App, org_id: Id) -> ApiResult<Stored> {
    app.read(|connection| stored(connection, &app.config.secret_key, org_id))?.ok_or_else(not_connected)
}

/// The organizations whose tokens are being renewed right now, per database. Atlassian takes a
/// refresh token once: two renewals at the same time would see the second refused, and the
/// connection broken for nothing.
type Renewals = HashMap<(PathBuf, Id), Arc<Mutex<()>>>;
static RENEWING: LazyLock<Mutex<Renewals>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn renewal_lock(app: &App, org_id: Id) -> Arc<Mutex<()>> {
    // Nothing is half-done in the map when a holder panics: an entry is there or it is not.
    let mut locks = RENEWING.lock().unwrap_or_else(PoisonError::into_inner);

    locks.entry((app.config.database_path(), org_id)).or_default().clone()
}

/// Waits for the turn of an organization's renewal. The lock guards no data, only whose turn it
/// is, and a renewal's writes are transactions: one that panicked holding it left nothing
/// half-done behind, so the next one takes its turn all the same instead of failing for good.
fn renewal_turn(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks the connection broken for `problem`, while `refresh` (the refresh token that failed, or
/// none) is still the stored one: a reconnect in the meantime stays as it is. Its tokens go; the
/// site and who connected stay, for the owners to see what to connect again.
fn mark_broken(app: &App, org_id: Id, refresh: Option<&str>, problem: &str, detail: &str) -> ApiResult<()> {
    app.db.write(|tx| {
        let state: Option<String> = query_one(tx, "SELECT state FROM atlassian_connection WHERE org_id = ?1", [org_id], |row| row.get(0))?;

        if state.as_deref() != Some(AtlassianState::Connected.as_str())
            || get_org_secret(tx, &app.config.secret_key, org_id, REFRESH_TOKEN)?.as_deref() != refresh
        {
            return Ok(());
        }

        tx.execute(
            "UPDATE atlassian_connection SET state = ?2, problem = ?3, problem_detail = ?4, problem_at = ?5, expires_at = NULL WHERE org_id = ?1",
            (org_id, AtlassianState::Broken.as_str(), problem, detail, now_iso()),
        )?;
        clear_org_secret(tx, org_id, ACCESS_TOKEN)?;
        clear_org_secret(tx, org_id, REFRESH_TOKEN)?;
        // Nobody did this: Atlassian stopped renewing the access.
        audit::record(tx, &Actor::system("Atlassian"), org_id, AuditKind::AtlassianBroken, Target::new("site", None, ""), json!({ "problem": problem }))?;

        Ok(())
    })
}

/// Renews the access of a connection read under its renewal lock, and answers the access that
/// holds after it.
fn renew(app: &App, org_id: Id, found: Stored) -> ApiResult<CloudAccess> {
    found.access()?;
    let now = Utc::now();

    let Some(refresh) = found.refresh.clone() else {
        // Nothing renews it: good until it runs out, then the connection is of no use.
        if found.expires_at.is_none_or(|at| at <= now) {
            mark_broken(app, org_id, None, "expired", "")?;
            return Err(broken());
        }

        return found.access();
    };

    let grant = match token_grant(app, json!({ "grant_type": "refresh_token", "refresh_token": refresh }))? {
        Ok(grant) => grant,
        Err(refusal) if refuses_refresh_token(&refusal) => {
            tracing::warn!("Atlassian refused to renew the access of organization {org_id} ({})", refusal.code);
            mark_broken(app, org_id, Some(&refresh), "refused", &refusal.description)?;

            return Err(broken());
        }
        Err(refusal) => {
            tracing::warn!("Atlassian did not renew the access of organization {org_id} ({})", refusal.code);
            return Err(ApiError::upstream("Atlassian did not renew the access; try again later"));
        }
    };

    let renewed = app.db.write(|tx| {
        // Only over the refresh token that was traded: a reconnect or a disconnect in the meantime
        // wins, and nothing it removed comes back.
        let state: Option<String> = query_one(tx, "SELECT state FROM atlassian_connection WHERE org_id = ?1", [org_id], |row| row.get(0))?;

        if state.as_deref() != Some(AtlassianState::Connected.as_str())
            || get_org_secret(tx, &app.config.secret_key, org_id, REFRESH_TOKEN)?.as_deref() != Some(refresh.as_str())
        {
            return Ok(false);
        }

        set_org_secret(tx, &app.config.secret_key, org_id, ACCESS_TOKEN, &grant.access_token)?;

        // Atlassian rotates refresh tokens; one that brings none leaves the old one standing.
        if let Some(rotated) = &grant.refresh_token {
            set_org_secret(tx, &app.config.secret_key, org_id, REFRESH_TOKEN, rotated)?;
        }

        tx.execute(
            "UPDATE atlassian_connection SET expires_at = ?2, refreshed_at = ?3, scopes = CASE WHEN ?4 = '' THEN scopes ELSE ?4 END WHERE org_id = ?1",
            (org_id, at(grant.expires_in), now_iso(), &grant.scope),
        )?;

        Ok(true)
    })?;

    if renewed {
        Ok(CloudAccess { token: grant.access_token, cloud_id: found.cloud_id.unwrap_or_default(), site_url: found.site_url.unwrap_or_default() })
    } else {
        read_stored(app, org_id)?.access()
    }
}

/// The organization's access to Atlassian Cloud, renewed first when less than five minutes are
/// left. Atlassian is asked outside any write, one renewal of an organization at a time. An error
/// when the organization is not connected, or its connection stopped working.
pub fn access(app: &App, org_id: Id) -> ApiResult<CloudAccess> {
    let found = read_stored(app, org_id)?;
    found.access()?;

    if !found.due(Utc::now()) {
        return found.access();
    }

    let lock = renewal_lock(app, org_id);
    let _renewing = renewal_turn(&lock);
    // Another request may have renewed it, or an owner disconnected, while this one waited.
    let found = read_stored(app, org_id)?;

    if !found.due(Utc::now()) {
        return found.access();
    }

    renew(app, org_id, found)
}

/// The access after Atlassian answered 401 to `rejected`: renewed now, whatever its expiry says,
/// unless another request has renewed it since.
pub fn access_after_rejection(app: &App, org_id: Id, rejected: &str) -> ApiResult<CloudAccess> {
    let lock = renewal_lock(app, org_id);
    let _renewing = renewal_turn(&lock);
    let found = read_stored(app, org_id)?;

    if found.token.as_deref().is_some_and(|token| token != rejected) {
        return found.access();
    }

    renew(app, org_id, found)
}

// ---- Deliveries of Jira's webhooks (TEAM-57) ----

/// The one answer to a delivery whose token does not hold, whatever is wrong with it: missing,
/// malformed, of another algorithm, signed with another secret, run out, or for another app.
pub const NOT_SIGNED: &str = "The delivery is not signed by this instance's Atlassian app";
/// A token longer than this is not read at all.
const MAX_DELIVERY_TOKEN_BYTES: usize = 8 * 1024;
/// How far the clocks of Atlassian and this machine may disagree.
const DELIVERY_LEEWAY_SECONDS: f64 = 60.0;

/// What a delivery of a dynamic webhook of Jira says of itself once its token holds: the cloud id
/// of the site it comes from, from the token's signed claims; none when the token names no site.
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub cloud_id: Option<String>,
}

/// Checks the `Authorization` header of a delivery of one of Jira's dynamic webhooks.
///
/// Atlassian signs a delivery to an OAuth 2.0 app with a JWT in `Authorization: Bearer`, made with
/// the app's client secret. Its documentation says no more than that. What the token holds was
/// observed in real deliveries (n8n's Jira trigger verifies the same): HS256, `iss` the app's
/// client id, `exp` and `iat`, and the site as `context.cloudId`; no `qsh`. The body is not
/// signed, so nothing but the site is taken from the token, and the body is only a hint.
pub fn verify_delivery(app: &App, authorization: Option<&str>) -> ApiResult<Delivery> {
    // The scheme's name is not case-sensitive.
    let token = authorization.map(str::trim).and_then(|header| header.split_once(' ')).filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")).map(|(_, token)| token.trim());
    let (client_id, secret) = app.read(|connection| {
        Ok((get_setting::<String>(connection, CLIENT_ID_SETTING)?.unwrap_or_default(), get_secret(connection, &app.config.secret_key, CLIENT_SECRET)?))
    })?;
    let now = Utc::now().timestamp() as f64;

    match (token, secret) {
        (Some(token), Some(secret)) => check_delivery(token, &client_id, &secret, now)
            .map(|cloud_id| Delivery { cloud_id })
            .ok_or_else(|| ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "bad_signature", NOT_SIGNED)),
        _ => Err(ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "bad_signature", NOT_SIGNED)),
    }
}

/// The site a delivery's token names, when the token holds at `now` (seconds since the epoch);
/// `None` when it does not. Only HS256 is taken, decided by the header before anything is
/// computed: `none` and every other algorithm are refused, whatever the signature is.
fn check_delivery(token: &str, client_id: &str, secret: &str, now: f64) -> Option<Option<String>> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    if token.len() > MAX_DELIVERY_TOKEN_BYTES || client_id.is_empty() || secret.is_empty() {
        return None;
    }

    let mut parts = token.split('.');
    let (header_part, claims_part, signature_part) = (parts.next()?, parts.next()?, parts.next()?);

    if parts.next().is_some() {
        return None;
    }

    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header_part).ok()?).ok()?;

    if header.get("alg").and_then(Value::as_str) != Some("HS256") {
        return None;
    }

    let signature = URL_SAFE_NO_PAD.decode(signature_part).ok()?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;

    mac.update(header_part.as_bytes());
    mac.update(b".");
    mac.update(claims_part.as_bytes());
    // In constant time.
    mac.verify_slice(&signature).ok()?;

    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims_part).ok()?).ok()?;

    if !claims.is_object() || claims.get("exp")?.as_f64()? + DELIVERY_LEEWAY_SECONDS < now {
        return None;
    }

    for not_before in ["iat", "nbf"] {
        if let Some(value) = claims.get(not_before) {
            if value.as_f64()? > now + DELIVERY_LEEWAY_SECONDS {
                return None;
            }
        }
    }

    if claims.get("iss").and_then(Value::as_str) != Some(client_id) {
        return None;
    }

    Some(claims["context"]["cloudId"].as_str().and_then(clean_cloud_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token as Atlassian makes one, with this header and these claims, signed with `secret`.
    fn token(header: &Value, claims: &Value, secret: &str) -> String {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine;
        use hmac::{Hmac, Mac};
        use sha2::Sha256;

        let signed = format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();

        mac.update(signed.as_bytes());

        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    }

    const NOW: f64 = 1_800_000_000.0;

    fn claims() -> Value {
        json!({ "iss": "client-1", "iat": NOW as i64 - 5, "exp": NOW as i64 + 180, "context": { "cloudId": "cloud-acme" } })
    }

    fn hs256() -> Value {
        json!({ "alg": "HS256", "typ": "JWT" })
    }

    #[test]
    fn a_delivery_signed_with_the_client_secret_names_its_site() {
        assert_eq!(check_delivery(&token(&hs256(), &claims(), "secret-1"), "client-1", "secret-1", NOW), Some(Some("cloud-acme".to_string())));

        // Valid, but naming no site, or one that cannot be a cloud id: nobody's.
        let mut no_site = claims();
        no_site.as_object_mut().unwrap().remove("context");
        assert_eq!(check_delivery(&token(&hs256(), &no_site, "secret-1"), "client-1", "secret-1", NOW), Some(None));

        let mut odd_site = claims();
        odd_site["context"]["cloudId"] = json!("../other");
        assert_eq!(check_delivery(&token(&hs256(), &odd_site, "secret-1"), "client-1", "secret-1", NOW), Some(None));
    }

    #[test]
    fn a_forged_or_tampered_token_is_refused() {
        let good = token(&hs256(), &claims(), "secret-1");

        assert_eq!(check_delivery(&token(&hs256(), &claims(), "secret-2"), "client-1", "secret-1", NOW), None);

        // Other claims under the signature of the first.
        let mut other = claims();
        other["context"]["cloudId"] = json!("cloud-other");
        let forged_claims = {
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(other.to_string())
        };
        let mut parts: Vec<&str> = good.split('.').collect();
        parts[1] = &forged_claims;
        assert_eq!(check_delivery(&parts.join("."), "client-1", "secret-1", NOW), None);

        for broken in ["", "a.b", "a.b.c.d", "not a token", &format!("{good}x"), &good.replacen('.', "", 1)] {
            assert_eq!(check_delivery(broken, "client-1", "secret-1", NOW), None, "{broken}");
        }

        // Nothing to check against: refused even when the token agrees with the empty value.
        assert_eq!(check_delivery(&token(&hs256(), &claims(), ""), "client-1", "", NOW), None);
        let mut no_issuer = claims();
        no_issuer["iss"] = json!("");
        assert_eq!(check_delivery(&token(&hs256(), &no_issuer, "secret-1"), "", "secret-1", NOW), None);

        // Too long to be read, even signed and valid otherwise.
        let mut padded = claims();
        padded["pad"] = json!("x".repeat(MAX_DELIVERY_TOKEN_BYTES));
        assert_eq!(check_delivery(&token(&hs256(), &padded, "secret-1"), "client-1", "secret-1", NOW), None);
    }

    #[test]
    fn only_hs256_is_taken_whatever_the_signature() {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine;

        // `none` with no signature at all.
        let unsigned = format!("{}.{}.", URL_SAFE_NO_PAD.encode(json!({ "alg": "none" }).to_string()), URL_SAFE_NO_PAD.encode(claims().to_string()));
        assert_eq!(check_delivery(&unsigned, "client-1", "secret-1", NOW), None);

        // Headers of other algorithms (or none) whose signature is a correct HS256 one with the
        // secret: only the header's algorithm refuses them.
        for header in [json!({ "alg": "none" }), json!({ "alg": "HS512" }), json!({ "alg": "RS256" }), json!({ "alg": "hs256" }), json!({ "typ": "JWT" })] {
            assert_eq!(check_delivery(&token(&header, &claims(), "secret-1"), "client-1", "secret-1", NOW), None, "{header}");
        }
    }

    #[test]
    fn a_token_that_ran_out_or_is_not_for_this_app_is_refused() {
        let with = |change: &dyn Fn(&mut Value)| {
            let mut claims = claims();
            change(&mut claims);
            check_delivery(&token(&hs256(), &claims, "secret-1"), "client-1", "secret-1", NOW)
        };

        assert_eq!(with(&|claims| claims["exp"] = json!(NOW as i64 - 61)), None);
        // Within what the clocks may disagree by.
        assert!(with(&|claims| claims["exp"] = json!(NOW as i64 - 30)).is_some());
        assert_eq!(with(&|claims| { claims.as_object_mut().unwrap().remove("exp"); }), None);
        assert_eq!(with(&|claims| claims["exp"] = json!("never")), None);
        assert_eq!(with(&|claims| claims["iat"] = json!(NOW as i64 + 3600)), None);
        assert_eq!(with(&|claims| claims["nbf"] = json!(NOW as i64 + 3600)), None);
        assert_eq!(with(&|claims| claims["iss"] = json!("client-2")), None);
        assert_eq!(with(&|claims| { claims.as_object_mut().unwrap().remove("iss"); }), None);
    }

    #[test]
    fn a_site_is_an_https_host_and_a_cloud_id_fits_into_an_address() {
        assert_eq!(clean_site_url(" https://acme.atlassian.net/ ").as_deref(), Some("https://acme.atlassian.net"));
        assert_eq!(clean_site_url("http://acme.atlassian.net"), None);
        assert_eq!(clean_site_url("javascript:alert(1)"), None);
        assert_eq!(clean_site_url("https://acme.atlassian.net/wiki?x=1"), None);
        assert_eq!(clean_cloud_id("8594f221-9797-5f78-1fa4-485e198d7cd0").as_deref(), Some("8594f221-9797-5f78-1fa4-485e198d7cd0"));
        assert_eq!(clean_cloud_id("../etc"), None);
        assert_eq!(clean_cloud_id(""), None);
    }

    #[test]
    fn only_a_refusal_of_the_refresh_token_breaks_the_connection() {
        let refusal = |code: &str, description: &str| Refusal { code: code.to_string(), description: description.to_string() };

        assert!(refuses_refresh_token(&refusal("invalid_grant", "Unknown or invalid refresh token.")));
        assert!(refuses_refresh_token(&refusal("unauthorized_client", "refresh_token is invalid")));
        assert!(!refuses_refresh_token(&refusal("unauthorized_client", "")));
        assert!(!refuses_refresh_token(&refusal("unauthorized_client", "Unauthorized grant type: refresh_token")));
        assert!(!refuses_refresh_token(&refusal("invalid_client", "refresh_token is invalid")));
        assert!(!refuses_refresh_token(&refusal("", "")));
    }

    #[test]
    fn the_app_asks_for_what_sending_changes_to_jira_needs() {
        // Versions and components, a board's configuration and features, and ranking: what an API
        // token reached with its account's rights, and Atlassian's reference puts behind these.
        for scope in ["manage:jira-project", "read:board-scope.admin:jira-software", "write:issue:jira-software", "write:sprint:jira-software"] {
            assert!(SCOPES.contains(&scope), "{scope}");
        }
    }

    #[test]
    fn the_app_asks_for_what_the_confluence_client_reads_and_writes() {
        // The spaces, the pages with their bodies, and a new version of a page (TEAM-58).
        for scope in ["read:confluence-space.summary", "read:confluence-content.summary", "read:confluence-content.all", "write:confluence-content"] {
            assert!(SCOPES.contains(&scope), "{scope}");
        }
    }

    #[test]
    fn a_grant_made_before_a_scope_was_added_names_what_it_lacks_per_product() {
        let linked = |scopes: &str| Linked { state: AtlassianState::Connected, cloud_id: None, site_url: None, scopes: scopes.to_string() };
        let without = |left_out: &[&str]| SCOPES.iter().filter(|scope| !left_out.contains(scope)).copied().collect::<Vec<_>>().join(" ");

        let earlier = linked(&without(&["write:confluence-content"]));

        assert_eq!(earlier.missing("confluence"), vec!["write:confluence-content"]);
        assert!(earlier.grants_jira() && !earlier.grants_confluence());

        let older = linked(&without(&["manage:jira-project", "write:confluence-content"]));

        assert_eq!(older.missing("jira"), vec!["manage:jira-project"]);
        assert!(!older.grants_jira());

        // Everything granted, or a grant that named nothing: nothing lacks.
        assert!(linked(&SCOPES.join(" ")).missing("confluence").is_empty());
        assert!(linked("").missing("jira").is_empty() && linked("").grants_confluence());
    }

    #[test]
    fn a_grant_made_before_jiras_webhooks_still_reaches_jira() {
        let linked = |scopes: &str| Linked { state: AtlassianState::Connected, cloud_id: None, site_url: None, scopes: scopes.to_string() };
        let before_webhooks = linked(&SCOPES.iter().filter(|scope| **scope != WEBHOOK_SCOPE).copied().collect::<Vec<_>>().join(" "));

        // The consent asks for it ...
        assert!(SCOPES.contains(&WEBHOOK_SCOPE));
        // ... but a grant without it lacks nothing Jira needs: only the webhooks wait for a reconnect.
        assert!(before_webhooks.missing("jira").is_empty() && before_webhooks.grants_jira());
        assert!(!before_webhooks.grants(WEBHOOK_SCOPE));
        assert!(linked(&SCOPES.join(" ")).grants(WEBHOOK_SCOPE));
        assert!(linked("").grants(WEBHOOK_SCOPE));
    }

    #[test]
    fn a_renewal_that_panicked_does_not_hold_up_the_next_ones() {
        let directory = std::env::temp_dir().join(format!("team-hub-atlassian-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let app = App::new(crate::Config::for_tests(directory.clone()), Vec::new()).expect("the application starts");

        app.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, connected_at)
                     VALUES (1, 'connected', 'cloud-acme', 'https://acme.atlassian.net', ?1)",
                    [now_iso()],
                )?;
                set_org_secret(tx, &app.config.secret_key, 1, ACCESS_TOKEN, "at-2")
            })
            .expect("a connection");

        // A renewal panics while it is organization 1's turn.
        let holder = app.clone();
        let panicked = std::thread::spawn(move || {
            let lock = renewal_lock(&holder, 1);
            let _turn = lock.lock();
            panic!("a renewal went wrong");
        })
        .join();

        assert!(panicked.is_err());
        assert!(renewal_lock(&app, 1).is_poisoned());

        // The next one still gets its turn, and finds the token renewed by another request since.
        let access = access_after_rejection(&app, 1, "at-1").unwrap_or_else(|error| panic!("{}", error.message));

        assert_eq!((access.token.as_str(), access.cloud_id.as_str()), ("at-2", "cloud-acme"));

        let _ = std::fs::remove_dir_all(&directory);
    }
}
