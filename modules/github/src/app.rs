//! The instance's GitHub App: its registration, the tokens it mints for an installation, and
//! the installations team-hub knows about. One app per instance; each company installs it.
//! Everything that talks to GitHub blocks on the network, so it runs on a plain thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_app::app::get_setting;
use hub_app::db::{query_all, query_one};
use hub_app::outbound;
use hub_app::secrets::get_secret;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client::{api_url, clean_api_url, GithubClient};

pub const APP_SETTING: &str = "github:app";
pub const WEB_URL_SETTING: &str = "github:web_url";
pub const DEFAULT_WEB_URL: &str = "https://github.com";
pub const APP_KEY_SECRET: &str = "github.app.private_key";
pub const APP_WEBHOOK_SECRET: &str = "github.app.webhook_secret";
pub const APP_CLIENT_SECRET: &str = "github.app.client_secret";

/// A value handed to GitHub and expected back is good for this long.
const STATE_MINUTES: i64 = 60;
/// An installation token lives an hour; a new one is asked for when less than this is left.
const TOKEN_MARGIN_MINUTES: i64 = 5;
const REPO_PAGES: usize = 50;

/// What GitHub said about the app when it was registered from the manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRegistration {
    pub id: i64,
    pub slug: String,
    pub client_id: String,
    pub name: String,
    pub owner: Option<String>,
    pub html_url: Option<String>,
}

/// An installation as GitHub describes it, in a webhook or through the API.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallationInfo {
    pub id: i64,
    pub account_login: String,
    /// GitHub's number of the account; it stays when the account is renamed.
    pub account_id: Option<i64>,
    pub account_type: String,
    pub repository_selection: String,
    pub suspended: bool,
}

impl InstallationInfo {
    pub fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            id: value["id"].as_i64()?,
            account_login: value["account"]["login"].as_str()?.to_string(),
            account_id: value["account"]["id"].as_i64(),
            account_type: value["account"]["type"].as_str().or_else(|| value["target_type"].as_str()).unwrap_or("User").to_string(),
            repository_selection: value["repository_selection"].as_str().unwrap_or("selected").to_string(),
            suspended: !value["suspended_at"].is_null(),
        })
    }
}

/// A repository an installation reaches.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallationRepo {
    pub github_id: i64,
    pub owner: String,
    pub name: String,
    pub default_branch: Option<String>,
}

impl InstallationRepo {
    pub fn from_value(value: &Value) -> Option<Self> {
        let (owner, name) = value["full_name"].as_str()?.split_once('/')?;

        Some(Self {
            github_id: value["id"].as_i64()?,
            owner: owner.to_string(),
            name: name.to_string(),
            default_branch: value["default_branch"].as_str().map(String::from),
        })
    }
}

pub fn web_url(app: &App) -> ApiResult<String> {
    Ok(app.read(|connection| get_setting::<String>(connection, WEB_URL_SETTING))?.unwrap_or_else(|| DEFAULT_WEB_URL.to_string()))
}

/// GitHub's web address takes the same rule as its API address: HTTPS, or this machine.
pub fn clean_web_url(url: &str) -> ApiResult<String> {
    clean_api_url(url).map_err(|_| ApiError::bad_request("The GitHub address must start with https://"))
}

pub fn registration(connection: &Connection) -> ApiResult<Option<AppRegistration>> {
    get_setting::<AppRegistration>(connection, APP_SETTING)
}

fn secret(app: &App, name: &str) -> ApiResult<String> {
    app.read(|connection| get_secret(connection, &app.config.secret_key, name))?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))
}

fn pem_der(pem: &str) -> ApiResult<Vec<u8>> {
    let body: String = pem.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("-----")).collect();

    STANDARD.decode(body).map_err(|_| ApiError::internal("the GitHub App's private key is not a PEM file"))
}

