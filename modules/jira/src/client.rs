//! Talking to Jira's REST API: v3 on Jira Cloud, v2 on Jira Server and Data Center, and the
//! agile API for boards and sprints. Everything here blocks on the network: call it from a
//! plain thread or `spawn_blocking`, never from the worker pool.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use base64::Engine;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use hub_app::app::get_org_setting;
use hub_app::outbound::{self, Outbound};
use hub_app::secrets::get_org_secret;
use hub_app::services::atlassian::{self, CloudAccess};
use hub_app::{ApiError, ApiResult, App};
use hub_core::{AtlassianState, Id};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::remote::{
    self, Fields, RemoteAttachment, RemoteComment, RemoteComponent, RemoteHistory, RemoteSprint, RemoteStatus, RemoteType, RemoteUser, RemoteVersion, RemoteWorklog,
};

pub const BASE_URL_SETTING: &str = "jira:base_url";
pub const EMAIL_SETTING: &str = "jira:email";
pub const TOKEN_SECRET: &str = "jira.token";

pub const PAGE_SIZE: usize = 50;
const TRIES: u32 = 4;
const BACKOFF: Duration = Duration::from_millis(300);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long a file of Jira's may take to come, its whole body included (ureq's `timeout_global`
/// counts the reading of the body too): a file of 25 MB over a slow link takes longer than an answer.
const FILE_TIMEOUT: Duration = Duration::from_secs(600);
/// How many redirects a download of a file follows, each on the client's own address.
const FILE_REDIRECTS: usize = 5;
const MAX_ANSWER_BYTES: u64 = 128 * 1024 * 1024;
/// More pages than any listing has; ends the loop should a server page in circles.
const MAX_PAGES: usize = 2000;

pub const REJECTED: &str = "Jira rejected the token";
/// Why a file of Jira's did not come: the time a read may spend on Jira's files ran out.
pub const OUT_OF_TIME: &str = "the time a read may spend on Jira's files ran out";

pub const NOT_SET_UP: &str = "Connect the organization to Atlassian Cloud, or set the Jira address and token first";

/// The organization's Atlassian connection was made again, to another site, while a client of the
/// old one was at work.
const OTHER_SITE_NOW: &str = "The organization's Atlassian connection now reaches another site; start again";

/// The code of an error that says nothing about what was asked for: Jira rejected the token,
/// kept refusing or failing, or could not be reached. Any other request at that moment would
/// have ended the same way, so an import does not go on to the next issue.
pub const NOT_ANSWERED: &str = "jira_not_answered";
/// The code of an error for a file whose body broke off while it came, not for want of time: Jira
/// answered, and the next file may come.
pub const BROKE_OFF: &str = "jira_broke_off";

fn not_answered(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, NOT_ANSWERED, message)
}

/// The code of an error of a call that creates something: Jira may have created it all the same.
pub const AMBIGUOUS: &str = "jira_ambiguous";

/// The code of an error of a change to something Jira does not have.
pub const NOT_THERE: &str = "jira_not_there";

/// What Jira says to a call that finds nothing at the address of the settings.
const NOT_FOUND: &str = "Jira has nothing at that address; check the address and the project key";
/// The same through the organization's Atlassian connection, where nobody typed an address.
const NOT_ON_SITE: &str = "Jira on the connected Atlassian site does not have that project or issue, or does not show it to the account that connected";

/// The first call to a site through the organization's Atlassian connection found nothing:
/// Atlassian answers so for a site without Jira, and nobody typed an address.
fn no_jira_on(site: &str) -> ApiError {
    ApiError::upstream(format!("The connected Atlassian site {site} has no Jira; add Jira to that site, or connect a site that has it"))
}

/// A file's name as it is sent to Jira.
pub fn file_name(name: &str) -> String {
    name.chars().map(|character| if character.is_control() || matches!(character, '"' | '\\') { '_' } else { character }).collect()
}

fn ambiguous(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, AMBIGUOUS, message)
}

fn unreached(error: ureq::Error) -> ApiError {
    outbound::refusal(&error).unwrap_or_else(|| not_answered(format!("Could not reach Jira: {error}")))
}

/// Jira's words for what was wrong, those about single fields included.
fn complaint(answer: &Value) -> Option<String> {
    let general = items(&answer["errorMessages"]).iter().filter_map(|message| message.as_str().map(String::from));
    let fields = answer["errors"].as_object().into_iter().flatten().filter_map(|(field, message)| Some(format!("{field}: {}", message.as_str()?)));
    let all: Vec<String> = general.chain(fields).filter(|message| !message.trim().is_empty()).collect();

    (!all.is_empty()).then(|| all.join("; "))
}

/// Where a redirect from `from` to `location` leads: `location` itself when it is a whole address,
/// else read against `from`.
fn redirected(from: &str, location: &str) -> String {
    let location = location.trim();
    let absolute = location
        .split_once("://")
        .is_some_and(|(scheme, _)| !scheme.is_empty() && scheme.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')));

    if absolute {
        return location.to_string();
    }

    let scheme = from.split_once("://").map_or("https", |(scheme, _)| scheme);

    if let Some(rest) = location.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }

    let after_scheme = from.split_once("://").map_or(from, |(_, rest)| rest);
    let host_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let host = &after_scheme[..host_end];

    if location.starts_with('/') {
        return format!("{scheme}://{host}{location}");
    }

    let path = after_scheme[host_end..].split(['?', '#']).next().unwrap_or("");
    let directory = &path[..path.rfind('/').map_or(0, |index| index + 1)];
    let directory = if directory.is_empty() { "/" } else { directory };

    format!("{scheme}://{host}{directory}{location}")
}

/// A value of a query, percent-encoded whole.
fn percent(value: &str) -> String {
    value.bytes().fold(String::with_capacity(value.len()), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }

        out
    })
}

enum Payload<'a> {
    None,
    Json(&'a Value),
    File { kind: String, bytes: Vec<u8> },
}

struct Call<'a> {
    method: &'static str,
    path: &'a str,
    query: &'a [(&'a str, String)],
    body: Payload<'a>,
    /// Asked twice it would be there twice.
    creates: bool,
    /// In English whatever the language of the account.
    english: bool,
}

/// An issue Jira has just created.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedIssue {
    pub id: String,
    pub key: String,
    pub self_url: String,
}

/// A step of a workflow an issue can take now.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTransition {
    pub id: String,
    pub to: String,
}

/// One of the app's dynamic webhooks as Jira lists it (TEAM-57).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteWebhook {
    pub id: i64,
    pub url: String,
    pub jql: String,
    /// When it runs out; none when Jira does not say in a way that can be read.
    pub expires: Option<DateTime<Utc>>,
}

/// A dynamic webhook to register: the JQL filter of its issue events, and the events.
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookSpec {
    pub jql: String,
    pub events: Vec<&'static str>,
}

/// When a webhook runs out, as Jira writes it: `2019-06-01T12:42:30.000+0000` in its reference,
/// and milliseconds since the epoch in places.
pub fn webhook_expiry(value: &Value) -> Option<DateTime<Utc>> {
    match value {
        Value::String(text) => remote::moment(text),
        Value::Number(number) => number.as_i64().and_then(DateTime::from_timestamp_millis),
        _ => None,
    }
}

/// The name of the property an issue created from here carries in Jira.
pub const REFERENCE: &str = "teamhub.ref";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub base_url: String,
    pub email: String,
    pub token: Option<String>,
}

/// The Jira connection of one organization: each brings its own site and token.
pub fn load_settings(connection: &Connection, key: &[u8; 32], org_id: Id) -> ApiResult<Settings> {
    Ok(Settings {
        base_url: get_org_setting::<String>(connection, org_id, BASE_URL_SETTING)?.unwrap_or_default(),
        email: get_org_setting::<String>(connection, org_id, EMAIL_SETTING)?.unwrap_or_default(),
        token: get_org_secret(connection, key, org_id, TOKEN_SECRET)?,
    })
}

