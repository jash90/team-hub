//! Routes of the instance's GitHub App: the operator registers it from a manifest, an
//! administrator installs it on a GitHub account, and GitHub sends every installation's events
//! to one webhook.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hub_app::app::set_setting;
use hub_app::auth::{session_hash, MaybeUser};
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::secrets::{clear_secret, get_secret, secret_hint, set_secret};
use hub_app::services::audit::{self, Target};
use hub_app::services::org_deletion;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::dev::CodeHost;
use hub_core::{AuditKind, Id};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::actions::run_actions;
use crate::app::{
    add_installation_repo, check_manages, exchange_code, fetch_installation, fetch_installation_repos, fetch_user, forget_installation_token, installation_active,
    installation_org, installation_reaches, installations, manifest, new_state, registration, store_installation_repos, take_state,
    upsert_installation, user_installation_ids, web_url, AppRegistration, InstallationInfo, InstallationRepo, APP_CLIENT_SECRET, APP_KEY_SECRET,
    APP_SETTING, APP_WEBHOOK_SECRET,
};
use crate::client::api_url;
use crate::ingest::{ingest, Ingested};
use crate::model::{GithubAppState, GithubUnfinishedInstallation};
use crate::routes::{require_operator, signature_matches};

type Reply<T> = ApiResult<Json<T>>;

/// Where a person lands back in team-hub after a trip to GitHub.
const SETTINGS_PAGE: &str = "/settings/github";

fn base(app: &App) -> String {
    app.config.base_url.trim_end_matches('/').to_string()
}

/// GitHub delivers events and sends people back only to an address it can reach; so does GitLab.
pub fn base_url_usable(app: &App) -> bool {
    let base = base(app);
    let host = base.strip_prefix("https://").unwrap_or("");
    let host = host.split(['/', ':']).next().unwrap_or("");

    !host.is_empty() && host != "localhost" && !host.starts_with("127.") && host != "[::1]"
}

pub(crate) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

pub(crate) fn redirect(location: String) -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response()
}

fn back(parameter: &str, value: &str) -> Response {
    redirect(format!("{SETTINGS_PAGE}?{parameter}={}", encode(value)))
}

/// GitHub's page where a person authorizes the app. It sends them back, with `state`, to the one
/// callback address the app was registered with.
pub(crate) fn authorize_url(app: &App, client_id: &str, state: &str) -> ApiResult<String> {
    let callback = format!("{}/hooks/github/app/authorized", base(app));

    Ok(format!("{}/login/oauth/authorize?client_id={}&state={state}&redirect_uri={}", web_url(app)?, encode(client_id), encode(&callback)))
}

/// A browser return from GitHub: an error goes back to the settings page as a message, not as
/// JSON nobody reads.
fn finish(outcome: ApiResult<Response>) -> Response {
    outcome.unwrap_or_else(|error| back("error", &error.message))
}

fn signed_in(user: MaybeUser) -> ApiResult<AuthUser> {
    user.user.ok_or_else(|| ApiError::forbidden("Sign in to TeamHub as an administrator, then try again"))
}

/// An owner who connects an installation in the browser, signed in: the GitHub account they
/// linked speaks for them, so an API token of theirs that leaked connects nothing with it.
fn connecting_owner(user: MaybeUser) -> ApiResult<AuthUser> {
    let user = signed_in(user)?;
    may_connect(&user)?;

    Ok(user)
}

fn may_connect(user: &AuthUser) -> ApiResult<()> {
    user.require_owner()?;

    if user.via_token {
        return Err(ApiError::forbidden("Connect an installation in the browser, signed in, not with an API token"));
    }

    Ok(())
}