/// A JSON Web Token signed with the app's private key, which GitHub takes as the app itself.
/// GitHub hands out a PKCS#1 key; a PKCS#8 one (pasted after a rotation) works too.
pub fn app_jwt(pem: &str, issuer: &str) -> ApiResult<String> {
    let der = pem_der(pem)?;
    let key = RsaKeyPair::from_der(&der)
        .or_else(|_| RsaKeyPair::from_pkcs8(&der))
        .map_err(|_| ApiError::internal("the GitHub App's private key cannot be read"))?;
    let now = Utc::now().timestamp();
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    // Issued a minute ago against clock drift; GitHub refuses one that lives more than ten minutes.
    let claims = URL_SAFE_NO_PAD.encode(json!({ "iat": now - 60, "exp": now + 9 * 60, "iss": issuer }).to_string());
    let message = format!("{header}.{claims}");
    let mut signature = vec![0; key.public().modulus_len()];

    key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), message.as_bytes(), &mut signature)
        .map_err(|_| ApiError::internal("the GitHub App's token could not be signed"))?;

    Ok(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// A client that speaks to GitHub as the app (for its own endpoints).
pub fn as_app(app: &App) -> ApiResult<GithubClient> {
    let registration = app.read(registration)?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))?;
    let pem = secret(app, APP_KEY_SECRET)?;

    Ok(GithubClient::new(api_url(app)?, Some(app_jwt(&pem, &registration.client_id)?), &app.config.outbound))
}

type TokenCache = HashMap<(PathBuf, i64), (String, DateTime<Utc>)>;

/// Installation tokens, kept only in memory. Keyed by the database too, so two applications in
/// one process (tests) never share one.
static TOKENS: LazyLock<Mutex<TokenCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A token for one installation, minted when none is held or the one held is about to expire.
pub fn installation_token(app: &App, installation: i64) -> ApiResult<String> {
    let key = (app.config.database_path(), installation);

    if let Some((token, expires)) = TOKENS.lock().map_err(|_| ApiError::internal("the token cache is poisoned"))?.get(&key) {
        if *expires - Utc::now() > ChronoDuration::minutes(TOKEN_MARGIN_MINUTES) {
            return Ok(token.clone());
        }
    }

    let answer = as_app(app)?.request("POST", &format!("/app/installations/{installation}/access_tokens"), Some(&json!({})))?;
    let token = answer["token"].as_str().ok_or_else(|| ApiError::upstream("GitHub did not hand out an installation token"))?.to_string();
    let expires = answer["expires_at"]
        .as_str()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() + ChronoDuration::minutes(55));

    TOKENS.lock().map_err(|_| ApiError::internal("the token cache is poisoned"))?.insert(key, (token.clone(), expires));

    Ok(token)
}

pub fn forget_installation_token(app: &App, installation: i64) {
    if let Ok(mut tokens) = TOKENS.lock() {
        tokens.remove(&(app.config.database_path(), installation));
    }
}

/// An installation as GitHub describes it now, asked as the app.
pub fn fetch_installation(app: &App, installation: i64) -> ApiResult<InstallationInfo> {
    let value = as_app(app)?.get(&format!("/app/installations/{installation}"))?;

    InstallationInfo::from_value(&value).ok_or_else(|| ApiError::upstream("GitHub described the installation in a way TeamHub does not understand"))
}

/// Every repository the installation reaches, page by page.
pub fn fetch_installation_repos(app: &App, installation: i64) -> ApiResult<Vec<InstallationRepo>> {
    let client = GithubClient::new(api_url(app)?, Some(installation_token(app, installation)?), &app.config.outbound);
    let mut repos = Vec::new();

    for page in 1..=REPO_PAGES {
        let batch = client.get(&format!("/installation/repositories?per_page=100&page={page}"))?;
        let batch = batch["repositories"].as_array().cloned().unwrap_or_default();
        let last = batch.len() < 100;
        repos.extend(batch.iter().filter_map(InstallationRepo::from_value));

        if last {
            break;
        }
    }

    Ok(repos)
}