impl Settings {
    /// An address and a personal access token without an e-mail: Jira Server or Data Center,
    /// which keeps its own address and token whatever the organization's Atlassian connection.
    pub fn is_server(&self) -> bool {
        !self.base_url.trim().is_empty() && self.email.trim().is_empty() && self.token.as_deref().is_some_and(|token| !token.is_empty())
    }

    fn has_token(&self) -> bool {
        !self.base_url.trim().is_empty() && self.token.as_deref().is_some_and(|token| !token.is_empty())
    }
}

/// How an organization's Jira is reached (TEAM-56).
#[derive(Debug, Clone, PartialEq)]
pub enum Reach {
    /// Jira Server or Data Center: its address and a personal access token.
    Server(Settings),
    /// Jira Cloud through the organization's Atlassian connection, whatever its state: one that
    /// stopped working, or waits for an owner to pick a site, is an error, never the API token.
    Atlassian(atlassian::Linked),
    /// Jira Cloud with its address, an e-mail and an API token, as long as the organization is not
    /// connected to Atlassian, or its connection was granted less of Jira than the app asks for
    /// now (`missing`, made before a scope was added: Jira would reject what needs it, so an owner
    /// connects again to grant it); or nothing set up yet.
    Token { settings: Settings, missing: Vec<&'static str> },
}

pub fn reach(connection: &Connection, key: &[u8; 32], org_id: Id) -> ApiResult<Reach> {
    let settings = load_settings(connection, key, org_id)?;

    if settings.is_server() {
        return Ok(Reach::Server(settings));
    }

    Ok(match atlassian::linked(connection, org_id)? {
        Some(linked) if linked.grants_jira() => Reach::Atlassian(linked),
        Some(linked) => Reach::Token { settings, missing: linked.missing("jira") },
        None => Reach::Token { settings, missing: Vec::new() },
    })
}

/// What a connection granted less of Jira than the app asks for now answers instead of going
/// through: the scopes an owner grants by connecting again.
pub fn reconnect_to_grant(missing: &[&str]) -> ApiError {
    ApiError::conflict(format!("Reconnect to Atlassian to grant what Jira needs now: {}", missing.join(", ")))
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

/// A client for the organization's Jira. Through its Atlassian connection the access token is
/// read (and renewed when it is about to run out) here, outside any transaction: call it from a
/// thread that may block, never inside `app.read` or a write.
pub fn connect(app: &App, org_id: Id) -> ApiResult<Client> {
    match app.read(|connection| reach(connection, &app.config.secret_key, org_id))? {
        // Without a token of its own, a connection that lacks scopes says so rather than "set the
        // address and token".
        Reach::Token { settings, missing } if !settings.has_token() && !missing.is_empty() => Err(reconnect_to_grant(&missing)),
        Reach::Server(settings) | Reach::Token { settings, .. } => Client::new(&settings, &app.config.outbound),
        Reach::Atlassian(_) => Client::through_atlassian(app, org_id, &atlassian::access(app, org_id)?),
    }
}

fn host_of(authority: &str) -> &str {
    match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    }
}

fn is_loopback(base_url: &str) -> bool {
    let authority = base_url.split_once("://").map_or("", |(_, rest)| rest).split('/').next().unwrap_or("");

    matches!(host_of(authority), "127.0.0.1" | "localhost")
}

/// Scheme, host and port: what decides which server a token is sent to.
pub fn origin(base_url: &str) -> String {
    let (scheme, rest) = base_url.split_once("://").unwrap_or(("", base_url));

    format!("{}://{}", scheme.to_lowercase(), rest.split('/').next().unwrap_or("").to_lowercase())
}

/// The address without a trailing slash. Only `https://` is accepted, so the token never
/// crosses the network in the clear; plain `http://` is for this machine only.
pub fn clean_base_url(text: &str) -> ApiResult<String> {
    let url = text.trim().trim_end_matches('/');
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(ApiError::bad_request("The Jira address must start with https://"));
    };
    let authority = rest.split('/').next().unwrap_or("");
    let malformed = authority.is_empty()
        || authority.contains('@')
        || url.contains(|character: char| character.is_whitespace() || character.is_control() || matches!(character, '?' | '#'));

    if malformed {
        return Err(ApiError::bad_request("That does not look like a Jira address, e.g. https://example.atlassian.net"));
    }

    match scheme.to_lowercase().as_str() {
        "https" => Ok(url.to_string()),
        "http" if is_loopback(url) => Ok(url.to_string()),
        _ => Err(ApiError::bad_request("The Jira address must start with https://")),
    }
}

