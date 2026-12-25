//! GitLab's webhooks: with one, GitLab says at once that something happened in a connected project, and the
//! project is read without waiting for the timer.
//!
//! A delivery only wakes the reading. It comes to `POST /hooks/gitlab/<repository>`, and its signature is
//! checked over its body, but the body is never read: the address says which project it is about, and what
//! changed is asked of GitLab as on the timer. One that does not hold is answered with the same 401 for every
//! project, connected or not. One that holds is answered with 204, also when nothing follows from it: it came
//! before, or the project is not read now.
//!
//! The webhook itself is made by the project's reads (`keep`), and removed before what it is for goes
//! (`take_down`). Where GitLab does not let the token make one, or cannot reach this instance, the timer goes
//! on alone and the project says why.

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use hmac::{Hmac, Mac};
use hub_app::auth::random_token;
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::secrets::{get_org_secret, set_org_secret};
use hub_app::services::limits::module_off_in_org;
use hub_app::services::project_modules::{module_off_in_project, on_in_project};
use hub_app::{Actor, ApiError, ApiResult, App, Tx};
use hub_core::Id;
use hub_mod_github::app_routes::base_url_usable;
use rusqlite::Connection;
use serde_json::json;
use sha2::Sha256;

use crate::client::{Fault, Gitlab, Limits};
use crate::connection::{connected, Connected};
use crate::read::{confirmed, going_on, may_be_read, repo, Repo};
use crate::types::GitlabWebhook;
use crate::ID;

/// What the keys of an organization's webhooks are made from; sealed among its secrets.
pub const SECRET: &str = "gitlab.webhook";
/// A delivery with a longer body is refused with 413 before anything is looked up. The timer finds what was
/// behind it.
pub const MAX_DELIVERY_BYTES: usize = 1024 * 1024;
const MAX_ID_BYTES: usize = 255;
/// How far the time a delivery was sent may be from now, in seconds: longer ago it is an old one sent again.
const TOLERANCE: i64 = 300;
/// How often a webhook is looked after. One nothing came through for as long is tried.
const CHECK_HOURS: i64 = 24;

const NOT_ALLOWED: &str = "GitLab does not let the token add a webhook; it needs the scope api and at least the role Maintainer in the project";
const NOT_TAKEN: &str = "GitLab does not take the webhook; if it and this instance are in one network, GitLab's administrator allows that in Admin → Settings → Network → Outbound requests";
const UNHEARD: &str = "GitLab tried its webhook and nothing arrived here; check that GitLab can reach the address of this instance";