/// What GitHub hands out for a person who authorized the app: their user token, and, when the
/// app has expiring user tokens turned on, how long it lives and the refresh token that renews it.
#[derive(Debug, Clone, PartialEq)]
pub struct UserGrant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Seconds until `access_token` expires.
    pub expires_in: Option<i64>,
    /// Seconds until `refresh_token` expires.
    pub refresh_token_expires_in: Option<i64>,
}

/// GitHub's answer to a request for a user token: the grant, or the error code and reason it
/// refused with.
/// Takes back what a person granted the app on GitHub, with every token it gave them, once
/// they unlink their account: the app is then no longer listed among their authorized ones.
/// GitHub takes the app's client id and secret as Basic credentials here, not a bearer token;
/// a grant already gone is not an error.
pub fn revoke_grant(app: &App, access_token: &str) -> ApiResult<()> {
    let registration = app.read(registration)?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))?;
    let basic = STANDARD.encode(format!("{}:{}", registration.client_id, secret(app, APP_CLIENT_SECRET)?));
    let config = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).http_status_as_error(false);
    let agent = app.config.outbound.agent(config);
    let response = agent
        .delete(format!("{}/applications/{}/grant", api_url(app)?, registration.client_id))
        .header("Authorization", format!("Basic {basic}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", "team-hub")
        .force_send_body()
        .send_json(json!({ "access_token": access_token }))
        .map_err(|error| outbound::refusal(&error).unwrap_or_else(|| ApiError::upstream(format!("GitHub is unreachable: {error}"))))?;

    match response.status().as_u16() {
        204 | 404 => Ok(()),
        status => Err(ApiError::upstream(format!("GitHub answered {status} when the grant was revoked"))),
    }
}

fn token_grant(app: &App, mut body: Value) -> ApiResult<Result<UserGrant, (String, String)>> {
    let registration = app.read(registration)?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))?;
    body["client_id"] = json!(registration.client_id);
    body["client_secret"] = json!(secret(app, APP_CLIENT_SECRET)?);
    let config = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).http_status_as_error(false);
    let agent = app.config.outbound.agent(config);
    let mut response = agent
        .post(format!("{}/login/oauth/access_token", web_url(app)?))
        .header("Accept", "application/json")
        .header("User-Agent", "team-hub")
        .send_json(body)
        .map_err(|error| outbound::refusal(&error).unwrap_or_else(|| ApiError::upstream(format!("GitHub is unreachable: {error}"))))?;
    let status = response.status();
    let value: Value = serde_json::from_str(&response.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null);

    if let Some(token) = value["access_token"].as_str() {
        return Ok(Ok(UserGrant {
            access_token: token.to_string(),
            refresh_token: value["refresh_token"].as_str().filter(|token| !token.is_empty()).map(String::from),
            expires_in: value["expires_in"].as_i64(),
            refresh_token_expires_in: value["refresh_token_expires_in"].as_i64(),
        }));
    }

    if status.is_server_error() {
        return Err(ApiError::upstream(format!("GitHub answered {status}")));
    }

    let code = value["error"].as_str().unwrap_or("").to_string();
    let reason = value["error_description"].as_str().or_else(|| value["error"].as_str()).unwrap_or("no details").to_string();

    Ok(Err((code, reason)))
}

/// Trades the code GitHub sent back after a person authorized the app for their user token.
pub fn exchange_code(app: &App, code: &str) -> ApiResult<UserGrant> {
    token_grant(app, json!({ "code": code }))?.map_err(|(_, reason)| ApiError::upstream(format!("GitHub did not accept the authorization: {reason}")))
}

/// Renews a person's user token with their refresh token. `None` when GitHub refuses the refresh
/// token itself (`bad_refresh_token`: it expired, or was used or revoked), when only a new
/// authorization helps. Any other failure is an error, and the refresh token stays good.
pub fn refresh_user_token(app: &App, refresh_token: &str) -> ApiResult<Option<UserGrant>> {
    match token_grant(app, json!({ "grant_type": "refresh_token", "refresh_token": refresh_token }))? {
        Ok(grant) => Ok(Some(grant)),
        Err((code, _)) if code == "bad_refresh_token" => Ok(None),
        Err((_, reason)) => Err(ApiError::upstream(format!("GitHub did not renew the token: {reason}"))),
    }
}

