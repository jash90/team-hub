//! Talking to Confluence's REST API (Cloud and Server/Data Center share `/rest/api`).
//! Everything here blocks on the network: call it from `spawn_blocking`, never from the
//! worker pool. The writes are `update_page`, which Confluence takes only on top of the version
//! it names, `create_page`, and `trash_page`, which moves a page to the trash and never purges it.
//!
//! Confluence Cloud goes through the organization's Atlassian connection once it is connected
//! (TEAM-56): the API at `…/ex/confluence/{cloud id}/wiki` with the connection's access token,
//! links to the site. Until then, and for Server and Data Center, the address and token of the
//! settings.

use std::time::Duration;

use base64::Engine;
use hub_app::app::get_org_setting;
use hub_app::outbound::{self, Outbound};
use hub_app::secrets::get_org_secret;
use hub_app::services::atlassian::{self, CloudAccess};
use hub_app::{ApiError, ApiResult, App};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const BASE_URL_SETTING: &str = "confluence:base_url";
pub const EMAIL_SETTING: &str = "confluence:email";
pub const TOKEN_SECRET: &str = "confluence.token";

const PAGE_SIZE: usize = 50;
const TRIES: u32 = 3;
const BACKOFF: Duration = Duration::from_millis(300);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ANSWER_BYTES: u64 = 64 * 1024 * 1024;
/// More result pages than any space has; ends the loop should a server page in circles.
const MAX_REQUESTS: usize = 4000;

pub const REJECTED: &str = "Confluence rejected the token";
const FORBIDDEN: &str = "Confluence refused access; the token's account may not be allowed to see this";
const NO_WRITE: &str = "Confluence refused the change; the token's account may not be allowed to edit this page";
const NO_CREATE: &str = "Confluence refused to create the page; the token's account may not be allowed to add pages to this space";
pub const NO_DELETE: &str = "Confluence refused to move the page to the trash; the token's account may not be allowed to delete it";
pub const NOT_FOUND: &str = "Confluence has nothing at that address; check the address and the space key";
/// The same through the organization's Atlassian connection, where nobody typed an address.
const NOT_ON_SITE: &str = "Confluence on the connected Atlassian site does not have that page or space, or does not show it to the account that connected";

/// Whether Confluence found nothing for the request, whichever way it is reached: also how a page
/// already in the trash is recognised.
pub fn is_not_found(error: &ApiError) -> bool {
    error.message == NOT_FOUND || error.message == NOT_ON_SITE
}

/// A call about the whole site that found nothing through the organization's Atlassian
/// connection: Atlassian answers so for a site without Confluence, and nobody typed an address.
fn no_confluence_on(site: &str) -> ApiError {
    ApiError::upstream(format!("The connected Atlassian site {site} has no Confluence; add Confluence to that site, or connect a site that has it"))
}

pub const NOT_SET_UP: &str = "Connect the organization to Atlassian Cloud, or set the Confluence address and token first";

/// The organization's Atlassian connection was made again, to another site, while a client of the
/// old one was at work.
const OTHER_SITE_NOW: &str = "The organization's Atlassian connection now reaches another site; start again";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub base_url: String,
    pub email: String,
    pub token: Option<String>,
}

/// The Confluence connection of one organization: each brings its own site and token.
pub fn load_settings(connection: &Connection, key: &[u8; 32], org_id: Id) -> ApiResult<Settings> {
    Ok(Settings {
        base_url: get_org_setting::<String>(connection, org_id, BASE_URL_SETTING)?.unwrap_or_default(),
        email: get_org_setting::<String>(connection, org_id, EMAIL_SETTING)?.unwrap_or_default(),
        token: get_org_secret(connection, key, org_id, TOKEN_SECRET)?,
    })
}

impl Settings {
    /// An address and a personal access token without an e-mail: Confluence Server or Data
    /// Center, which keeps its own address and token whatever the organization's Atlassian
    /// connection.
    pub fn is_server(&self) -> bool {
        !self.base_url.trim().is_empty() && self.email.trim().is_empty() && self.token.as_deref().is_some_and(|token| !token.is_empty())
    }

    fn has_token(&self) -> bool {
        !self.base_url.trim().is_empty() && self.token.as_deref().is_some_and(|token| !token.is_empty())
    }
}