pub fn hooks() -> Router<App> {
    Router::new().route("/{id}", post(deliver).layer(DefaultBodyLimit::max(MAX_DELIVERY_BYTES)))
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

// ---------- what GitLab sends ----------

/// The webhook a delivery says it comes from.
#[derive(Default)]
struct Sender {
    secret: String,
    repo_id: Id,
    remote_id: i64,
    signed: bool,
    /// Whether the project is read now.
    on: bool,
}

/// `what` is the signing key or the token of a project's webhook; it is made from the organization's secret.
fn key(secret: &str, what: &str, repo_id: Id, remote_id: i64) -> Hmac<Sha256> {
    keyed(secret.as_bytes()).chain_update(format!("{what}:{repo_id}:{remote_id}"))
}

fn keyed(key: &[u8]) -> Hmac<Sha256> {
    Hmac::new_from_slice(key).expect("HMAC takes a key of any length")
}

fn sender(app: &App, connection: &Connection, id: Id) -> ApiResult<Option<Sender>> {
    let found: Option<(Id, Sender)> = query_one(
        connection,
        &format!(
            "SELECT l.org_id, l.remote_id, l.hook_signed, {} FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id
             WHERE l.repo_id = ?1 AND l.hook_id IS NOT NULL",
            may_be_read()
        ),
        [id],
        |row| Ok((row.get(0)?, Sender { secret: String::new(), repo_id: id, remote_id: row.get(1)?, signed: row.get(2)?, on: row.get(3)? })),
    )?;
    let Some((org_id, sender)) = found else { return Ok(None) };
    // One that cannot be opened is as good as none: a stranger is not told of the difference.
    let secret = get_org_secret(connection, &app.config.secret_key, org_id, SECRET).ok().flatten();

    Ok(secret.map(|secret| Sender { secret, ..sender }))
}

/// Whether the headers hold for `body`: a signature over it made with this webhook's key, or the webhook's
/// token where GitLab does not sign, and a time that is not long ago where it tells one.
/// <https://docs.gitlab.com/user/project/integrations/webhooks/#validate-payloads-with-signing-tokens>
fn holds(sender: &Sender, headers: &HeaderMap, body: &[u8], now: i64) -> bool {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let (id, sent_at) = (header("webhook-id"), header("webhook-timestamp"));
    let recent = |at: &str| at.parse().is_ok_and(|at: i64| now.abs_diff(at) <= TOLERANCE as u64);
    let is = |mac: Hmac<Sha256>, sent: &str| STANDARD.decode(sent).is_ok_and(|sent| mac.verify_slice(&sent).is_ok());

    if let (Some(id), Some(sent_at), Some(signatures)) = (id, sent_at, header("webhook-signature")) {
        let key = key(&sender.secret, "signature", sender.repo_id, sender.remote_id).finalize().into_bytes();
        let mac = keyed(&key).chain_update(id).chain_update(".").chain_update(sent_at).chain_update(".").chain_update(body);

        return recent(sent_at) && signatures.split(' ').filter_map(|entry| entry.strip_prefix("v1,")).any(|sent| is(mac.clone(), sent));
    }

    !sender.signed
        && sent_at.is_none_or(recent)
        && header("x-gitlab-token").is_some_and(|sent| is(key(&sender.secret, "token", sender.repo_id, sender.remote_id), sent))
}

async fn deliver(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
    app.run(move |app| {
        let sender = match id.parse() {
            Ok(id) => app.read(|connection| sender(app, connection, id))?,
            Err(_) => None,
        };
        let now = Utc::now();
        // The body is gone through either way, so that not even the time tells whether there is such a project.
        let holds = holds(sender.as_ref().unwrap_or(&Sender::default()), &headers, &body, now.timestamp());
        // The same through every retry; `webhook-id` says it since GitLab 19.0.
        let id = ["webhook-id", "idempotency-key"].iter().find_map(|name| headers.get(*name)?.to_str().ok());

        match sender.filter(|_| holds && id.is_none_or(|id| id.len() <= MAX_ID_BYTES)) {
            Some(sender) if sender.on => app.db.write(|tx| receive(tx, sender.repo_id, id, now))?,
            Some(_) => {}
            None => return Err(ApiError::new(StatusCode::UNAUTHORIZED, "bad_signature", "The signature does not match")),
        }

        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// Has the project read soon, unless this delivery came before.
fn receive(tx: &Connection, repo_id: Id, id: Option<&str>, now: DateTime<Utc>) -> ApiResult<()> {
    // One sent at the latest time that is still taken is refused for its time after twice the tolerance.
    tx.execute("DELETE FROM gl_delivery WHERE repo_id = ?1 AND at < ?2", (repo_id, stamp(now - Duration::seconds(2 * TOLERANCE + 1))))?;

    if let Some(id) = id {
        let new = tx.execute(
            "INSERT OR IGNORE INTO gl_delivery (repo_id, id, at) SELECT repo_id, ?2, ?3 FROM gl_project WHERE repo_id = ?1",
            (repo_id, id, stamp(now)),
        )?;

        if new == 0 {
            return Ok(());
        }
    }

    tx.execute("UPDATE gl_project SET wanted = 1, hook_seen_at = ?1, hook_error = NULL WHERE repo_id = ?2", (stamp(now), repo_id))?;

    Ok(())
}

// ---------- the webhook in GitLab ----------

/// Where GitLab is to send what happens in a project; none when it could not reach this instance there.
fn delivery_url(app: &App, repo_id: Id) -> Option<String> {
    base_url_usable(app).then(|| format!("{}/hooks/{ID}/{repo_id}", app.config.base_url.trim_end_matches('/')))
}

/// How the projects of GitLab connected to project `project_id` are told of.
pub fn states(app: &App, connection: &Connection, project_id: Id) -> ApiResult<Vec<GitlabWebhook>> {
    query_all(
        connection,
        "SELECT l.repo_id, l.hook_id IS NOT NULL, l.hook_url, l.hook_seen_at, l.hook_error
         FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id WHERE r.project_id = ?1 ORDER BY l.repo_id",
        [project_id],
        |row| {
            let (repo_id, made, sends_to): (Id, bool, Option<String>) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let (seen_at, error): (Option<String>, Option<String>) = (row.get(3)?, row.get(4)?);
            let url = delivery_url(app, repo_id);

            Ok(GitlabWebhook {
                repo_id,
                live: made && url.is_some() && sends_to == url && seen_at.is_some() && error.is_none(),
                seen_at,
                error: match url {
                    Some(_) => error,
                    None => Some(format!(
                        "GitLab cannot reach {}: the administrator of this instance sets TEAM_HUB_BASE_URL to its public https address",
                        app.config.base_url
                    )),
                },
            })
        },
    )
}

/// Looks after the webhook of a project that was just read, once a day: makes it where there is none, has
/// GitLab try one nothing came through lately, and notes why nothing does.
pub fn keep(app: &App, id: Id, limits: Limits) {
    if let Err(error) = look_after(app, id, limits) {
        tracing::warn!("the webhook of repository {id}: {}", error.message);
    }
}

fn look_after(app: &App, id: Id, limits: Limits) -> ApiResult<()> {
    let Some(url) = delivery_url(app, id) else { return Ok(()) };
    let lately = stamp(Utc::now() - Duration::hours(CHECK_HOURS));
    let due = app.read(|connection| {
        let due = query_one(
            connection,
            "SELECT hook_id, hook_url, coalesce(hook_seen_at >= ?2, 0) FROM gl_project
             WHERE repo_id = ?1 AND (hook_checked_at IS NULL OR hook_checked_at < ?2 OR hook_url != ?3)",
            (id, &lately, &url),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

        Ok(due.zip(repo(connection, id)?))
    })?;
    let Some(((hook_id, sends_to, heard), repo)) = due else { return Ok(()) };
    let connected = app.read(|connection| connected(connection, &app.config.secret_key, repo.org_id))?;
    let go_on = || app.read(|connection| going_on(app, connection, &repo, &connected.stamp));
    let gitlab = Gitlab::new(&connected.base_url, connected.token.clone(), &app.config.outbound, limits, &go_on)?;
    let work = Work { app, gitlab: &gitlab, connected: &connected, repo: &repo, url: &url };
    let outcome = work.kept(Known { hook_id, sends_to, heard }).map_err(|fault| match fault {
        Fault::Rejected if !gitlab.rejects_token() => Fault::Forbidden,
        fault => fault,
    });
    // What the token may not do now it may not after the next read either; anything else is tried again then.
    let refused = matches!(outcome, Err(Fault::Forbidden));
    let outcome = confirmed(app, repo.org_id, &connected.stamp, &gitlab, outcome);
    let error = match &outcome {
        Ok(error) => error.map(String::from),
        Err(_) if refused => Some(NOT_ALLOWED.to_string()),
        Err(error) => Some(error.message.clone()),
    };

    work.note(|tx| {
        // A webhook something came through works, whatever the token may look at now.
        tx.execute(
            "UPDATE gl_project SET hook_checked_at = ?1, hook_error = CASE WHEN hook_id IS NOT NULL AND hook_seen_at >= ?2 THEN NULL ELSE ?3 END
             WHERE repo_id = ?4",
            ((refused || outcome.is_ok()).then_some(&tx.now), &lately, &error, repo.id),
        )?;
        tx.emit("github.synced", Some(repo.project_id), None, json!({ "repo": repo.full_name }))
    })
    .map_err(ApiError::from)
}

/// What is known here of a project's webhook.
struct Known {
    hook_id: Option<i64>,
    sends_to: Option<String>,
    /// Something came through it lately.
    heard: bool,
}

struct Work<'a> {
    app: &'a App,
    gitlab: &'a Gitlab<'a>,
    connected: &'a Connected,
    repo: &'a Repo,
    url: &'a str,
}

impl Work<'_> {
    /// Writes about the webhook, as long as the project and the connection are the ones it is for.
    fn note<T>(&self, write: impl FnOnce(&Tx) -> ApiResult<T>) -> Result<T, Fault> {
        let written = self.app.write(Actor::system("GitLab"), |tx| match going_on(self.app, tx, self.repo, &self.connected.stamp)? {
            true => write(tx).map(Some),
            false => Ok(None),
        })?;

        written.ok_or(Fault::Stopped)
    }

    /// Leaves the project with one webhook, and answers why nothing comes through it.
    fn kept(&self, known: Known) -> Result<Option<&'static str>, Fault> {
        let project = self.repo.remote_id;
        let mut kept = None;

        for hook in self.gitlab.hooks(project)? {
            if Some(hook.id) == known.hook_id && hook.url.as_deref() == Some(self.url) {
                kept = Some(hook);
            } else if Some(hook.id) == known.hook_id || hook.url.as_deref() == Some(self.url) || (hook.url.is_some() && hook.url == known.sends_to) {
                self.gitlab.delete_hook(project, hook.id)?;
            }
        }

        let hook_id = match kept {
            Some(hook) if known.heard && hook.alert_status.as_deref().is_none_or(|status| status == "executable") => return Ok(None),
            Some(hook) => hook.id,
            None => match self.make() {
                Err(Fault::Refused(_)) => return Ok(Some(NOT_TAKEN)),
                made => made?,
            },
        };

        let began = now_iso();

        match self.gitlab.try_hook(project, hook_id) {
            Ok(()) | Err(Fault::Refused(_)) => {}
            // This GitLab cannot try one: the first thing that happens in the project tells.
            Err(Fault::Missing) => return Ok(None),
            Err(fault) => return Err(fault),
        }

        // GitLab has nothing to send yet from a project without a branch.
        let unheard: bool = self.app.read(|connection| {
            Ok(connection.query_row(
                "SELECT coalesce(l.hook_seen_at < ?1, 1) AND EXISTS (SELECT 1 FROM gh_branch b WHERE b.repo_id = l.repo_id AND b.deleted = 0)
                 FROM gl_project l WHERE l.repo_id = ?2",
                (began, self.repo.id),
                |row| row.get(0),
            )?)
        })?;

        Ok(unheard.then_some(UNHEARD))
    }

    fn make(&self) -> Result<i64, Fault> {
        let Repo { id, org_id, remote_id, .. } = *self.repo;
        // Noted before GitLab is asked: should its answer be lost, the webhook is found by its address.
        let secret = self.note(|tx| {
            tx.execute("UPDATE gl_project SET hook_id = NULL, hook_seen_at = NULL, hook_url = ?1 WHERE repo_id = ?2", (self.url, id))?;

            if let Some(secret) = get_org_secret(tx, &self.app.config.secret_key, org_id, SECRET)? {
                return Ok(secret);
            }

            let secret = random_token()?;
            set_org_secret(tx, &self.app.config.secret_key, org_id, SECRET, &secret)?;

            Ok(secret)
        })?;
        let encoded = |what: &str| STANDARD.encode(key(&secret, what, id, remote_id).finalize().into_bytes());
        let hook = self.gitlab.create_hook(remote_id, self.url, &format!("whsec_{}", encoded("signature")), &encoded("token"))?;
        let stored = self
            .note(|tx| Ok(tx.execute("UPDATE gl_project SET hook_id = ?1, hook_signed = ?2 WHERE repo_id = ?3", (hook.id, hook.signing_token_present, id))?));

        // Disconnected meanwhile: whoever did that found no webhook to remove yet.
        if let Err(fault) = stored {
            let on = !self.app.read(|connection| module_off_in_project(connection, self.repo.project_id, ID))?;
            let made = Made { repo_id: id, remote_id, full_name: self.repo.full_name.clone(), hook_id: Some(hook.id), url: self.url.to_string(), on };
            remove(self.app, org_id, self.connected, &[made]);

            return Err(fault);
        }

        Ok(hook.id)
    }
}

/// A webhook GitLab was asked to make.
pub struct Made {
    pub repo_id: Id,
    remote_id: i64,
    pub full_name: String,
    hook_id: Option<i64>,
    url: String,
    /// The module is on in its project.
    on: bool,
}

/// The webhooks of the projects whose `column` (of `gl_project l`) is `id`.
fn made(connection: &Connection, column: &'static str, id: Id) -> ApiResult<Vec<Made>> {
    query_all(
        connection,
        &format!(
            "SELECT l.repo_id, l.remote_id, r.owner || '/' || r.name, l.hook_id, l.hook_url, {}
             FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id WHERE l.{column} = ?1 AND l.hook_url IS NOT NULL ORDER BY l.repo_id",
            on_in_project(ID, "r.project_id")
        ),
        [id],
        |row| Ok(Made { repo_id: row.get(0)?, remote_id: row.get(1)?, full_name: row.get(2)?, hook_id: row.get(3)?, url: row.get(4)?, on: row.get(5)? }),
    )
}

/// The webhooks removed from GitLab: the repository, and the number the webhook had here.
pub type Gone = Vec<(Id, Option<i64>)>;

/// Removes the webhooks of the projects whose `column` is `id` from GitLab, within a minute or so. The ones it
/// does not answer may have stayed: GitLab did not let it, or did not answer, or may not be asked now.
pub fn take_down(app: &App, org_id: Id, column: &'static str, id: Id) -> ApiResult<Gone> {
    let hooks = app.read(|connection| made(connection, column, id))?;

    if hooks.is_empty() {
        return Ok(Gone::new());
    }

    Ok(match app.read(|connection| connected(connection, &app.config.secret_key, org_id)) {
        Ok(connected) => remove(app, org_id, &connected, &hooks),
        Err(_) => Gone::new(),
    })
}

/// The webhooks of these projects that may be in GitLab after `gone` were removed; also one a read made
/// meanwhile.
pub fn left(connection: &Connection, column: &'static str, id: Id, gone: &Gone) -> ApiResult<Vec<Made>> {
    Ok(made(connection, column, id)?.into_iter().filter(|hook| !gone.contains(&(hook.repo_id, hook.hook_id))).collect())
}

fn remove(app: &App, org_id: Id, connected: &Connected, hooks: &[Made]) -> Gone {
    let go_on = || Ok(app.module_enabled(ID) && !app.read(|connection| module_off_in_org(connection, org_id, ID))?);
    let Ok(gitlab) = Gitlab::new(&connected.base_url, connected.token.clone(), &app.config.outbound, Limits::SHORT, &go_on) else { return Gone::new() };
    let mut asking = true;

    hooks
        .iter()
        .filter(|made| {
            if !asking || !made.on {
                return false;
            }

            let gone = gitlab.hooks(made.remote_id).and_then(|hooks| {
                let mut ours = hooks.iter().filter(|hook| Some(hook.id) == made.hook_id || hook.url.as_ref() == Some(&made.url));

                ours.try_for_each(|hook| gitlab.delete_hook(made.remote_id, hook.id))
            });
            // What GitLab refuses for one project it may allow for another; anything else ends the asking.
            asking = matches!(gone, Ok(()) | Err(Fault::Rejected | Fault::Forbidden | Fault::Missing));

            if let Err(fault) = gone {
                let why = match fault {
                    Fault::Rejected | Fault::Forbidden => "GitLab does not let the token remove it".to_string(),
                    fault => ApiError::from(fault).message,
                };
                tracing::warn!("the webhook of {} stays in GitLab: {why}", made.full_name);
                return false;
            }

            true
        })
        .map(|made| (made.repo_id, made.hook_id))
        .collect()
}