/// The GitHub account a user token belongs to: its id and login.
pub fn fetch_user(app: &App, user_token: &str) -> ApiResult<(i64, String)> {
    let value = GithubClient::new(api_url(app)?, Some(user_token.to_string()), &app.config.outbound).get("/user")?;

    match (value["id"].as_i64(), value["login"].as_str().filter(|login| !login.is_empty())) {
        (Some(id), Some(login)) => Ok((id, login.to_string())),
        _ => Err(ApiError::upstream("GitHub did not say whose account this is")),
    }
}

/// The installations of this app a person's user token can reach.
pub fn user_installation_ids(app: &App, user_token: &str) -> ApiResult<Vec<i64>> {
    let client = GithubClient::new(api_url(app)?, Some(user_token.to_string()), &app.config.outbound);
    let mut ids = Vec::new();

    for page in 1..=REPO_PAGES {
        let batch = client.get(&format!("/user/installations?per_page=100&page={page}"))?;
        let batch = batch["installations"].as_array().cloned().unwrap_or_default();
        let last = batch.len() < 100;
        ids.extend(batch.iter().filter_map(|installation| installation["id"].as_i64()));

        if last {
            break;
        }
    }

    Ok(ids)
}

/// Refuses unless the GitHub account `github_user_id`, whose user token `user_token` is, manages
/// the account the installation is on: it is that user account itself, or an owner (`admin`) of
/// that organization. Seeing an installation is not enough: GitHub lists one to everybody who can
/// reach one of its repositories. The account is the one GitHub describes to the app, never one
/// the browser sent. GitHub tells who owns an organization only to an app with the organization
/// permission Members (read), once the installation has accepted it.
pub fn check_manages(app: &App, user_token: &str, github_user_id: i64, info: &InstallationInfo) -> ApiResult<()> {
    match info.account_type.as_str() {
        "Organization" => {
            let client = GithubClient::new(api_url(app)?, Some(user_token.to_string()), &app.config.outbound);
            let path = format!("/user/memberships/orgs/{}", crate::app_routes::encode(&info.account_login));
            let answer = client.send("GET", &path, None, &[])?;

            match answer.status {
                200 if answer.body["state"] == "active" && answer.body["role"] == "admin" => Ok(()),
                // A member who is not an owner, one whose invitation waits, or no member at all.
                200 | 404 => Err(ApiError::forbidden(format!("Only an owner of the GitHub organization {} can connect its installation", info.account_login))),
                // GitHub gives its reason; the usual ones are listed for when it does not.
                403 => Err(ApiError::forbidden(format!(
                    "GitHub does not tell TeamHub who owns {} ({}). The GitHub App needs the organization permission Members (read), accepted on this installation; the organization may also have blocked the app, or ask for a SAML single sign-on session when you authorize it",
                    info.account_login,
                    answer.body["message"].as_str().unwrap_or("no details")
                ))),
                status => Err(ApiError::upstream(format!("GitHub answered {status} when asked who owns {}", info.account_login))),
            }
        }
        "User" if info.account_id == Some(github_user_id) => Ok(()),
        _ => Err(ApiError::forbidden(format!("The installation is on the GitHub account {}; only that account can connect it", info.account_login))),
    }
}