/// How an organization's Confluence is reached (TEAM-56).
#[derive(Debug, Clone, PartialEq)]
pub enum Reach {
    /// Confluence Server or Data Center: its address and a personal access token.
    Server(Settings),
    /// Confluence Cloud through the organization's Atlassian connection, whatever its state: one
    /// that stopped working, or waits for an owner to pick a site, is an error, never the token.
    Atlassian(atlassian::Linked),
    /// Confluence Cloud with its address, an e-mail and an API token, as long as the organization
    /// is not connected to Atlassian, or its connection was granted less of Confluence than the
    /// app asks for now (`missing`: an owner connects again to grant it); or nothing set up yet.
    Token { settings: Settings, missing: Vec<&'static str> },
}

pub fn reach(connection: &Connection, key: &[u8; 32], org_id: Id) -> ApiResult<Reach> {
    let settings = load_settings(connection, key, org_id)?;

    if settings.is_server() {
        return Ok(Reach::Server(settings));
    }

    Ok(match atlassian::linked(connection, org_id)? {
        Some(linked) if linked.grants_confluence() => Reach::Atlassian(linked),
        Some(linked) => Reach::Token { settings, missing: linked.missing("confluence") },
        None => Reach::Token { settings, missing: Vec::new() },
    })
}

/// What a connection granted less of Confluence than the app asks for now answers instead of
/// going through: the scopes an owner grants by connecting again.
pub fn reconnect_to_grant(missing: &[&str]) -> ApiError {
    ApiError::conflict(format!("Reconnect to Atlassian to grant what Confluence needs now: {}", missing.join(", ")))
}

/// A client for the organization's Confluence. Through its Atlassian connection the access token
/// is read (and renewed when it is about to run out) here, outside any transaction: call it from
/// a thread that may block, never inside `app.read` or a write.
pub fn connect(app: &App, org_id: Id) -> ApiResult<Client> {
    match app.read(|connection| reach(connection, &app.config.secret_key, org_id))? {
        Reach::Server(settings) => Client::new(&settings, &app.config.outbound),
        // Without a token of its own, a connection that lacks scopes says so rather than "set
        // the address and token".
        Reach::Token { settings, missing } if !settings.has_token() && !missing.is_empty() => Err(reconnect_to_grant(&missing)),
        Reach::Token { settings, .. } => Client::new(&settings, &app.config.outbound),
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
        return Err(ApiError::bad_request("The Confluence address must start with https://"));
    };
    let authority = rest.split('/').next().unwrap_or("");
    let malformed = authority.is_empty()
        || authority.contains('@')
        || url.contains(|character: char| character.is_whitespace() || matches!(character, '?' | '#'));

    if malformed {
        return Err(ApiError::bad_request("That does not look like a Confluence address, e.g. https://example.atlassian.net/wiki"));
    }

    match scheme.to_lowercase().as_str() {
        "https" => Ok(url.to_string()),
        "http" if is_loopback(url) => Ok(url.to_string()),
        _ => Err(ApiError::bad_request("The Confluence address must start with https://")),
    }
}

/// `Basic` with the e-mail for Confluence Cloud, `Bearer` for a personal access token.
pub fn authorization(email: &str, token: &str) -> String {
    if email.trim().is_empty() {
        format!("Bearer {token}")
    } else {
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{token}", email.trim())))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteSpace {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteAncestor {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemotePage {
    pub id: String,
    pub title: String,
    pub version: i64,
    /// The body in storage format; none when Confluence did not send one.
    pub storage: Option<String>,
    /// From the top of the space down to the parent.
    pub ancestors: Vec<RemoteAncestor>,
    pub url: String,
}

/// What Confluence did with a new version of a page.
#[derive(Debug, Clone, PartialEq)]
pub enum Put {
    /// Stored as this version.
    Saved(i64),
    /// Refused: the page has another version than the one the change was made on top of.
    Stale,
}

/// What became of a page sent to be created.
pub enum Made {
    /// Created, as this page.
    Page(RemotePage),
    /// Refused as clashing with what the space has (409): a page with this title, maybe one
    /// Confluence created from an earlier try whose answer was lost.
    Clash,
}

/// Confluence sends ids as strings, older servers as numbers.
fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// How a client signs its requests.
enum Auth {
    /// The header made of the address's token from the Confluence settings.
    Fixed(String),
    /// The organization's Atlassian connection: its access token, asked for before each request
    /// (renewed when it is about to run out) and renewed once when Confluence rejects it.
    Atlassian { app: App, org_id: Id, cloud_id: String },
}

pub struct Client {
    agent: ureq::Agent,
    /// Where the API is: the address of the settings, or `…/ex/confluence/{cloud id}/wiki`
    /// through Atlassian.
    base: String,
    /// Where people open Confluence (`…/wiki` on Cloud), for links: what a page's `webui` path
    /// hangs under.
    site: String,
    auth: Auth,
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

        Ok(Self::at(base.clone(), base, Auth::Fixed(authorization(&settings.email, token)), outbound))
    }

    /// Confluence Cloud through the organization's Atlassian connection: the API at
    /// `…/ex/confluence/{cloud id}/wiki` with the connection's token, links to the site's `/wiki`.
    pub fn through_atlassian(app: &App, org_id: Id, access: &CloudAccess) -> ApiResult<Self> {
        let base = clean_base_url(&format!("{}/wiki", atlassian::api_base(app, "confluence", &access.cloud_id)))?;
        let site = format!("{}/wiki", access.site_url.trim().trim_end_matches('/'));

        Ok(Self::at(base, site, Auth::Atlassian { app: app.clone(), org_id, cloud_id: access.cloud_id.clone() }, &app.config.outbound))
    }

    /// Every connection, redirects included, is checked by `outbound`.
    fn at(base: String, site: String, auth: Auth, outbound: &Outbound) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(base.starts_with("https://"))
            .timeout_global(Some(TIMEOUT))
            .user_agent("team-hub");

        Self { agent: outbound.agent(config), base, site, auth }
    }