/// The app and, for an owner, the installations of the organization they act in. The instance's
/// administrator who owns no organization there sees the app alone.
pub fn state(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<GithubAppState> {
    let org_id = user.is_owner().then_some(user.org);
    let registration = registration(connection)?;
    let web =
        hub_app::app::get_setting::<String>(connection, crate::app::WEB_URL_SETTING)?.unwrap_or_else(|| crate::app::DEFAULT_WEB_URL.to_string());
    // `org_id` is NULL for whoever owns no organization here, and matches no row.
    let unfinished = query_all(
        connection,
        "SELECT u.installation_id, p.name, u.started_at FROM gh_unfinished_installation u
         LEFT JOIN user p ON p.id = u.started_by
         WHERE u.org_id = ?1
           -- Only its own claim settles it: another organization's installation is one like any other.
           AND NOT EXISTS (SELECT 1 FROM gh_installation i WHERE i.id = u.installation_id AND i.org_id = u.org_id AND i.claimed_by IS NOT NULL)
         ORDER BY u.started_at DESC, u.installation_id",
        [org_id],
        |row| {
            let installation_id: i64 = row.get(0)?;

            Ok(GithubUnfinishedInstallation {
                installation_id,
                started_by: row.get(1)?,
                started_at: row.get(2)?,
                finish_url: (!user.confined).then(|| format!("/hooks/github/app/setup?installation_id={installation_id}&setup_action=install")),
            })
        },
    )?;

    Ok(GithubAppState {
        registered: registration.is_some(),
        name: registration.as_ref().map(|found| found.name.clone()),
        slug: registration.as_ref().map(|found| found.slug.clone()),
        html_url: registration.as_ref().and_then(|found| found.html_url.clone()),
        owner: registration.as_ref().and_then(|found| found.owner.clone()),
        private_key_hint: secret_hint(connection, APP_KEY_SECRET)?,
        install_url: registration.as_ref().map(|found| format!("{web}/apps/{}/installations/new", found.slug)),
        web_url: web,
        base_url_usable: base_url_usable(app),
        base_url: base(app),
        installations: match org_id {
            Some(org_id) => installations(connection, org_id)?,
            None => Vec::new(),
        },
        unfinished,
    })
}

/// For the organization's owners, who connect its installations, and for the instance's
/// administrator, who registers and removes the app whichever organization they act in.
pub async fn get_app(State(app): State<App>, user: AuthUser) -> Reply<GithubAppState> {
    if !user.is_owner() {
        require_operator(&user)?;
    }

    app.run(move |app| app.read(|connection| state(app, connection, &user))).await.map(Json)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ManifestInput {
    /// A GitHub organization to register the app under; blank registers it under the person's
    /// own account.
    organization: Option<String>,
    /// GitHub's web address, for GitHub Enterprise Server; blank keeps the stored one.
    web_url: Option<String>,
}

/// What the browser posts to GitHub to register the app: GitHub's form address and the manifest.
pub async fn create_manifest(State(app): State<App>, user: AuthUser, headers: HeaderMap, Json(input): Json<ManifestInput>) -> Reply<Value> {
    require_operator(&user)?;

    // It is finished in the browser session that started it.
    if user.via_token {
        return Err(ApiError::forbidden("The GitHub App is registered in the browser, signed in, not with an API token"));
    }

    let session = session_hash(&headers);

    app.run(move |app| {
        if !base_url_usable(app) {
            let url = base(app);

            return Err(ApiError::conflict(format!(
                "GitHub cannot reach {url}: set TEAM_HUB_BASE_URL to this instance's public https address first"
            )));
        }

        let organization = input.organization.as_deref().map(str::trim).filter(|name| !name.is_empty()).map(String::from);

        if let Some(name) = &organization {
            if !name.chars().all(|character| character.is_ascii_alphanumeric() || character == '-') {
                return Err(ApiError::bad_request("A GitHub organization name has only letters, digits and dashes"));
            }
        }

        // Checked before the transaction: it may wait for the name to be looked up. The API
        // address made of it below has the same host.
        let entered_web = input.web_url.as_deref().filter(|url| !url.trim().is_empty()).map(crate::app::clean_web_url).transpose()?;

        if let Some(web) = &entered_web {
            app.config.outbound.check_url(web)?;
        }

        app.db.write(|tx| {
            if registration(tx)?.is_some() {
                return Err(ApiError::conflict("A GitHub App is already registered; remove it before registering another"));
            }

            if let Some(web) = entered_web.clone() {
                set_setting(tx, crate::app::WEB_URL_SETTING, &web)?;

                // Every call the app makes after this goes to the API address. GitHub Enterprise
                // Server answers under `{web}/api/v3`; an address already set on purpose stays.
                let api: Option<String> = hub_app::app::get_setting(tx, crate::client::API_URL_SETTING)?;
                if web != crate::app::DEFAULT_WEB_URL && api.as_deref().is_none_or(|api| api == crate::client::DEFAULT_API_URL) {
                    set_setting(tx, crate::client::API_URL_SETTING, &format!("{web}/api/v3"))?;
                }
            }

            Ok(())
        })?;

        let web = web_url(app)?;
        let state = app.db.write(|tx| new_state(tx, &user, session.as_deref(), "manifest", None, &now_iso()))?;
        let action = match &organization {
            Some(name) => format!("{web}/organizations/{name}/settings/apps/new?state={state}"),
            None => format!("{web}/settings/apps/new?state={state}"),
        };

        Ok(json!({ "action": action, "manifest": manifest(&app.config.base_url).to_string(), "state": state }))
    })
    .await
    .map(Json)
}

/// Forgets the registered app: its key and secrets go, and its installations stop being used.
pub async fn remove_app(State(app): State<App>, user: AuthUser) -> Reply<GithubAppState> {
    require_operator(&user)?;

    app.run(move |app| {
        let ids: Vec<i64> =
            app.read(|connection| query_all(connection, "SELECT id FROM gh_installation WHERE removed_at IS NULL", [], |row| row.get(0)))?;

        for id in &ids {
            forget_installation_token(app, *id);
        }

        app.db.write(|tx| {
            for name in [APP_KEY_SECRET, APP_WEBHOOK_SECRET, APP_CLIENT_SECRET] {
                clear_secret(tx, name)?;
            }

            tx.execute("DELETE FROM setting WHERE key = ?1", [APP_SETTING])?;

            // Each organization that used an installation reads that it was disconnected with the
            // app: by the instance's administrator, by name where they are one of its people.
            let connected: Vec<(i64, Id, String)> = query_all(
                tx,
                "SELECT id, org_id, account_login FROM gh_installation WHERE removed_at IS NULL AND claimed_by IS NOT NULL AND org_id IS NOT NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;

            for (id, org_id, login) in connected {
                let actor = if hub_app::services::orgs::is_member(tx, org_id, user.id)? { user.actor() } else { Actor::system(audit::INSTANCE) };
                audit::record(tx, &actor, org_id, AuditKind::GithubDisconnected, Target::new("installation", Some(id), login), json!({ "appRemoved": true }))?;
            }

            tx.execute("UPDATE gh_installation SET removed_at = ?1, updated_at = ?1 WHERE removed_at IS NULL", [&now_iso()])?;
            tx.execute("DELETE FROM gh_installation_repo", [])?;
            tx.execute("DELETE FROM gh_unfinished_installation", [])?;
            crate::link::unlink_everyone(tx)?;

            state(app, tx, &user)
        })
    })
    .await
    .map(Json)
}

pub async fn refresh_installation(State(app): State<App>, user: AuthUser, Path(id): Path<i64>) -> Reply<GithubAppState> {
    user.require_owner()?;

    app.run(move |app| {
        // Another organization's installation is as missing as one that does not exist.
        if app.read(|connection| installation_org(connection, id))? != Some(user.org) {
            return Err(ApiError::not_found("Installation"));
        }

        let info = fetch_installation(app, id)?;
        let repos = fetch_installation_repos(app, id)?;

        app.db.write(|tx| {
            upsert_installation(tx, &info, None, &now_iso())?;
            store_installation_repos(tx, id, &repos)?;

            state(app, tx, &user)
        })
    })
    .await
    .map(Json)
}

/// Stops using an installation in team-hub. It stays installed on GitHub until someone removes
/// it there; connecting it again needs a new check of who owns it.
pub async fn disconnect_installation(State(app): State<App>, user: AuthUser, Path(id): Path<i64>) -> Reply<GithubAppState> {
    user.require_owner()?;

    app.run(move |app| {
        let state = app.db.write(|tx| {
            let connected: Option<(String, bool)> = query_one(
                tx,
                "SELECT account_login, claimed_by IS NOT NULL FROM gh_installation WHERE id = ?1 AND org_id = ?2",
                (id, user.org),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            // The installation stays listed to its organization, as not connected, until another
            // one claims it.
            let changed = tx.execute(
                "UPDATE gh_installation SET claimed_by = NULL, claimed_at = NULL, updated_at = ?2 WHERE id = ?1 AND org_id = ?3",
                (id, now_iso(), user.org),
            )?;

            if changed == 0 {
                return Err(ApiError::not_found("Installation"));
            }

            if let Some((login, true)) = connected {
                audit::record(tx, &user.actor(), user.org, AuditKind::GithubDisconnected, Target::new("installation", Some(id), login), json!({}))?;
            }

            state(app, tx, &user)
        })?;
        forget_installation_token(app, id);

        Ok(state)
    })
    .await
    .map(Json)
}

/// GitHub sends the operator back here after registering the app from the manifest.
pub async fn app_created(State(app): State<App>, user: MaybeUser, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    let session = session_hash(&headers);

    finish(
        app.run(move |app| {
            let user = signed_in(user)?;
            require_operator(&user)?;
            let (Some(code), Some(given)) = (query.get("code"), query.get("state")) else {
                return Err(ApiError::bad_request("GitHub did not send the app back"));
            };

            if app.db.write(|tx| take_state(tx, given, &user, session.as_deref(), "manifest"))?.is_none() {
                return Err(ApiError::forbidden("This registration did not start here, or took over an hour; start it again"));
            }

            // Another registration may have finished since this one started.
            if app.read(registration)?.is_some() {
                return Err(ApiError::conflict("A GitHub App is already registered; remove it before registering another"));
            }

            let created = crate::client::GithubClient::new(api_url(app)?, None, &app.config.outbound).request(
                "POST",
                &format!("/app-manifests/{}/conversions", encode(code)),
                Some(&json!({})),
            )?;
            let field = |name: &str| {
                created[name].as_str().map(String::from).ok_or_else(|| ApiError::upstream(format!("GitHub did not send the app's {name}")))
            };
            let registered = AppRegistration {
                id: created["id"].as_i64().ok_or_else(|| ApiError::upstream("GitHub did not send the app's id"))?,
                slug: field("slug")?,
                client_id: field("client_id")?,
                name: created["name"].as_str().unwrap_or("TeamHub").to_string(),
                owner: created["owner"]["login"].as_str().map(String::from),
                html_url: created["html_url"].as_str().map(String::from),
            };
            let (pem, webhook_secret, client_secret) = (field("pem")?, field("webhook_secret")?, field("client_secret")?);

            app.db.write(|tx| {
                set_secret(tx, &app.config.secret_key, APP_KEY_SECRET, &pem)?;
                set_secret(tx, &app.config.secret_key, APP_WEBHOOK_SECRET, &webhook_secret)?;
                set_secret(tx, &app.config.secret_key, APP_CLIENT_SECRET, &client_secret)?;
                set_setting(tx, APP_SETTING, &registered)
            })?;

            Ok(back("app", "created"))
        })
        .await,
    )
}

/// Why an owner who linked no GitHub account of their own claims no installation: nothing else
/// tells TeamHub who they are on GitHub.
const LINK_FIRST: &str =
    "Link your own GitHub account in your profile first, then finish connecting: TeamHub checks with it that you manage this installation on GitHub";

/// GitHub's setup address: a person has just installed the app. The installation number in
/// the address can be forged, so it is only noted, and the person is sent to authorize the
/// app; the GitHub account they linked then shows whether they manage that installation. Without
/// a linked account they are told to link one first, and the note stays for finishing later.
///
/// In a confined session (`AuthUser::confined`, TEAM-220) it stays with the note: the address is no
/// more than a link anybody may have sent, and an installation the person manages for somebody else
/// would become the organization's. They finish it on the settings page ([`finish_installation`]).
pub async fn app_setup(State(app): State<App>, user: MaybeUser, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    let session = session_hash(&headers);

    finish(
        app.run(move |app| {
            let user = connecting_owner(user)?;

            if query.get("setup_action").map(String::as_str) == Some("request") {
                return Ok(back("installed", "requested"));
            }

            let installation = query
                .get("installation_id")
                .and_then(|id| id.parse::<i64>().ok())
                .ok_or_else(|| ApiError::bad_request("GitHub did not say which installation was made"))?;
            let registration = app.read(registration)?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))?;
            let linked = app.db.write(|tx| {
                // A GET from GitHub, which the freeze of an organization that is to be deleted
                // (TEAM-63) does not stop on its own.
                org_deletion::refuse_if_frozen(tx, user.org)?;
                // Noted for the organization until it is claimed, so that it can be finished later.
                tx.execute(
                    "INSERT INTO gh_unfinished_installation (installation_id, org_id, started_by, started_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (installation_id, org_id) DO UPDATE SET started_by = excluded.started_by, started_at = excluded.started_at",
                    (installation, user.org, user.id, now_iso()),
                )?;

                Ok(crate::link::linked_login(tx, user.id)?.is_some())
            })?;

            if !linked {
                return Err(ApiError::forbidden(LINK_FIRST));
            }

            if user.confined {
                return Ok(redirect(SETTINGS_PAGE.to_string()));
            }

            let state = app.db.write(|tx| new_state(tx, &user, session.as_deref(), "install", Some(installation), &now_iso()))?;

            Ok(redirect(authorize_url(app, &registration.client_id, &state)?))
        })
        .await,
    )
}

/// Where the browser goes to finish connecting an installation noted for the organization
/// ([`app_setup`]): the button of the settings page, which no link stands in for.
pub async fn finish_installation(State(app): State<App>, user: AuthUser, headers: HeaderMap, Path(id): Path<i64>) -> Reply<Value> {
    let session = session_hash(&headers);

    app.run(move |app| {
        may_connect(&user)?;
        let registration = app.read(registration)?.ok_or_else(|| ApiError::conflict("No GitHub App is registered"))?;
        let state = app.db.write(|tx| {
            let noted: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM gh_unfinished_installation WHERE installation_id = ?1 AND org_id = ?2)", (id, user.org), |row| row.get(0))?;

            if !noted {
                return Err(ApiError::not_found("Installation"));
            }

            if crate::link::linked_login(tx, user.id)?.is_none() {
                return Err(ApiError::forbidden(LINK_FIRST));
            }

            new_state(tx, &user, session.as_deref(), "install", Some(id), &now_iso())
        })?;

        Ok(json!({ "url": authorize_url(app, &registration.client_id, &state)? }))
    })
    .await
    .map(Json)
}

/// GitHub sends the person back here after they authorized the app, with the state that shows
/// they started the connection here. The installation is claimed only when the GitHub account
/// they linked manages it (`check_manages`): it is that user account, or an owner of that
/// organization. GitHub is asked with the token of this authorization, which has to be the linked
/// account's: an organization with SAML single sign-on lets a token see it only when it was made
/// in a session with single sign-on, which the token stored with the link may not have been. A
/// person who links their own account comes back here too (the app has one callback address),
/// and is told apart by the kind of the trip before anybody needs to be an administrator.
pub async fn app_authorized(State(app): State<App>, user: MaybeUser, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    let session = session_hash(&headers);
    let state = query.get("state").cloned();

    if app.run(move |app| app.read(|connection| crate::link::is_link(connection, state.as_deref()))).await.unwrap_or(false) {
        return crate::link::authorized(app, user, session, query).await;
    }

    finish(
        app.run(move |app| {
            let user = connecting_owner(user)?;
            let given = query.get("state").ok_or_else(|| ApiError::bad_request("GitHub did not send the sign-in back"))?;
            let installation = app
                .db
                .write(|tx| take_state(tx, given, &user, session.as_deref(), "install"))?
                .flatten()
                .ok_or_else(|| ApiError::forbidden("This connection did not start here, or took over an hour; connect again"))?;

            if query.contains_key("error") {
                return Err(ApiError::forbidden("The authorization was declined on GitHub"));
            }

            // The link may have ended since the setup.
            let github_user_id = app.read(|connection| crate::link::linked_github_id(connection, user.id))?.ok_or_else(|| ApiError::forbidden(LINK_FIRST))?;
            let code = query.get("code").ok_or_else(|| ApiError::bad_request("GitHub did not send an authorization code"))?;
            let user_token = exchange_code(app, code)?.access_token;
            let (authorized_id, authorized_login) = fetch_user(app, &user_token)?;

            if authorized_id != github_user_id {
                return Err(ApiError::forbidden(format!(
                    "You authorized TeamHub on GitHub as {authorized_login}, which is not the GitHub account linked in your profile; sign in to GitHub with that one and connect again"
                )));
            }

            if !user_installation_ids(app, &user_token)?.contains(&installation) {
                return Err(ApiError::forbidden("Your GitHub account cannot see this installation"));
            }

            let info = fetch_installation(app, installation)?;
            // Before anything is stored: a refusal leaves only the note that it is unfinished.
            check_manages(app, &user_token, github_user_id, &info)?;
            let repos = fetch_installation_repos(app, installation)?;

            app.db.write(|tx| {
                org_deletion::refuse_if_frozen(tx, user.org)?;
                // One installation serves one organization: another one keeps what it claimed, also
                // while GitHub has it suspended, until it disconnects it. Whoever reaches the
                // installation on GitHub knows it exists.
                let claimed_by: Option<Id> =
                    query_one(tx, "SELECT org_id FROM gh_installation WHERE id = ?1 AND claimed_by IS NOT NULL", [installation], |row| row.get(0))?;

                if claimed_by.is_some_and(|org| org != user.org) {
                    return Err(ApiError::conflict("Another organization on this instance uses this installation; it has to disconnect it first"));
                }

                upsert_installation(tx, &info, Some(&user), &now_iso())?;

                if claimed_by != Some(user.org) {
                    let target = Target::new("installation", Some(installation), info.account_login.clone());
                    audit::record(tx, &user.actor(), user.org, AuditKind::GithubConnected, target, json!({}))?;
                }

                // What GitHub sent from it while nobody had claimed it is now this organization's.
                tx.execute("UPDATE gh_delivery SET org_id = ?2 WHERE installation_id = ?1 AND org_id IS NULL", (installation, user.org))?;
                tx.execute("DELETE FROM gh_unfinished_installation WHERE installation_id = ?1 AND org_id = ?2", (installation, user.org))?;
                store_installation_repos(tx, installation, &repos)
            })?;

            Ok(back("installed", &info.account_login))
        })
        .await,
    )
}

fn repos_of(payload: &Value, key: &str) -> Vec<InstallationRepo> {
    payload[key].as_array().into_iter().flatten().filter_map(InstallationRepo::from_value).collect()
}

/// `installation` and `installation_repositories`: what the app can reach. Signed by GitHub,
/// so read even before anyone claimed the installation.
fn installation_event(app: &App, event: &str, payload: &Value) -> ApiResult<Ingested> {
    let action = payload["action"].as_str().unwrap_or("");
    let info = InstallationInfo::from_value(&payload["installation"]).ok_or_else(|| ApiError::bad_request("No installation in the payload"))?;
    let now = now_iso();

    if event == "installation" && action == "deleted" {
        forget_installation_token(app, info.id);

        return app.db.write(|tx| {
            let claimed: Option<Id> =
                query_one(tx, "SELECT org_id FROM gh_installation WHERE id = ?1 AND claimed_by IS NOT NULL AND org_id IS NOT NULL", [info.id], |row| row.get(0))?;

            if let Some(org_id) = claimed {
                let target = Target::new("installation", Some(info.id), info.account_login.clone());
                audit::record(tx, &Actor::system("GitHub"), org_id, AuditKind::GithubUninstalled, target, json!({}))?;
            }

            // Its organization still sees it, as uninstalled.
            tx.execute("UPDATE gh_installation SET removed_at = ?2, claimed_by = NULL, updated_at = ?2 WHERE id = ?1", (info.id, &now))?;
            tx.execute("DELETE FROM gh_unfinished_installation WHERE installation_id = ?1", [info.id])?;
            tx.execute("DELETE FROM gh_installation_repo WHERE installation_id = ?1", [info.id])?;

            Ok(Ingested::noted("installation removed"))
        });
    }

    // Moving between "all" and "selected" names no repository it took away, so the list of an
    // installation in use is read again. Read before anything is stored: if GitHub does not
    // answer, the delivery fails as a whole and its redelivery tries again.
    let (selection_before, active) = app.read(|connection| {
        let selection: Option<String> =
            connection.query_row("SELECT repository_selection FROM gh_installation WHERE id = ?1", [info.id], |row| row.get(0)).optional()?;

        Ok((selection, installation_active(connection, info.id)?))
    })?;
    let reread = match selection_before {
        Some(before) if event == "installation_repositories" && active && before != info.repository_selection => {
            Some(fetch_installation_repos(app, info.id)?)
        }
        _ => None,
    };

    app.db.write(|tx| {
        upsert_installation(tx, &info, None, &now)?;

        match (event, action) {
            ("installation", "created") => {
                // Added to, not replaced: the person may have claimed it, and its repositories
                // been read, before this delivery arrived.
                for repo in repos_of(payload, "repositories") {
                    add_installation_repo(tx, info.id, &repo)?;
                }

                Ok(Ingested::noted("installation created"))
            }
            ("installation", "suspend") => Ok(Ingested::noted("installation suspended")),
            ("installation", "unsuspend") => Ok(Ingested::noted("installation resumed")),
            ("installation_repositories", _) if reread.is_some() => {
                store_installation_repos(tx, info.id, reread.as_deref().unwrap_or_default())?;

                Ok(Ingested::noted("repositories read again"))
            }
            ("installation_repositories", _) => {
                for repo in repos_of(payload, "repositories_added") {
                    add_installation_repo(tx, info.id, &repo)?;
                }

                for repo in repos_of(payload, "repositories_removed") {
                    tx.execute("DELETE FROM gh_installation_repo WHERE installation_id = ?1 AND github_id = ?2", (info.id, repo.github_id))?;
                }

                Ok(Ingested::noted(if action == "removed" { "repositories removed" } else { "repositories added" }))
            }
            _ => Ok(Ingested::noted("installation changed")),
        }
    })
}

/// A repository of an installation was made, renamed, moved or deleted. GitHub tells no
/// installation about a new repository otherwise when it reaches all of them.
fn repository_event(app: &App, installation: i64, payload: &Value) -> ApiResult<Ingested> {
    let repo = InstallationRepo::from_value(&payload["repository"]).ok_or_else(|| ApiError::bad_request("No repository in the payload"))?;

    app.db.write(|tx| {
        if payload["action"].as_str() == Some("deleted") {
            tx.execute("DELETE FROM gh_installation_repo WHERE installation_id = ?1 AND github_id = ?2", (installation, repo.github_id))?;

            return Ok(Ingested::noted("repository removed"));
        }

        add_installation_repo(tx, installation, &repo)?;

        Ok(Ingested::noted("repository recorded"))
    })
}

/// The app's one webhook. Every delivery carries the installation it came from: events of an
/// installation nobody claimed, or for a repository it does not reach, are logged and ignored.
/// A person revoked the app's grant on GitHub: their link ends, since its tokens no longer work.
fn authorization_event(app: &App, payload: &Value) -> ApiResult<Ingested> {
    let Some(github_user_id) = payload["sender"]["id"].as_i64().filter(|_| payload["action"].as_str() == Some("revoked")) else {
        return Ok(Ingested::ignored("not a revoked authorization"));
    };

    Ok(match app.db.write(|tx| crate::link::unlink_github_user(tx, github_user_id))? {
        true => Ingested::noted("the GitHub account was unlinked"),
        false => Ingested::ignored("nobody linked this GitHub account"),
    })
}

pub async fn app_events(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Reply<Value> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(String::from);
    let event = header("x-github-event").ok_or_else(|| ApiError::bad_request("Missing X-GitHub-Event"))?;
    let delivery = header("x-github-delivery");
    let signature = header("x-hub-signature-256");

    app.run(move |app| {
        let Some(secret) = app.read(|connection| get_secret(connection, &app.config.secret_key, APP_WEBHOOK_SECRET))? else {
            // GitHub pings a new app before team-hub has stored its secret; nothing else is read.
            if event == "ping" {
                return Ok(json!({ "outcome": "pong" }));
            }

            return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "not_configured", "No GitHub App is registered"));
        };

        if !signature_matches(&secret, &body, signature.as_deref()) {
            return Err(ApiError::new(StatusCode::UNAUTHORIZED, "bad_signature", "The signature does not match"));
        }

        if let Some(delivery) = &delivery {
            let seen: Option<i64> =
                app.read(|connection| query_one(connection, "SELECT id FROM gh_delivery WHERE delivery_id = ?1", [delivery], |row| row.get(0)))?;

            if seen.is_some() {
                return Ok(json!({ "outcome": "duplicate" }));
            }
        }

        let payload: Value = serde_json::from_slice(&body).map_err(|_| ApiError::bad_request("The payload is not JSON"))?;
        let repo = payload["repository"]["full_name"].as_str().map(String::from);
        let installation = payload["installation"]["id"].as_i64();
        let ingested = match (event.as_str(), installation) {
            ("ping", _) => Ingested::noted("pong"),
            ("installation" | "installation_repositories", _) => installation_event(app, &event, &payload)?,
            // Not about an installation: a person took back what they granted the app.
            ("github_app_authorization", _) => authorization_event(app, &payload)?,
            (_, None) => Ingested::ignored("no installation in the payload"),
            (_, Some(id)) => match app.read(|connection| installation_org(connection, id))? {
                None => Ingested::ignored("unknown installation"),
                Some(_) if event == "repository" => repository_event(app, id, &payload)?,
                Some(org_id) => match &repo {
                    Some(name) if !app.read(|connection| installation_reaches(connection, id, name))? => {
                        Ingested::ignored("the installation does not reach this repository")
                    }
                    // Read only for a repository its own organization connected.
                    _ => app.write(Actor::system("GitHub"), |tx| ingest(tx, org_id, &event, &payload))?,
                },
            },
        };
        let outcome = ingested.outcome;
        let notes = run_actions(app, CodeHost::Github, ingested.actions);

        // Logged for the organization that has the installation claimed; a delivery of one nobody
        // has claimed (also one disconnected since) is nobody's until somebody claims it.
        app.db.write(|tx| {
            Ok(tx.execute(
                "INSERT OR IGNORE INTO gh_delivery (delivery_id, event, repo, received_at, outcome, detail, installation_id, org_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, (SELECT org_id FROM gh_installation WHERE id = ?7 AND claimed_by IS NOT NULL))",
                (&delivery, &event, &repo, now_iso(), &outcome, notes.join("; "), installation),
            )?)
        })?;

        Ok(json!({ "outcome": outcome, "notes": notes }))
    })
    .await
    .map(Json)
}