/// Records an installation; `claimed_by` is set only once its owner has been checked, and a
/// later report of the same installation never unsets it. The installation belongs to the
/// organization of whoever claimed it, and to none before. An uninstalled one stays uninstalled:
/// GitHub gives a new installation a new number, and deliveries can arrive out of order.
pub fn upsert_installation(connection: &Connection, info: &InstallationInfo, claimed_by: Option<&AuthUser>, now: &str) -> ApiResult<()> {
    let suspended = info.suspended.then_some(now);
    let (claimed_by, org_id) = claimed_by.map(|user| (user.id, user.org)).unzip();

    connection.execute(
        "INSERT INTO gh_installation (id, account_login, account_type, repository_selection, claimed_by, claimed_at, suspended_at, created_at, updated_at, org_id)
         VALUES (?1, ?2, ?3, ?4, ?5, CASE WHEN ?5 IS NULL THEN NULL ELSE ?7 END, ?6, ?7, ?7, ?8)
         ON CONFLICT (id) DO UPDATE SET
             account_login = excluded.account_login,
             account_type = excluded.account_type,
             repository_selection = excluded.repository_selection,
             suspended_at = CASE WHEN excluded.suspended_at IS NULL THEN NULL ELSE coalesce(gh_installation.suspended_at, excluded.suspended_at) END,
             claimed_by = coalesce(excluded.claimed_by, gh_installation.claimed_by),
             claimed_at = CASE WHEN excluded.claimed_by IS NULL THEN gh_installation.claimed_at ELSE excluded.claimed_at END,
             org_id = coalesce(excluded.org_id, gh_installation.org_id),
             updated_at = excluded.updated_at",
        (info.id, &info.account_login, &info.account_type, &info.repository_selection, claimed_by, suspended, now, org_id),
    )?;

    Ok(())
}

/// Replaces what is stored of an installation's repositories.
pub fn store_installation_repos(connection: &Connection, installation: i64, repos: &[InstallationRepo]) -> ApiResult<()> {
    connection.execute("DELETE FROM gh_installation_repo WHERE installation_id = ?1", [installation])?;

    for repo in repos {
        add_installation_repo(connection, installation, repo)?;
    }

    Ok(())
}

pub fn add_installation_repo(connection: &Connection, installation: i64, repo: &InstallationRepo) -> ApiResult<()> {
    connection.execute(
        "INSERT INTO gh_installation_repo (installation_id, github_id, owner, name, default_branch) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (installation_id, github_id) DO UPDATE SET owner = excluded.owner, name = excluded.name,
             default_branch = coalesce(excluded.default_branch, gh_installation_repo.default_branch)",
        (installation, repo.github_id, &repo.owner, &repo.name, &repo.default_branch),
    )?;

    Ok(())
}

/// Whether events and tokens of this installation are used: someone claimed it, and it is
/// neither uninstalled nor suspended.
const ACTIVE: &str = "i.claimed_by IS NOT NULL AND i.removed_at IS NULL AND i.suspended_at IS NULL";

/// `owner/name` of every repository an active installation of `org_id` reaches, in alphabetical
/// order.
pub fn reachable_repos(connection: &Connection, org_id: Id) -> ApiResult<Vec<String>> {
    query_all(
        connection,
        &format!(
            "SELECT DISTINCT r.owner || '/' || r.name AS full_name FROM gh_installation_repo r
             JOIN gh_installation i ON i.id = r.installation_id
             WHERE {ACTIVE} AND i.org_id = ?1 ORDER BY full_name COLLATE NOCASE"
        ),
        [org_id],
        |row| row.get(0),
    )
}

pub fn installation_active(connection: &Connection, installation: i64) -> ApiResult<bool> {
    Ok(installation_org(connection, installation)?.is_some())
}

/// The organization an active installation belongs to; none for one that is not active.
pub fn installation_org(connection: &Connection, installation: i64) -> ApiResult<Option<Id>> {
    query_one(connection, &format!("SELECT i.org_id FROM gh_installation i WHERE i.id = ?1 AND {ACTIVE}"), [installation], |row| row.get(0))
}

/// The active installation of `org_id` that reaches a repository, if any. Another organization's
/// installation is never used for it, even when it reaches the same repository.
pub fn installation_for(connection: &Connection, org_id: Id, owner: &str, name: &str) -> ApiResult<Option<i64>> {
    query_one(
        connection,
        &format!(
            "SELECT r.installation_id FROM gh_installation_repo r JOIN gh_installation i ON i.id = r.installation_id
             WHERE r.owner = ?1 AND r.name = ?2 AND i.org_id = ?3 AND {ACTIVE} ORDER BY i.claimed_at LIMIT 1"
        ),
        (owner, name, org_id),
        |row| row.get(0),
    )
}