    /// Where people open Confluence: what page links and an import's stored address are made of.
    /// Through Atlassian it is not where the API is.
    pub fn site(&self) -> &str {
        &self.site
    }

    /// The `Authorization` header of the next request.
    fn authorization(&self) -> ApiResult<String> {
        match &self.auth {
            Auth::Fixed(header) => Ok(header.clone()),
            Auth::Atlassian { app, org_id, cloud_id } => Ok(format!("Bearer {}", Self::same_site(atlassian::access(app, *org_id), cloud_id)?.token)),
        }
    }

    /// The header to try once more with after Confluence rejected `rejected`; none when there is
    /// nothing to renew.
    fn renewed(&self, rejected: &str) -> ApiResult<Option<String>> {
        let Auth::Atlassian { app, org_id, cloud_id } = &self.auth else { return Ok(None) };
        let token = rejected.strip_prefix("Bearer ").unwrap_or(rejected);
        let access = Self::same_site(atlassian::access_after_rejection(app, *org_id, token), cloud_id)?;

        Ok(Some(format!("Bearer {}", access.token)))
    }

    /// The connection's access, as long as it still reaches the site this client was made for:
    /// a client never carries one organization's site over to another.
    fn same_site(found: ApiResult<CloudAccess>, cloud_id: &str) -> ApiResult<CloudAccess> {
        let access = found?;

        if access.cloud_id != cloud_id {
            return Err(ApiError::conflict(OTHER_SITE_NOW));
        }

        Ok(access)
    }