/// `Basic` with the e-mail for Jira Cloud, `Bearer` for a personal access token.
pub fn authorization(email: &str, token: &str) -> String {
    if email.trim().is_empty() {
        format!("Bearer {token}")
    } else {
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{token}", email.trim())))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerInfo {
    pub cloud: bool,
    pub version: String,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteProject {
    pub key: String,
    pub name: String,
}

/// A project's configuration: what an import creates before the first issue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteProjectDetail {
    pub key: String,
    pub name: String,
    pub description: String,
    pub lead: Option<RemoteUser>,
    pub types: Vec<RemoteType>,
    pub components: Vec<RemoteComponent>,
    pub versions: Vec<RemoteVersion>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteBoard {
    pub id: String,
    pub name: String,
    pub scrum: bool,
    /// Of a team-managed project: what it is shows in whether it has sprints.
    pub simple: bool,
}

/// Where a search continues: a token on Cloud, an offset on Server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchCursor {
    pub token: Option<String>,
    pub start: usize,
    pub done: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchPage {
    pub issues: Vec<Value>,
    /// How many issues the search matches, where the server says.
    pub total: Option<i64>,
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// How a client signs its requests.
enum Auth {
    /// The header made of the address's token from the Jira settings.
    Fixed(String),
    /// The organization's Atlassian connection: its access token, asked for before each request
    /// (renewed when it is about to run out) and renewed once when Jira rejects it.
    Atlassian { app: App, org_id: Id, cloud_id: String },
}

pub struct Client {
    agent: ureq::Agent,
    /// Where the API is: the site itself, or `…/ex/jira/{cloud id}` through Atlassian.
    base: String,
    /// The site's address as people open it, for links.
    site: String,
    auth: Auth,
    pub cloud: bool,
    /// The time zone of the account behind the token, when Jira names one that can be used: it
    /// is the zone Jira reads an absolute date of a JQL query in.
    pub time_zone: Option<Tz>,
    /// When Jira says it is (`serverInfo.serverTime`), as an instant, from the last `detect`.
    /// None when Jira does not say.
    pub server_time: Option<DateTime<Utc>>,
    /// The account behind the token, from the last `detect`.
    pub account: Option<String>,
}

impl Client {
    /// Requests go only where `outbound` lets them: never to the server's own network unless the
    /// operator allows it, whatever address the settings hold.
    pub fn new(settings: &Settings, outbound: &Outbound) -> ApiResult<Self> {
        let token = settings.token.as_deref().filter(|token| !token.is_empty());
        let (false, Some(token)) = (settings.base_url.is_empty(), token) else {
            return Err(ApiError::conflict(NOT_SET_UP));
        };
        let base = clean_base_url(&settings.base_url)?;

        // An e-mail means Jira Cloud; `detect` settles it by asking the server.
        Ok(Self::at(base.clone(), base, Auth::Fixed(authorization(&settings.email, token)), !settings.email.trim().is_empty(), outbound))
    }

    /// Jira Cloud through the organization's Atlassian connection: the API at
    /// `…/ex/jira/{cloud id}` with the connection's token, links to the site.
    pub fn through_atlassian(app: &App, org_id: Id, access: &CloudAccess) -> ApiResult<Self> {
        let base = clean_base_url(&atlassian::api_base(app, "jira", &access.cloud_id))?;
        let site = access.site_url.trim().trim_end_matches('/').to_string();

        Ok(Self::at(base, site, Auth::Atlassian { app: app.clone(), org_id, cloud_id: access.cloud_id.clone() }, true, &app.config.outbound))
    }

    /// Every connection, redirects and file downloads included, is checked by `outbound`.
    fn at(base: String, site: String, auth: Auth, cloud: bool, outbound: &Outbound) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(base.starts_with("https://"))
            .timeout_global(Some(TIMEOUT))
            .user_agent("team-hub");

        Self { agent: outbound.agent(config), base, site, auth, cloud, time_zone: None, server_time: None, account: None }
    }

    /// Where the API is.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The site's address as people open it: what browse links and a project's stored address
    /// are made of. Through Atlassian it is not where the API is.
    pub fn site(&self) -> &str {
        &self.site
    }

    /// Whether the organization's Jira is still reached the way this client reaches it: a client
    /// kept for a while is not used once the organization is connected to Atlassian, connected to
    /// another site, or given another address or token.
    pub fn still_current(&self, app: &App, org_id: Id) -> ApiResult<bool> {
        let now = app.read(|connection| reach(connection, &app.config.secret_key, org_id))?;

        Ok(match (&self.auth, now) {
            (Auth::Atlassian { cloud_id, .. }, Reach::Atlassian(linked)) => {
                linked.state == AtlassianState::Connected && linked.cloud_id.as_deref() == Some(cloud_id.as_str())
            }
            (Auth::Fixed(header), Reach::Server(settings) | Reach::Token { settings, .. }) => {
                let token = settings.token.as_deref().unwrap_or_default();

                clean_base_url(&settings.base_url).is_ok_and(|base| base == self.base) && authorization(&settings.email, token) == *header
            }
            _ => false,
        })
    }

    /// The `Authorization` header of the next request.
    fn authorization(&self) -> ApiResult<String> {
        match &self.auth {
            Auth::Fixed(header) => Ok(header.clone()),
            Auth::Atlassian { app, org_id, cloud_id } => Ok(format!("Bearer {}", Self::same_site(atlassian::access(app, *org_id), cloud_id)?.token)),
        }
    }

    /// The header to try once more with after Jira rejected `rejected`; none when there is
    /// nothing to renew.
    fn renewed(&self, rejected: &str) -> ApiResult<Option<String>> {
        let Auth::Atlassian { app, org_id, cloud_id } = &self.auth else { return Ok(None) };
        let token = rejected.strip_prefix("Bearer ").unwrap_or(rejected);
        let access = Self::same_site(atlassian::access_after_rejection(app, *org_id, token), cloud_id)?;

        Ok(Some(format!("Bearer {}", access.token)))
    }

    /// The connection's access, as long as it still reaches the site this client was made for.
    /// Whatever stops it says nothing about the request: no other request would get through.
    fn same_site(found: ApiResult<CloudAccess>, cloud_id: &str) -> ApiResult<CloudAccess> {
        let access = found.map_err(|error| not_answered(error.message))?;

        if access.cloud_id != cloud_id {
            return Err(not_answered(OTHER_SITE_NOW));
        }

        Ok(access)
    }

    fn api(&self) -> &'static str {
        if self.cloud {
            "/rest/api/3"
        } else {
            "/rest/api/2"
        }
    }

    /// One request, answered with its status and, where there is one, Jira's JSON. 429 and 5xx
    /// are tried again after a pause (the one Jira asks for, when it does); every other status
    /// is final. What creates something is not tried again after a 5xx: Jira may have created it.
    fn exchange(&self, call: &Call<'_>) -> ApiResult<(u16, Value)> {
        let mut address = format!("{}{}", self.base, call.path);
        let mut pause = BACKOFF;
        let mut last_status = 0;
        // Through Atlassian a rejected token is renewed once a call: a token that has just run out
        // does not end a long import, and one rejected again is not renewed in circles.
        let mut renewed = false;

        for (index, (name, value)) in call.query.iter().enumerate() {
            address.push(if index == 0 { '?' } else { '&' });
            address.push_str(name);
            address.push('=');
            address.push_str(&percent(value));
        }

        for attempt in 0..TRIES {
            if attempt > 0 {
                std::thread::sleep(pause);
                pause = BACKOFF * 2u32.pow(attempt);
            }

            let sent = |authorization: &str| match self.dispatch(call, &address, authorization) {
                Ok(response) => Ok(response),
                Err(error) if call.creates && error.code == NOT_ANSWERED => Err(ambiguous(error.message)),
                Err(error) => Err(error),
            };
            // Asked for before anything is sent: when there is no token, nothing was made.
            let authorization = self.authorization()?;
            let mut response = sent(&authorization)?;

            // A 401 means Jira did nothing, so the call is made again as it was, with the renewed token.
            if response.status().as_u16() == 401 && !renewed {
                if let Some(fresh) = self.renewed(&authorization)? {
                    renewed = true;
                    response = sent(&fresh)?;
                }
            }

            let status = response.status().as_u16();

            match status {
                // Jira answers a change with nothing.
                204 => return Ok((status, Value::Null)),
                200..=299 => {
                    let text = response.body_mut().with_config().limit(MAX_ANSWER_BYTES).read_to_string();
                    let answer = match text {
                        Ok(text) if text.trim().is_empty() && call.method != "GET" => Ok(Value::Null),
                        Ok(text) => serde_json::from_str::<Value>(&text).map_err(|error| error.to_string()),
                        Err(error) => Err(error.to_string()),
                    };

                    return match answer {
                        Ok(answer) => Ok((status, answer)),
                        Err(error) if call.creates => Err(ambiguous(format!("Jira's answer could not be read ({error})"))),
                        Err(error) => Err(not_answered(format!("Jira sent an answer that is not JSON ({error}); check the address"))),
                    };
                }
                429 | 500..=599 => {
                    if call.creates && status != 429 {
                        return Err(ambiguous(format!("Jira answered with status {status}")));
                    }

                    last_status = status;

                    let asked = response
                        .headers()
                        .get("retry-after")
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.trim().parse::<u64>().ok());

                    if let Some(seconds) = asked {
                        pause = Duration::from_secs(seconds).min(MAX_RETRY_AFTER);
                    }
                }
                401 | 404 => return Ok((status, Value::Null)),
                // Says what was wrong with what was asked for.
                other => {
                    let answer = response.body_mut().with_config().limit(64 * 1024).read_json::<Value>().unwrap_or(Value::Null);

                    return Ok((other, answer));
                }
            }
        }

        Err(not_answered(format!("Jira kept answering with status {last_status}; try again later")))
    }

    /// Sends the call once to `address`, signed with `authorization`.
    fn dispatch(&self, call: &Call<'_>, address: &str, authorization: &str) -> ApiResult<ureq::http::Response<ureq::Body>> {
        let mut request = ureq::http::Request::builder()
            .method(call.method)
            .uri(address)
            .header("Authorization", authorization)
            .header("Accept", "application/json");

        if call.english {
            request = request.header("Accept-Language", "en").header("X-Force-Accept-Language", "true");
        }

        match &call.body {
            Payload::None => request
                .body(())
                .map_err(|error| ApiError::internal(error.to_string()))
                .and_then(|request| self.agent.run(request).map_err(unreached)),
            Payload::Json(body) => request
                .header("Content-Type", "application/json")
                .body(body.to_string())
                .map_err(|error| ApiError::internal(error.to_string()))
                .and_then(|request| self.agent.run(request).map_err(unreached)),
            // Jira takes a file only from a caller that says it is no form of a web page.
            Payload::File { kind, bytes } => request
                .header("Content-Type", kind)
                .header("X-Atlassian-Token", "no-check")
                .body(bytes.as_slice())
                .map_err(|error| ApiError::internal(error.to_string()))
                .and_then(|request| self.agent.run(request).map_err(unreached)),
        }
    }

    fn send(&self, path: &str, query: &[(&str, String)], body: Option<&Value>, english: bool) -> ApiResult<(u16, Value)> {
        let (method, body) = match body {
            Some(body) => ("POST", Payload::Json(body)),
            None => ("GET", Payload::None),
        };

        self.exchange(&Call { method, path, query, body, creates: false, english })
    }

    /// What Jira's answer means for the caller, as an error where it is not the answer asked for.
    /// Only what is marked `NOT_ANSWERED` is Jira's doing and not the request's.
    fn checked(&self, status: u16, answer: Value) -> ApiResult<Value> {
        let message = complaint(&answer);

        match status {
            200..=299 => Ok(answer),
            401 => Err(not_answered(REJECTED)),
            403 => Err(ApiError::upstream("Jira refused access; the token's account may not be allowed to see this")),
            404 => Err(ApiError::upstream(match self.auth {
                Auth::Fixed(_) => NOT_FOUND,
                Auth::Atlassian { .. } => NOT_ON_SITE,
            })),
            400 => Err(ApiError::upstream(format!("Jira answered: {}", message.unwrap_or_else(|| "the request was not understood".to_string())))),
            other => Err(ApiError::upstream(format!("Jira answered with status {other}"))),
        }
    }

    /// A change to something in Jira. Refused, it says why in Jira's words.
    fn change(&self, method: &'static str, path: &str, body: Payload<'_>, creates: bool) -> ApiResult<Value> {
        self.change_in(false, method, path, body, creates)
    }

    fn change_in(&self, english: bool, method: &'static str, path: &str, body: Payload<'_>, creates: bool) -> ApiResult<Value> {
        let (status, answer) = self.exchange(&Call { method, path, query: &[], body, creates, english })?;

        match status {
            200..=299 => Ok(answer),
            401 => Err(not_answered(REJECTED)),
            403 => Err(ApiError::upstream(match complaint(&answer) {
                Some(message) => format!("Jira refused the change: {message}"),
                None => "Jira refused the change; the token's account may not be allowed to make it".to_string(),
            })),
            404 => Err(ApiError::new(StatusCode::BAD_GATEWAY, NOT_THERE, "Jira no longer has it, or does not show it to the token's account")),
            other => Err(ApiError::upstream(match complaint(&answer) {
                Some(message) => format!("Jira refused the change: {message}"),
                None => format!("Jira refused the change with status {other}"),
            })),
        }
    }

    /// One request, answered with JSON. 429 and 5xx are tried again after a pause (the one
    /// Jira asks for, when it does); a 401 is final.
    fn request(&self, path: &str, query: &[(&str, String)], body: Option<&Value>) -> ApiResult<Value> {
        let (status, answer) = self.send(path, query, body, false)?;

        self.checked(status, answer)
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> ApiResult<Value> {
        self.request(path, query, None)
    }

    /// Walks a listing paged with `startAt` and `maxResults`, whose entries are under `list`.
    fn paged(&self, path: &str, query: &[(&str, String)], list: &str, mut each: impl FnMut(&Value)) -> ApiResult<()> {
        let mut start = 0;

        for _ in 0..MAX_PAGES {
            let mut query = query.to_vec();
            query.push(("startAt", start.to_string()));
            query.push(("maxResults", PAGE_SIZE.to_string()));

            let answer = self.get(path, &query)?;
            // Some listings (people) are a bare array, paged all the same.
            let entries = match &answer {
                Value::Array(entries) => entries.as_slice(),
                other => items(&other[list]),
            };

            entries.iter().for_each(&mut each);
            start += entries.len();

            let total = answer["total"].as_u64().map(|total| total as usize);
            let last = answer["isLast"].as_bool().unwrap_or(false) || total.is_some_and(|total| start >= total);

            // A bare array says nothing about what follows: only an empty page ends it.
            let short = !answer.is_array() && total.is_none() && answer["isLast"].is_null() && entries.len() < PAGE_SIZE;

            if entries.is_empty() || last || short {
                return Ok(());
            }
        }

        Err(ApiError::upstream("Jira keeps sending more pages than a listing can have"))
    }

    /// Asks the server what it is, which also proves the address and the token: Cloud speaks
    /// REST v3 with ADF, Server and Data Center v2 with wiki markup.
    /// Through the organization's Atlassian connection, a site that has no `serverInfo` has no Jira.
    pub fn detect(&mut self) -> ApiResult<ServerInfo> {
        let info = self.get("/rest/api/2/serverInfo", &[]).map_err(|error| if error.message == NOT_ON_SITE { no_jira_on(&self.site) } else { error })?;
        let cloud = info["deploymentType"].as_str().is_some_and(|kind| kind.eq_ignore_ascii_case("cloud"));

        self.cloud = cloud;
        // serverInfo answers anonymous callers too; this one needs the token to be right. It also
        // says in what time zone the account reads dates.
        let myself = self.get(&format!("{}/myself", self.api()), &[])?;

        self.time_zone = myself["timeZone"].as_str().and_then(|zone| zone.trim().parse().ok());
        self.account = text_of(&myself["accountId"]).or_else(|| text_of(&myself["key"]));
        // Jira says what time it has there: the clock its issues are dated by.
        self.server_time = info["serverTime"].as_str().and_then(remote::moment);

        Ok(ServerInfo {
            cloud,
            version: info["version"].as_str().unwrap_or("").to_string(),
            title: info["serverTitle"].as_str().unwrap_or("Jira").to_string(),
        })
    }

    pub fn projects(&self) -> ApiResult<Vec<RemoteProject>> {
        let mut projects = Vec::new();
        let mut add = |project: &Value| {
            if let Some(key) = project["key"].as_str() {
                projects.push(RemoteProject { key: key.to_string(), name: project["name"].as_str().unwrap_or(key).to_string() });
            }
        };

        if self.cloud {
            self.paged("/rest/api/3/project/search", &[("orderBy", "key".to_string())], "values", &mut add)?;
        } else {
            items(&self.get("/rest/api/2/project", &[])?).iter().for_each(&mut add);
        }

        projects.sort_by(|left, right| left.key.cmp(&right.key));

        Ok(projects)
    }

    /// How many issues a search matches; none when the server will not say.
    pub fn count(&self, jql: &str) -> Option<i64> {
        if self.cloud {
            self.request("/rest/api/3/search/approximate-count", &[], Some(&json!({ "jql": jql }))).ok()?["count"].as_i64()
        } else {
            self.get("/rest/api/2/search", &[("jql", jql.to_string()), ("maxResults", "0".to_string())]).ok()?["total"].as_i64()
        }
    }

    pub fn project(&self, key: &str) -> ApiResult<RemoteProjectDetail> {
        let project = self.get(&format!("{}/project/{key}", self.api()), &[])?;

        Ok(RemoteProjectDetail {
            key: project["key"].as_str().unwrap_or(key).to_string(),
            name: project["name"].as_str().unwrap_or(key).to_string(),
            description: match &project["description"] {
                Value::String(text) => text.clone(),
                _ => String::new(),
            },
            lead: remote::user(&project["lead"]),
            types: items(&project["issueTypes"]).iter().filter_map(remote::issue_type).collect(),
            components: items(&project["components"])
                .iter()
                .filter_map(|component| {
                    Some(RemoteComponent {
                        id: text_of(&component["id"]).unwrap_or_default(),
                        name: text_of(&component["name"])?,
                        description: component["description"].as_str().unwrap_or("").to_string(),
                    })
                })
                .collect(),
            versions: items(&project["versions"]).iter().filter_map(remote::version).collect(),
        })
    }

    /// The statuses the project's workflows use, each once, in the order Jira lists them.
    pub fn statuses(&self, key: &str) -> ApiResult<Vec<RemoteStatus>> {
        let by_type = self.get(&format!("{}/project/{key}/statuses", self.api()), &[])?;
        let mut statuses: Vec<RemoteStatus> = Vec::new();

        for status in items(&by_type).iter().flat_map(|issue_type| items(&issue_type["statuses"])).filter_map(remote::status) {
            if !statuses.iter().any(|known| known.name.eq_ignore_ascii_case(&status.name)) {
                statuses.push(status);
            }
        }

        Ok(statuses)
    }

    /// Priority names, highest first.
    pub fn priorities(&self) -> ApiResult<Vec<String>> {
        Ok(items(&self.get(&format!("{}/priority", self.api()), &[])?).iter().filter_map(|priority| text_of(&priority["name"])).collect())
    }

    pub fn fields(&self) -> ApiResult<Fields> {
        Ok(Fields::discover(&self.get("/rest/api/2/field", &[])?))
    }

    /// The people who can be assigned issues of the project: the best list of "who works here"
    /// Jira offers without reading every issue.
    pub fn people(&self, key: &str) -> ApiResult<Vec<RemoteUser>> {
        let mut people: Vec<RemoteUser> = Vec::new();

        self.paged(&format!("{}/user/assignable/search", self.api()), &[("project", key.to_string())], "values", |person| {
            if let Some(person) = remote::user(person).filter(|person| !people.iter().any(|known| known.account == person.account)) {
                people.push(person);
            }
        })?;

        Ok(people)
    }

    pub fn boards(&self, key: &str) -> ApiResult<Vec<RemoteBoard>> {
        let mut boards = Vec::new();

        self.paged("/rest/agile/1.0/board", &[("projectKeyOrId", key.to_string())], "values", |board| {
            if let Some(id) = text_of(&board["id"]) {
                boards.push(RemoteBoard {
                    id,
                    name: board["name"].as_str().unwrap_or("").to_string(),
                    scrum: board["type"] == "scrum",
                    simple: board["type"] == "simple",
                });
            }
        })?;

        Ok(boards)
    }

    pub fn sprints(&self, board_id: &str) -> ApiResult<Vec<RemoteSprint>> {
        let mut sprints = Vec::new();

        self.paged(&format!("/rest/agile/1.0/board/{board_id}/sprint"), &[], "values", |sprint| sprints.extend(remote::sprint(sprint)))?;

        Ok(sprints)
    }

    /// The board's columns from left to right, each with the ids of its statuses.
    pub fn columns(&self, board_id: &str) -> ApiResult<Vec<Vec<String>>> {
        let configuration = self.get(&format!("/rest/agile/1.0/board/{board_id}/configuration"), &[])?;

        Ok(items(&configuration["columnConfig"]["columns"])
            .iter()
            .map(|column| items(&column["statuses"]).iter().filter_map(|status| text_of(&status["id"])).collect())
            .collect())
    }

    /// Whether a feature of a team-managed project's board is switched on. What Jira does not name
    /// is neither on nor off.
    pub fn board_features(&self, board_id: &str) -> ApiResult<impl Fn(&str) -> ApiResult<bool>> {
        let answer = self.get(&format!("/rest/agile/1.0/board/{board_id}/features"), &[])?;
        let states: HashMap<String, bool> = items(&answer["features"])
            .iter()
            .filter_map(|feature| Some((feature["feature"].as_str()?.to_string(), feature["state"] == "ENABLED")))
            .collect();

        Ok(move |name: &str| states.get(name).copied().ok_or_else(|| ApiError::upstream(format!("Jira does not say whether a board has {name}"))))
    }

    /// The keys of the issues in a board's backlog, and only those: Jira looks for a field by its
    /// English name there and fails an account of another language, and what it sends in English
    /// are other names than everywhere else. What is not in it counts as being on the board, so it
    /// is all of it or nothing.
    pub fn board_backlog(&self, board_id: &str, jql: &str) -> ApiResult<HashSet<String>> {
        let path = format!("/rest/agile/1.0/board/{board_id}/backlog");
        let unclear = || ApiError::upstream("Jira did not send the whole backlog of the board");
        let mut keys = HashSet::new();
        let mut expected = None;

        loop {
            let query =
                [("jql", jql.to_string()), ("fields", "key".to_string()), ("startAt", keys.len().to_string()), ("maxResults", PAGE_SIZE.to_string())];
            let (status, answer) = self.send(&path, &query, None, true)?;
            let answer = self.checked(status, answer)?;
            let total = answer["total"].as_u64().ok_or_else(unclear)? as usize;
            let before = keys.len();

            for issue in answer["issues"].as_array().ok_or_else(unclear)? {
                // Listed twice: the pages are not of one listing, and something else was left out.
                if !keys.insert(issue["key"].as_str().ok_or_else(unclear)?.to_string()) {
                    return Err(unclear());
                }
            }

            if *expected.get_or_insert(total) != total || keys.len() > total {
                return Err(unclear());
            }

            if keys.len() == total {
                return Ok(keys);
            }

            if keys.len() == before {
                return Err(unclear());
            }
        }
    }

    /// Every field the import reads of an issue.
    fn wanted(fields: &Fields) -> String {
        let mut wanted = "summary,description,issuetype,status,priority,assignee,reporter,labels,components,fixVersions,duedate,timeoriginalestimate,parent,created,updated,resolutiondate,comment,worklog,issuelinks,attachment".to_string();

        for id in fields.points.iter().chain(&fields.sprint).chain(&fields.epic_link) {
            wanted.push(',');
            wanted.push_str(id);
        }

        wanted
    }

    /// The next page of a search, with every field the import reads and the changelog.
    /// Cloud pages with `nextPageToken` (`/search/jql`), Server with `startAt` (`/search`).
    pub fn search(&self, jql: &str, fields: &Fields, cursor: &mut SearchCursor) -> ApiResult<SearchPage> {
        let mut query = vec![
            ("jql", jql.to_string()),
            ("maxResults", PAGE_SIZE.to_string()),
            ("fields", Self::wanted(fields)),
            ("expand", "changelog".to_string()),
        ];

        let answer = if self.cloud {
            query.extend(cursor.token.clone().map(|token| ("nextPageToken", token)));

            self.get("/rest/api/3/search/jql", &query)?
        } else {
            query.push(("startAt", cursor.start.to_string()));

            self.get("/rest/api/2/search", &query)?
        };
        let issues = items(&answer["issues"]).to_vec();
        let total = answer["total"].as_i64();

        cursor.start += issues.len();
        cursor.token = answer["nextPageToken"].as_str().map(String::from);
        cursor.done = issues.is_empty() || if self.cloud { cursor.token.is_none() } else { total.is_none_or(|total| cursor.start as i64 >= total) };

        Ok(SearchPage { issues, total })
    }

    /// One issue on its own, with everything a search result has: the same fields, and the
    /// changelog. None when Jira answers 404: it no longer has the issue under that key, or will
    /// not show it to this account. An error with the code `NOT_ANSWERED` is not about the issue.
    pub fn issue(&self, key: &str, fields: &Fields) -> ApiResult<Option<Value>> {
        let query = [("fields", Self::wanted(fields)), ("expand", "changelog".to_string())];
        let (status, answer) = self.send(&format!("{}/issue/{key}", self.api()), &query, None, false)?;

        if status == 404 {
            return Ok(None);
        }

        self.checked(status, answer).map(Some)
    }

    /// All comments of an issue, for when the search result carried only the first ones.
    pub fn comments(&self, key: &str) -> ApiResult<Vec<RemoteComment>> {
        let mut comments = Vec::new();

        self.paged(&format!("{}/issue/{key}/comment", self.api()), &[], "comments", |comment| comments.extend(remote::comment(comment)))?;

        Ok(comments)
    }

    pub fn worklogs(&self, key: &str) -> ApiResult<Vec<RemoteWorklog>> {
        let mut worklogs = Vec::new();

        self.paged(&format!("{}/issue/{key}/worklog", self.api()), &[], "worklogs", |worklog| worklogs.extend(remote::worklog(worklog)))?;

        Ok(worklogs)
    }

    /// The whole changelog of an issue (Cloud cuts the one in search results at 100 entries).
    pub fn changelog(&self, key: &str) -> ApiResult<Vec<RemoteHistory>> {
        let mut history = Vec::new();

        self.paged(&format!("{}/issue/{key}/changelog", self.api()), &[], "values", |entry| history.extend(remote::history(entry)))?;
        history.sort_by(|left: &RemoteHistory, right| left.created.cmp(&right.created).then(left.id.cmp(&right.id)));

        Ok(history)
    }

    // ---------- changes ----------

    fn post(&self, path: &str, body: &Value) -> ApiResult<Value> {
        self.change("POST", path, Payload::Json(body), true)
    }

    /// Creates an issue, once: an answer that does not come is `AMBIGUOUS`.
    pub fn create_issue(&self, body: &Value) -> ApiResult<CreatedIssue> {
        let answer = self.post("/rest/api/3/issue", body)?;

        match (text_of(&answer["id"]), text_of(&answer["key"])) {
            (Some(id), Some(key)) => Ok(CreatedIssue { id, key, self_url: answer["self"].as_str().unwrap_or("").to_string() }),
            _ => Err(ambiguous("Jira did not say which issue it created")),
        }
    }

    /// The issue of the project that this account created since a while ago with this reference,
    /// when there is one. Jira does not search by such a property; it is read and compared. What
    /// was created just now may not be found yet.
    pub fn find_created(&self, project: &str, reference: &str) -> ApiResult<Option<CreatedIssue>> {
        let body = json!({
            "jql": format!("project = \"{project}\" AND creator = currentUser() AND created >= -30m ORDER BY created DESC"),
            "maxResults": PAGE_SIZE,
            "fields": ["summary"],
            "properties": [REFERENCE],
        });
        let answer = self.request("/rest/api/3/search/jql", &[], Some(&body))?;

        Ok(items(&answer["issues"]).iter().find(|issue| issue["properties"][REFERENCE]["id"] == reference).and_then(|issue| {
            Some(CreatedIssue {
                id: text_of(&issue["id"])?,
                key: text_of(&issue["key"])?,
                self_url: issue["self"].as_str().unwrap_or("").to_string(),
            })
        }))
    }

    pub fn edit_issue(&self, key: &str, body: &Value) -> ApiResult<()> {
        self.change("PUT", &format!("/rest/api/3/issue/{key}"), Payload::Json(body), false).map(|_| ())
    }

    pub fn transitions(&self, key: &str) -> ApiResult<Vec<RemoteTransition>> {
        let answer = self.get(&format!("/rest/api/3/issue/{key}/transitions"), &[])?;

        Ok(items(&answer["transitions"])
            .iter()
            .filter_map(|transition| Some(RemoteTransition { id: text_of(&transition["id"])?, to: text_of(&transition["to"]["name"])? }))
            .collect())
    }

    pub fn transition(&self, key: &str, id: &str) -> ApiResult<()> {
        self.post(&format!("/rest/api/3/issue/{key}/transitions"), &json!({ "transition": { "id": id } })).map(|_| ())
    }

    pub fn add_comment(&self, key: &str, body: &Value) -> ApiResult<RemoteComment> {
        let answer = self.post(&format!("/rest/api/3/issue/{key}/comment"), &json!({ "body": body }))?;

        remote::comment(&answer).ok_or_else(|| ambiguous("Jira did not say which comment it added"))
    }

    pub fn edit_comment(&self, key: &str, id: &str, body: &Value) -> ApiResult<RemoteComment> {
        let body = json!({ "body": body });
        let answer = self.change("PUT", &format!("/rest/api/3/issue/{key}/comment/{id}"), Payload::Json(&body), false)?;

        remote::comment(&answer).ok_or_else(|| ApiError::upstream("Jira did not answer with the comment"))
    }

    pub fn add_worklog(&self, key: &str, body: &Value) -> ApiResult<RemoteWorklog> {
        let answer = self.post(&format!("/rest/api/3/issue/{key}/worklog"), body)?;

        remote::worklog(&answer).ok_or_else(|| ambiguous("Jira did not say which work log it added"))
    }

    /// Jira answers without saying what it made.
    pub fn add_link(&self, type_name: &str, outward: &str, inward: &str) -> ApiResult<()> {
        let body = json!({ "type": { "name": type_name }, "outwardIssue": { "key": outward }, "inwardIssue": { "key": inward } });

        // Asked twice, Jira keeps one link.
        self.change("POST", "/rest/api/3/issueLink", Payload::Json(&body), false).map(|_| ())
    }

    pub fn delete_link(&self, id: &str) -> ApiResult<()> {
        self.change("DELETE", &format!("/rest/api/3/issueLink/{id}"), Payload::None, false).map(|_| ())
    }

    /// The names of the link types Jira has.
    pub fn link_types(&self) -> ApiResult<Vec<String>> {
        let answer = self.get("/rest/api/3/issueLinkType", &[])?;

        Ok(items(&answer["issueLinkTypes"]).iter().filter_map(|kind| text_of(&kind["name"])).collect())
    }

    /// The project's id, which a new version is created with.
    pub fn project_id(&self, key: &str) -> ApiResult<i64> {
        let project = self.get(&format!("/rest/api/3/project/{key}"), &[])?;

        text_of(&project["id"]).and_then(|id| id.parse().ok()).ok_or_else(|| ApiError::upstream("Jira did not say the project's id"))
    }

    pub fn create_version(&self, body: &Value) -> ApiResult<Value> {
        self.post("/rest/api/3/version", body)
    }

    pub fn edit_version(&self, id: &str, body: &Value) -> ApiResult<()> {
        self.change("PUT", &format!("/rest/api/3/version/{id}"), Payload::Json(body), false).map(|_| ())
    }

    pub fn create_component(&self, body: &Value) -> ApiResult<Value> {
        self.post("/rest/api/3/component", body)
    }

    pub fn edit_component(&self, id: &str, body: &Value) -> ApiResult<()> {
        self.change("PUT", &format!("/rest/api/3/component/{id}"), Payload::Json(body), false).map(|_| ())
    }

    pub fn create_sprint(&self, body: &Value) -> ApiResult<Value> {
        self.post("/rest/agile/1.0/sprint", body)
    }

    /// Changes what the body names and leaves the rest of the sprint as it is.
    pub fn edit_sprint(&self, id: &str, body: &Value) -> ApiResult<()> {
        self.change("POST", &format!("/rest/agile/1.0/sprint/{id}"), Payload::Json(body), false).map(|_| ())
    }

    pub fn move_to_sprint(&self, sprint: &str, key: &str) -> ApiResult<()> {
        let body = json!({ "issues": [key] });

        self.change("POST", &format!("/rest/agile/1.0/sprint/{sprint}/issue"), Payload::Json(&body), false).map(|_| ())
    }

    pub fn move_to_backlog(&self, key: &str) -> ApiResult<()> {
        let body = json!({ "issues": [key] });

        self.change("POST", "/rest/agile/1.0/backlog/issue", Payload::Json(&body), false).map(|_| ())
    }

    /// Puts an issue of a board's backlog on the board, or the other way around. Asked in English
    /// for the reason `board_backlog` is.
    pub fn place(&self, board_id: &str, key: &str, on_board: bool) -> ApiResult<()> {
        let path = if on_board { format!("/rest/agile/1.0/board/{board_id}/issue") } else { format!("/rest/agile/1.0/backlog/{board_id}/issue") };

        let answer = self.change_in(true, "POST", &path, Payload::Json(&json!({ "issues": [key] })), false)?;

        // Of several issues some may be refused, and that is a success (207) even of a single one.
        match items(&answer["entries"]).iter().find(|entry| entry["status"].as_u64().is_some_and(|status| status >= 400)) {
            Some(entry) => {
                let reasons: Vec<&str> = items(&entry["errors"]).iter().filter_map(Value::as_str).collect();

                Err(ApiError::upstream(format!("Jira refused the change: {}", reasons.join("; "))))
            }
            None => Ok(()),
        }
    }

    /// The keys of a project's open issues, in Jira's order. Cloud only.
    pub fn order(&self, project: &str) -> ApiResult<Vec<String>> {
        self.keys(&format!("project = \"{project}\" AND statusCategory != Done ORDER BY Rank ASC"))
    }

    /// The keys of the issues a search finds. Cloud only.
    pub fn keys(&self, jql: &str) -> ApiResult<Vec<String>> {
        let mut keys = Vec::new();
        let mut token: Option<String> = None;

        loop {
            let mut query = vec![("jql", jql.to_string()), ("maxResults", "1000".to_string()), ("fields", "key".to_string())];

            query.extend(token.take().map(|token| ("nextPageToken", token)));

            let answer = self.get("/rest/api/3/search/jql", &query)?;

            keys.extend(items(&answer["issues"]).iter().filter_map(|issue| issue["key"].as_str().map(String::from)));
            token = answer["nextPageToken"].as_str().map(String::from);

            if token.is_none() {
                return Ok(keys);
            }
        }
    }

    /// Puts an issue right before or right after another in Jira's order.
    pub fn rank(&self, key: &str, before: Option<&str>, after: Option<&str>) -> ApiResult<()> {
        let body = match (before, after) {
            (Some(before), _) => json!({ "issues": [key], "rankBeforeIssue": before }),
            (None, Some(after)) => json!({ "issues": [key], "rankAfterIssue": after }),
            (None, None) => return Ok(()),
        };

        self.change("PUT", "/rest/agile/1.0/issue/rank", Payload::Json(&body), false).map(|_| ())
    }

    /// Attaches a file to an issue; answers with Jira's id of it.
    pub fn attach(&self, key: &str, filename: &str, bytes: &[u8]) -> ApiResult<String> {
        let name = file_name(filename);
        let mut boundary = "team-hub-file".to_string();

        while bytes.windows(boundary.len()).any(|window| window == boundary.as_bytes()) {
            boundary.push('x');
        }

        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let payload = Payload::File { kind: format!("multipart/form-data; boundary={boundary}"), bytes: body };
        let answer = self.change("POST", &format!("/rest/api/3/issue/{key}/attachments"), payload, true)?;

        items(&answer).first().and_then(|file| text_of(&file["id"])).ok_or_else(|| ambiguous("Jira did not say which file it attached"))
    }

    /// The bytes of a file attached in Jira; none when it holds more than `limit` bytes, whatever
    /// Jira said of its size. On Cloud through `GET /rest/api/3/attachment/content/{id}` with
    /// `redirect=false`, which answers with the content itself rather than a redirect to Atlassian's
    /// media store (https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-attachments/
    /// "Get attachment content"). Server and Data Center have no such call: their `content` address,
    /// on the site, is the file. The request is signed only for this client's own address; an
    /// address Jira names elsewhere is not asked at all. A redirect is followed only on that address
    /// too: the server the organization named must not have this one fetch, and keep, what it can
    /// reach elsewhere. A body that stops coming counts as Jira not answering: the next would wait
    /// as long. So does one that would take longer than `within`, when given: the download, its
    /// redirects and pauses included, ends then.
    pub fn attachment_content(&self, file: &RemoteAttachment, limit: usize, within: Option<Duration>) -> ApiResult<Option<Vec<u8>>> {
        let (path, query): (String, Vec<(&str, String)>) = if self.cloud {
            (format!("{}/attachment/content/{}", self.api(), percent(&file.id)), vec![("redirect", "false".to_string())])
        } else {
            match file.url.strip_prefix(&self.base).filter(|rest| rest.starts_with('/')) {
                Some(rest) => (rest.replace(' ', "%20"), Vec::new()),
                None => (format!("/secure/attachment/{}/{}", percent(&file.id), percent(&file.filename)), Vec::new()),
            }
        };
        let mut address = format!("{}{path}", self.base);

        for (index, (name, value)) in query.iter().enumerate() {
            address.push(if index == 0 { '?' } else { '&' });
            address.push_str(name);
            address.push('=');
            address.push_str(&percent(value));
        }

        let mut pause = BACKOFF;
        let mut last_status = 0;
        let mut renewed = false;
        let until = within.map(|within| Instant::now() + within);
        // How long the next request may take: no longer than a file may, nor past `until`.
        let left = || -> ApiResult<Duration> {
            match until.map(|until| until.saturating_duration_since(Instant::now())) {
                Some(Duration::ZERO) => Err(not_answered(OUT_OF_TIME)),
                Some(left) => Ok(left.min(FILE_TIMEOUT)),
                None => Ok(FILE_TIMEOUT),
            }
        };

        for attempt in 0..TRIES {
            if attempt > 0 {
                std::thread::sleep(pause.min(left()?));
                pause = BACKOFF * 2u32.pow(attempt);
            }

            let sent = |authorization: &str| -> ApiResult<ureq::http::Response<ureq::Body>> {
                let mut target = address.clone();

                for hop in 0..=FILE_REDIRECTS {
                    let timeout = left()?;
                    let request = ureq::http::Request::builder()
                        .method("GET")
                        .uri(&target)
                        .header("Authorization", authorization)
                        .header("Accept", "*/*")
                        .body(())
                        .map_err(|error| ApiError::internal(error.to_string()))?;
                    let request = self
                        .agent
                        .configure_request(request)
                        .timeout_global(Some(timeout))
                        .timeout_connect(Some(TIMEOUT.min(timeout)))
                        .timeout_recv_response(Some(TIMEOUT.min(timeout)))
                        .max_redirects(0)
                        .build();
                    let response = self.agent.run(request).map_err(unreached)?;
                    let redirect = matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308);
                    let Some(location) = response.headers().get("location").and_then(|value| value.to_str().ok()).filter(|_| redirect) else {
                        return Ok(response);
                    };

                    // Past the last hop, the redirect itself is the answer: `checked` refuses it.
                    if hop == FILE_REDIRECTS {
                        return Ok(response);
                    }

                    let next = redirected(&target, location);

                    if origin(&next) != origin(&self.base) {
                        return Err(ApiError::upstream(format!("Jira sent the file on to another address: {}", origin(&next))));
                    }

                    target = next;
                }

                unreachable!("the last hop answers")
            };
            let authorization = self.authorization()?;
            let mut response = sent(&authorization)?;

            if response.status().as_u16() == 401 && !renewed {
                if let Some(fresh) = self.renewed(&authorization)? {
                    renewed = true;
                    response = sent(&fresh)?;
                }
            }

            let status = response.status().as_u16();

            match status {
                200..=299 => {
                    return match response.body_mut().with_config().limit(limit as u64 + 1).read_to_vec() {
                        Ok(bytes) if bytes.len() > limit => Ok(None),
                        Ok(bytes) => Ok(Some(bytes)),
                        Err(ureq::Error::BodyExceedsLimit(_)) => Ok(None),
                        Err(error @ ureq::Error::Timeout(_)) => Err(not_answered(format!("The file broke off while it came from Jira: {error}"))),
                        // Jira answered: this file broke off, which says nothing of the next.
                        Err(error) => Err(ApiError::new(StatusCode::BAD_GATEWAY, BROKE_OFF, format!("The file broke off while it came from Jira: {error}"))),
                    };
                }
                429 | 500..=599 => {
                    last_status = status;

                    let asked = response
                        .headers()
                        .get("retry-after")
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.trim().parse::<u64>().ok());

                    if let Some(seconds) = asked {
                        pause = Duration::from_secs(seconds).min(MAX_RETRY_AFTER);
                    }
                }
                other => return self.checked(other, Value::Null).map(|_| None),
            }
        }

        Err(not_answered(format!("Jira kept answering with status {last_status}; try again later")))
    }

    // ---------- dynamic webhooks (TEAM-57) ----------
    //
    // Only Connect and OAuth 2.0 apps may use these, so only a client through the organization's
    // Atlassian connection does; on Jira Cloud, REST v3 alone. The reference:
    // https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-webhooks/ and the
    // guide: https://developer.atlassian.com/cloud/jira/platform/webhooks/ ("Registering a webhook
    // using the REST API (for Connect and OAuth 2.0 apps)").

    /// The app's webhooks Jira knows, registered through this connection
    /// (`GET /rest/api/3/webhook`, paged with `startAt` and `maxResults`, entries under `values`).
    pub fn webhooks(&self) -> ApiResult<Vec<RemoteWebhook>> {
        let mut found = Vec::new();

        self.paged("/rest/api/3/webhook", &[], "values", |webhook| {
            if let Some(id) = webhook["id"].as_i64() {
                found.push(RemoteWebhook {
                    id,
                    url: webhook["url"].as_str().unwrap_or_default().to_string(),
                    jql: webhook["jqlFilter"].as_str().unwrap_or_default().to_string(),
                    expires: webhook_expiry(&webhook["expirationDate"]),
                });
            }
        })?;

        Ok(found)
    }

    /// Registers webhooks that send their deliveries to `url` (`POST /rest/api/3/webhook` with
    /// `{ url, webhooks: [{ jqlFilter, events }] }`). Jira answers each in the order asked, under
    /// `webhookRegistrationResult` (the guide shows the bare list), with `createdWebhookId` or the
    /// `errors` that kept it from being made. A create: an answer that does not come is `AMBIGUOUS`.
    pub fn register_webhooks(&self, url: &str, specs: &[WebhookSpec]) -> ApiResult<Vec<Result<i64, String>>> {
        let body = json!({
            "url": url,
            "webhooks": specs.iter().map(|spec| json!({ "jqlFilter": spec.jql, "events": spec.events })).collect::<Vec<_>>(),
        });
        let answer = self.post("/rest/api/3/webhook", &body)?;
        let results = match &answer {
            Value::Array(_) => items(&answer),
            other => items(&other["webhookRegistrationResult"]),
        };

        if results.len() != specs.len() {
            return Err(ambiguous("Jira did not say which webhooks it registered"));
        }

        Ok(results
            .iter()
            .map(|result| match result["createdWebhookId"].as_i64() {
                Some(id) => Ok(id),
                None => {
                    let errors: Vec<&str> = items(&result["errors"]).iter().filter_map(Value::as_str).collect();

                    Err(if errors.is_empty() { "no reason given".to_string() } else { errors.join("; ") })
                }
            })
            .collect())
    }

    /// Extends the life of the webhooks by 30 days (`PUT /rest/api/3/webhook/refresh` with
    /// `{ webhookIds }`): when they run out now, as Jira says under `expirationDate`. Jira ignores
    /// ids it does not know, so this says nothing about whether they are still there.
    pub fn refresh_webhooks(&self, ids: &[i64]) -> ApiResult<Option<DateTime<Utc>>> {
        let answer = self.change("PUT", "/rest/api/3/webhook/refresh", Payload::Json(&json!({ "webhookIds": ids })), false)?;

        Ok(webhook_expiry(&answer["expirationDate"]))
    }

    /// Deletes webhooks (`DELETE /rest/api/3/webhook` with `{ webhookIds }`). Jira removes only
    /// those the calling app registered and ignores the rest.
    pub fn delete_webhooks(&self, ids: &[i64]) -> ApiResult<()> {
        if ids.is_empty() {
            return Ok(());
        }

        self.change("DELETE", "/rest/api/3/webhook", Payload::Json(&json!({ "webhookIds": ids })), false).map(|_| ())
    }

    /// The account of the person with this e-mail address, when Jira shows it.
    pub fn account_of(&self, project: &str, email: &str) -> ApiResult<Option<String>> {
        let people = self.get("/rest/api/3/user/assignable/search", &[("project", project.to_string()), ("query", email.to_string())])?;

        Ok(items(&people)
            .iter()
            .filter_map(remote::user)
            .find(|person| person.email.as_deref().is_some_and(|known| known.eq_ignore_ascii_case(email)))
            .map(|person| person.account))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redirect_of_a_download_is_read_against_where_it_came_from() {
        let from = "https://jira.example.com/jira/secure/attachment/7/a.pdf?x=1";

        assert_eq!(redirected(from, "https://media.example.net/f/7"), "https://media.example.net/f/7");
        assert_eq!(redirected(from, "//other.example.com/f/7"), "https://other.example.com/f/7");
        assert_eq!(redirected(from, "/files/7"), "https://jira.example.com/files/7");
        assert_eq!(redirected(from, "b.pdf"), "https://jira.example.com/jira/secure/attachment/7/b.pdf");
        assert_eq!(redirected(from, "/go?to=https://other.example.com"), "https://jira.example.com/go?to=https://other.example.com");
    }

    #[test]
    fn a_webhooks_expiry_is_read_as_jira_writes_it() {
        let at = DateTime::parse_from_rfc3339("2019-06-01T12:42:30Z").unwrap().with_timezone(&Utc);

        assert_eq!(webhook_expiry(&json!("2019-06-01T12:42:30.000+0000")), Some(at));
        assert_eq!(webhook_expiry(&json!(at.timestamp_millis())), Some(at));
        assert_eq!(webhook_expiry(&json!("next month")), None);
        assert_eq!(webhook_expiry(&Value::Null), None);
    }

    #[test]
    fn only_https_addresses_are_accepted_except_on_this_machine() {
        assert_eq!(clean_base_url(" https://example.atlassian.net/ ").unwrap(), "https://example.atlassian.net");
        assert_eq!(clean_base_url("https://jira.example.com:8443/jira").unwrap(), "https://jira.example.com:8443/jira");
        assert_eq!(clean_base_url("http://127.0.0.1:8080/jira").unwrap(), "http://127.0.0.1:8080/jira");
        assert_eq!(clean_base_url("http://localhost").unwrap(), "http://localhost");

        for refused in [
            "http://jira.example.com",
            "http://127.0.0.1.example.com",
            "http://localhost.example.com/jira",
            "http://user@127.0.0.1",
            "ftp://example.com",
            "example.atlassian.net",
            "https://",
            "https://exa mple.com",
            "https://example.com/jira?x=1",
            "https://user:secret@example.com",
            "",
        ] {
            assert!(clean_base_url(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_origin_is_what_a_token_is_bound_to() {
        assert_eq!(origin("https://Example.atlassian.net/jira"), "https://example.atlassian.net");
        assert_ne!(origin("https://example.atlassian.net"), origin("https://example.atlassian.net:8443"));
        assert_ne!(origin("http://localhost:8090"), origin("https://localhost:8090"));
    }

    #[test]
    fn the_authorization_header_depends_on_the_e_mail() {
        assert_eq!(authorization("", "pat-123"), "Bearer pat-123");
        assert_eq!(authorization(" anna@example.com ", "api-token"), "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4=");
    }
}