/// The installation `repository_token` makes a token for `repo` with, and the repository's name
/// as stored: only for a repository on GitHub connected to the project and reached by an active
/// installation of the project's organization; `None` otherwise. Read from what is stored, so it
/// also tells, without asking GitHub, whether a runner could be given a token for it (TEAM-96).
pub fn reaching_installation(connection: &Connection, project_id: Id, repo: &str) -> ApiResult<Option<(i64, String)>> {
    let Some((owner, name)) = repo.trim().split_once('/') else { return Ok(None) };
    let connected: Option<(String, String)> = query_one(
        connection,
        "SELECT owner, name FROM gh_repo WHERE host = 'github' AND project_id = ?1 AND owner = ?2 AND name = ?3",
        (project_id, owner, name),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some((owner, name)) = connected else { return Ok(None) };
    let org_id = hub_app::services::orgs::project_org(connection, project_id)?;

    Ok(installation_for(connection, org_id, &owner, &name)?.map(|installation| (installation, name)))
}

/// A token for a runner's work in `repo`: it reaches that one repository and may only read and
/// write its contents. Given only for a repository connected to the project and reached by an
/// installation of the project's organization; `None` otherwise, as for one that is not
/// connected at all. Never cached: each piece of work gets a token of its own.
pub fn repository_token(app: &App, project_id: Id, repo: &str) -> ApiResult<Option<hub_app::RepositoryToken>> {
    let Some((installation, name)) = app.read(|connection| reaching_installation(connection, project_id, repo))? else { return Ok(None) };

    let body = json!({ "repositories": [name], "permissions": { "contents": "write" } });
    let answer = as_app(app)?.request("POST", &format!("/app/installations/{installation}/access_tokens"), Some(&body))?;
    let token = answer["token"].as_str().ok_or_else(|| ApiError::upstream("GitHub did not hand out an installation token"))?.to_string();
    let expires_at = answer["expires_at"]
        .as_str()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() + ChronoDuration::minutes(55))
        .to_rfc3339_opts(SecondsFormat::Secs, true);

    Ok(Some(hub_app::RepositoryToken { token, expires_at }))
}

pub fn installation_reaches(connection: &Connection, installation: i64, full_name: &str) -> ApiResult<bool> {
    let Some((owner, name)) = full_name.split_once('/') else { return Ok(false) };
    let found: Option<i64> = query_one(
        connection,
        "SELECT github_id FROM gh_installation_repo WHERE installation_id = ?1 AND owner = ?2 AND name = ?3",
        (installation, owner, name),
        |row| row.get(0),
    )?;

    Ok(found.is_some())
}

pub fn any_active_installation(connection: &Connection) -> ApiResult<bool> {
    let found: Option<i64> = query_one(connection, &format!("SELECT i.id FROM gh_installation i WHERE {ACTIVE} LIMIT 1"), [], |row| row.get(0))?;

    Ok(found.is_some())
}

/// Stores a one-use value for a trip to GitHub and back, which ends where it starts: with the person, in
/// their browser session (`auth::session_hash`) and in the organization it acts in.
pub fn new_state(connection: &Connection, user: &AuthUser, session: Option<&str>, kind: &str, installation: Option<i64>, now: &str) -> ApiResult<String> {
    let session = session.ok_or_else(ApiError::unauthorized)?;
    let state = hub_app::auth::random_token()?;
    let cutoff = (Utc::now() - ChronoDuration::minutes(STATE_MINUTES)).to_rfc3339_opts(SecondsFormat::Millis, true);

    connection.execute("DELETE FROM gh_oauth_state WHERE created_at < ?1", [&cutoff])?;
    connection.execute(
        "INSERT INTO gh_oauth_state (state, user_id, kind, installation_id, created_at, session_hash, org_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (&state, user.id, kind, installation, now, session, user.org),
    )?;

    Ok(state)
}