    /// One request, answered with JSON; `send` sends it signed with the `Authorization` header it
    /// is given. 429 and 5xx are tried again after a pause. A 401 is final, except that through
    /// Atlassian the token is renewed once a call and the request sent again: a token that has
    /// just run out does not end a long import, and one rejected again is not renewed in circles.
    /// A 409 is returned as an answer, for the caller to say what it means; it is never taken for
    /// a rejected token. Sending a write again is safe because Confluence refuses a second copy of
    /// one it already took: a change names the version it goes on top of (stale), a page created
    /// takes a title the space then has (a clash), and a page moved to the trash is not found.
    fn exchange(&self, send: impl Fn(&str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> ApiResult<(u16, Value)> {
        let call = |authorization: &str| {
            send(authorization).map_err(|error| outbound::refusal(&error).unwrap_or_else(|| ApiError::upstream(format!("Could not reach Confluence: {error}"))))
        };
        let mut pause = BACKOFF;
        let mut last_status = 0;
        let mut renewed = false;

        for attempt in 0..TRIES {
            if attempt > 0 {
                std::thread::sleep(pause);
                pause = BACKOFF * 2u32.pow(attempt);
            }

            let authorization = self.authorization()?;
            let mut response = call(&authorization)?;

            if response.status().as_u16() == 401 && !renewed {
                if let Some(fresh) = self.renewed(&authorization)? {
                    renewed = true;
                    response = call(&fresh)?;
                }
            }

            let status = response.status().as_u16();

            match status {
                // A page moved to the trash: there is nothing to say back.
                204 => return Ok((status, Value::Null)),
                200..=299 => {
                    return response
                        .body_mut()
                        .with_config()
                        .limit(MAX_ANSWER_BYTES)
                        .read_json::<Value>()
                        .map(|answer| (status, answer))
                        .map_err(|error| ApiError::upstream(format!("Confluence sent an answer that is not JSON ({error}); check the address")));
                }
                409 => return Ok((status, Value::Null)),
                400 => {
                    let answer = response.body_mut().with_config().limit(MAX_ANSWER_BYTES).read_json::<Value>().unwrap_or(Value::Null);

                    return Err(match answer["message"].as_str().map(str::trim).filter(|message| !message.is_empty()) {
                        Some(message) => ApiError::upstream(format!("Confluence did not take the request: {message}")),
                        None => ApiError::upstream(format!("Confluence answered with status {status}")),
                    });
                }
                401 => return Err(ApiError::upstream(REJECTED)),
                403 => return Err(ApiError::upstream(FORBIDDEN)),
                404 => {
                    return Err(ApiError::upstream(match self.auth {
                        Auth::Fixed(_) => NOT_FOUND,
                        Auth::Atlassian { .. } => NOT_ON_SITE,
                    }))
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
                other => return Err(ApiError::upstream(format!("Confluence answered with status {other}"))),
            }
        }

        Err(ApiError::upstream(format!("Confluence kept answering with status {last_status}; try again later")))
    }

    /// One GET, answered with JSON.
    fn get(&self, url: &str, query: &[(&str, String)]) -> ApiResult<Value> {
        let (status, answer) = self.exchange(|authorization| {
            let mut request = self.agent.get(url).header("Authorization", authorization).header("Accept", "application/json");

            for (name, value) in query {
                request = request.query(*name, value);
            }

            request.call()
        })?;

        match status {
            200..=299 => Ok(answer),
            other => Err(ApiError::upstream(format!("Confluence answered with status {other}"))),
        }
    }

    /// The address of the next page of results, when the answer names one on this server.
    fn next_url(&self, links: &Value) -> Option<String> {
        let next = links["next"].as_str()?;
        let context = links["context"].as_str().unwrap_or("");
        let relative = if !context.is_empty() && self.base.ends_with(context) && next.starts_with(context) { &next[context.len()..] } else { next };

        relative.starts_with('/').then(|| format!("{}{relative}", self.base))
    }

    /// Walks a paged listing: follows `_links.next` where the server gives it, and otherwise
    /// asks for the next `start` until a page comes back short.
    fn paged(&self, path: &str, query: &[(&str, String)], mut each: impl FnMut(&Value)) -> ApiResult<()> {
        let first = format!("{}{path}", self.base);
        let mut start = 0;
        let mut next: Option<String> = None;

        for _ in 0..MAX_REQUESTS {
            let answer = match &next {
                Some(url) => self.get(url, &[])?,
                None => {
                    let mut query = query.to_vec();
                    query.push(("limit", PAGE_SIZE.to_string()));
                    query.push(("start", start.to_string()));

                    self.get(&first, &query)?
                }
            };
            let results = answer["results"].as_array().map(Vec::as_slice).unwrap_or_default();
            let size = answer["size"].as_u64().map_or(results.len(), |size| size as usize);
            let limit = answer["limit"].as_u64().map_or(PAGE_SIZE, |limit| limit as usize);

            results.iter().for_each(&mut each);
            start += size;

            let following = self.next_url(&answer["_links"]);

            if size == 0 || results.is_empty() || (following.is_none() && size < limit) || (following.is_some() && following == next) {
                return Ok(());
            }

            next = following;
        }

        Err(ApiError::upstream("Confluence keeps sending more pages of results than a space can have"))
    }

    /// The site's own address (`https://<site>`), without Confluence's `/wiki`.
    fn site_address(&self) -> &str {
        self.site.strip_suffix("/wiki").unwrap_or(&self.site)
    }

    /// Whether `error` is a "not found" met through the organization's Atlassian connection.
    fn not_found_through_atlassian(error: &ApiError) -> bool {
        error.message == NOT_ON_SITE
    }

    /// A call about the whole site, the listing of its spaces: it never finds nothing on a site
    /// with Confluence, so through the connection "not found" means the site has no Confluence.
    fn about_the_site<T>(&self, result: ApiResult<T>) -> ApiResult<T> {
        result.map_err(|error| if Self::not_found_through_atlassian(&error) { no_confluence_on(self.site_address()) } else { error })
    }

    /// The cheapest call that proves the address and the token work.
    pub fn check(&self) -> ApiResult<()> {
        self.about_the_site(self.get(&format!("{}/rest/api/space", self.base), &[("limit", "1".to_string())]).map(|_| ()))
    }

    pub fn spaces(&self) -> ApiResult<Vec<RemoteSpace>> {
        let mut spaces = Vec::new();

        self.about_the_site(self.paged("/rest/api/space", &[], |space| {
            if let Some(key) = space["key"].as_str() {
                spaces.push(RemoteSpace { key: key.to_string(), name: space["name"].as_str().unwrap_or(key).to_string() });
            }
        }))?;

        Ok(spaces)
    }

    pub fn space_name(&self, key: &str) -> ApiResult<Option<String>> {
        let spaces = self.get(&format!("{}/rest/api/space", self.base), &[("spaceKey", key.to_string()), ("limit", "1".to_string())])?;

        Ok(spaces["results"][0]["name"].as_str().map(String::from))
    }

    /// Every page of a space, with body, version and ancestors. Through the connection, "not
    /// found" means the site has no such space, whether or not it has Confluence at all.
    pub fn pages(&self, space_key: &str) -> ApiResult<Vec<RemotePage>> {
        let mut pages = Vec::new();
        let query = [("spaceKey", space_key.to_string()), ("type", "page".to_string()), ("expand", "body.storage,version,ancestors".to_string())];

        self.paged("/rest/api/content", &query, |page| pages.extend(self.remote_page(page))).map_err(|error| {
            if Self::not_found_through_atlassian(&error) {
                ApiError::upstream(format!("The connected Atlassian site {} has no Confluence space {space_key}", self.site_address()))
            } else {
                error
            }
        })?;

        Ok(pages)
    }

    fn remote_page(&self, page: &Value) -> Option<RemotePage> {
        let id = text_of(&page["id"])?;
        let ancestors = page["ancestors"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|ancestor| Some(RemoteAncestor { id: text_of(&ancestor["id"])?, title: ancestor["title"].as_str().unwrap_or("").to_string() }))
            .collect();
        let url = match page["_links"]["webui"].as_str() {
            Some(path) if path.starts_with('/') => format!("{}{path}", self.site),
            _ => format!("{}/pages/viewpage.action?pageId={id}", self.site),
        };

        Some(RemotePage {
            title: page["title"].as_str().unwrap_or("").to_string(),
            version: page["version"]["number"].as_i64().unwrap_or(0),
            storage: page["body"]["storage"]["value"].as_str().map(String::from),
            ancestors,
            url,
            id,
        })
    }

    /// The address of one page; its id is Confluence's, and only ever digits and letters.
    fn content_url(&self, id: &str) -> ApiResult<String> {
        if id.is_empty() || !id.chars().all(|character| character.is_ascii_alphanumeric()) {
            return Err(ApiError::upstream(format!("\"{id}\" is not the id of a Confluence page")));
        }

        Ok(format!("{}/rest/api/content/{id}", self.base))
    }

    /// One page as Confluence has it now, with body and version.
    pub fn page(&self, id: &str) -> ApiResult<RemotePage> {
        let answer = self.get(&self.content_url(id)?, &[("expand", "body.storage,version,ancestors".to_string())])?;

        self.remote_page(&answer).ok_or_else(|| ApiError::upstream("Confluence sent a page without an id"))
    }

    /// The page of a space with this title, if there is one: Confluence keeps titles unique within a space.
    pub fn find_page(&self, space_key: &str, title: &str) -> ApiResult<Option<RemotePage>> {
        let query = [
            ("spaceKey", space_key.to_string()),
            ("title", title.to_string()),
            ("type", "page".to_string()),
            ("expand", "body.storage,version,ancestors".to_string()),
            ("limit", "1".to_string()),
        ];
        let answer = self.get(&format!("{}/rest/api/content", self.base), &query)?;

        Ok(answer["results"].as_array().and_then(|results| results.first()).and_then(|page| self.remote_page(page)))
    }

    /// Creates a page in a space, under the page `parent` or at the top of the space. Sent once
    /// more after a lost answer, it is refused, as a page with that title already exists.
    pub fn create_page(&self, space_key: &str, title: &str, parent: Option<&str>, storage: &str, message: &str) -> ApiResult<Made> {
        let ancestors: Vec<Value> = parent.map(|id| json!({ "id": id })).into_iter().collect();
        let body = json!({
            "type": "page",
            "status": "current",
            "title": title,
            "space": { "key": space_key },
            "ancestors": ancestors,
            "version": { "number": 1, "message": message, "minorEdit": false },
            "body": { "storage": { "value": storage, "representation": "storage" } },
        });
        let url = format!("{}/rest/api/content", self.base);
        let (status, answer) = self
            .exchange(|authorization| self.agent.post(url.as_str()).header("Authorization", authorization).header("Accept", "application/json").send_json(&body))
            .map_err(|error| if error.message == FORBIDDEN { ApiError::upstream(NO_CREATE) } else { error })?;

        if status == 409 {
            return Ok(Made::Clash);
        }

        let mut page = self.remote_page(&answer).ok_or_else(|| ApiError::upstream("Confluence sent a page without an id"))?;
        page.version = page.version.max(1);

        Ok(Made::Page(page))
    }

    /// Moves a page to the space's trash. Never purges: that takes `status=trashed`, which is
    /// never sent, so a page already in the trash is not found (404) rather than deleted for good.
    pub fn trash_page(&self, id: &str) -> ApiResult<()> {
        let url = self.content_url(id)?;

        let (status, _) = self
            .exchange(|authorization| self.agent.delete(url.as_str()).header("Authorization", authorization).header("Accept", "application/json").call())
            .map_err(|error| if error.message == FORBIDDEN { ApiError::upstream(NO_DELETE) } else { error })?;

        // A refusal (409) is not a page moved to the trash.
        match status {
            200..=299 => Ok(()),
            other => Err(ApiError::upstream(format!("Confluence answered with status {other}"))),
        }
    }

    /// Stores a new version of a page's body, on top of version `version - 1` only. The title is
    /// sent as Confluence has it, so the page is never renamed.
    pub fn update_page(&self, id: &str, title: &str, version: i64, storage: &str, message: &str) -> ApiResult<Put> {
        let url = self.content_url(id)?;
        let body = json!({
            "id": id,
            "type": "page",
            "status": "current",
            "title": title,
            "version": { "number": version, "message": message, "minorEdit": false },
            "body": { "storage": { "value": storage, "representation": "storage" } },
        });
        let answer = self.exchange(|authorization| {
            self.agent.put(url.as_str()).header("Authorization", authorization).header("Accept", "application/json").send_json(&body)
        });

        match answer {
            Ok((409, _)) => Ok(Put::Stale),
            Ok((_, answer)) => Ok(Put::Saved(answer["version"]["number"].as_i64().unwrap_or(version))),
            Err(error) if error.message == FORBIDDEN => Err(ApiError::upstream(NO_WRITE)),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_addresses_are_accepted_except_on_this_machine() {
        assert_eq!(clean_base_url(" https://example.atlassian.net/wiki/ ").unwrap(), "https://example.atlassian.net/wiki");
        assert_eq!(clean_base_url("https://confluence.example.com:8443").unwrap(), "https://confluence.example.com:8443");
        assert_eq!(clean_base_url("http://127.0.0.1:8090/confluence").unwrap(), "http://127.0.0.1:8090/confluence");
        assert_eq!(clean_base_url("http://localhost").unwrap(), "http://localhost");

        for refused in [
            "http://confluence.example.com",
            "http://127.0.0.1.example.com",
            "http://localhost.example.com/wiki",
            "http://user@127.0.0.1",
            "ftp://example.com",
            "example.atlassian.net/wiki",
            "https://",
            "https://exa mple.com",
            "https://example.com/wiki?x=1",
            "https://user:secret@example.com",
            "",
        ] {
            assert!(clean_base_url(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_origin_is_what_a_token_is_bound_to() {
        assert_eq!(origin("https://Example.atlassian.net/wiki"), "https://example.atlassian.net");
        assert_eq!(origin("https://example.atlassian.net"), origin("https://example.atlassian.net/wiki/x"));
        assert_ne!(origin("https://example.atlassian.net"), origin("https://example.atlassian.net:8443"));
        assert_ne!(origin("http://localhost:8090"), origin("https://localhost:8090"));
    }

    #[test]
    fn the_authorization_header_depends_on_the_e_mail() {
        assert_eq!(authorization("", "pat-123"), "Bearer pat-123");
        assert_eq!(authorization(" anna@example.com ", "api-token"), "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4=");
    }
}