/// Uses up a value handed to GitHub. It counts only for the person it was made for, in the browser
/// session that started the trip and while that acts in the same organization, for the same kind of
/// trip, within the hour. `Some(installation)` when it was found.
pub fn take_state(connection: &Connection, state: &str, user: &AuthUser, session: Option<&str>, kind: &str) -> ApiResult<Option<Option<i64>>> {
    let found: Option<(Option<i64>, String)> = query_one(
        connection,
        "SELECT installation_id, created_at FROM gh_oauth_state WHERE state = ?1 AND user_id = ?2 AND kind = ?3 AND session_hash = ?4 AND org_id = ?5",
        (state, user.id, kind, session, user.org),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some((installation, created)) = found else { return Ok(None) };

    // Only where it was started is it used up: anybody else, or the person elsewhere, cannot spend it.
    connection.execute("DELETE FROM gh_oauth_state WHERE state = ?1", [state])?;
    let fresh = DateTime::parse_from_rfc3339(&created)
        .map(|at| Utc::now() - at.with_timezone(&Utc) < ChronoDuration::minutes(STATE_MINUTES))
        .unwrap_or(false);

    Ok(fresh.then_some(installation))
}

/// The installations of `org_id`, newest first. One nobody has claimed yet belongs to no
/// organization and is listed to none: claiming it goes through the person's GitHub authorization.
pub fn installations(connection: &Connection, org_id: Id) -> ApiResult<Vec<crate::model::GithubInstallation>> {
    query_all(
        connection,
        "SELECT i.id, i.account_login, i.account_type, i.repository_selection, u.name, i.claimed_at, i.suspended_at, i.removed_at,
                (SELECT count(*) FROM gh_installation_repo r WHERE r.installation_id = i.id)
         FROM gh_installation i LEFT JOIN user u ON u.id = i.claimed_by
         WHERE i.org_id = ?1
         ORDER BY i.removed_at IS NOT NULL, i.created_at DESC",
        [org_id],
        |row| {
            let claimed_by: Option<String> = row.get(4)?;
            let suspended: Option<String> = row.get(6)?;
            let removed: Option<String> = row.get(7)?;
            let state = if removed.is_some() {
                "removed"
            } else if suspended.is_some() {
                "suspended"
            } else if claimed_by.is_some() {
                "connected"
            } else {
                "unclaimed"
            };

            Ok(crate::model::GithubInstallation {
                id: row.get(0)?,
                account_login: row.get(1)?,
                account_type: row.get(2)?,
                repository_selection: row.get(3)?,
                claimed_by,
                claimed_at: row.get(5)?,
                state: state.to_string(),
                repos: row.get(8)?,
            })
        },
    )
}

/// The manifest GitHub registers the app from: what it may do, which events it gets, and where
/// it sends people and events back. Workflows stays off: changing CI files is not granted.
pub fn manifest(base_url: &str) -> Value {
    let base = base_url.trim_end_matches('/');
    let host = base.split("://").nth(1).unwrap_or(base);
    // GitHub takes at most 34 characters for an app's name.
    let host: String = host.chars().take(23).collect();

    json!({
        "name": format!("TeamHub ({host})"),
        "url": base,
        "public": true,
        "hook_attributes": { "url": format!("{base}/hooks/github/app/events"), "active": true },
        "redirect_url": format!("{base}/hooks/github/app/created"),
        "setup_url": format!("{base}/hooks/github/app/setup"),
        "callback_urls": [format!("{base}/hooks/github/app/authorized")],
        "request_oauth_on_install": false,
        "setup_on_update": false,
        "default_permissions": {
            "contents": "write",
            "pull_requests": "write",
            "checks": "read",
            "statuses": "read",
            "metadata": "read",
            // Who owns a GitHub organization: only one of its owners connects its installation.
            "members": "read"
        },
        "default_events": ["push", "pull_request", "pull_request_review", "check_suite", "status", "create", "delete", "repository"]
    })
}
