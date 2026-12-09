//! A project's test settings: which repository holds its suite and how a runner runs it.
//! Plain values are a row of `e2e_settings`; secret values are encrypted in the core's
//! `secret` table and leave the server only for the runner that claims a job.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hub_app::access::{project_access, ProjectAccess};
use hub_app::db::{query_all, query_one};
use hub_app::secrets::{clear_secret, get_secret, set_secret};
use hub_app::services::audit::{self, Target};
use hub_app::{ApiError, ApiResult, App, AuthUser, ProjectRepository, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

use crate::types::{E2eAccount, E2eSettings, E2eTraceMode, E2eVideoMode};

const DEFAULT_REF: &str = "main";
/// What a runner that cannot pick the install command itself runs when none is set.
pub const DEFAULT_INSTALL: &str = "npm ci";
const DEFAULT_TIMEOUT_MINUTES: i64 = 30;
const MAX_TIMEOUT_MINUTES: i64 = 240;
const MAX_VARIABLES: usize = 50;
const MAX_NAME_CHARS: usize = 100;
const MAX_VALUE_CHARS: usize = 8000;
const MAX_COMMAND_CHARS: usize = 500;
const MAX_APP_URL_CHARS: usize = 2000;
/// Test accounts a project can name (`E2eSettings::accounts`).
const MAX_ACCOUNTS: usize = 20;
/// An account's name is also the name of its session (`e2e explore --session`), so it is one as
/// the jobs take it (`jobs::checked_session`).
const MAX_ACCOUNT_CHARS: usize = 64;
/// The fewest characters (code points) e2e takes for a password: with a shorter one every command
/// fails on its config (`MIN_SECRET_LENGTH` of `@e2e-dev/core`, `docs/authentication.mdx`).
const MIN_PASSWORD_CHARS: usize = 6;

pub fn routes() -> Router<App> {
    Router::new().route("/projects/{key}/settings", get(read_settings).put(write_settings))
}

/// `Some(None)` for a field sent as `null`, `None` for one not sent.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

/// What `PUT /projects/{key}/settings` takes: the settings, with `secrets` (name → value, or
/// null to remove one) in place of `secretNames`. A field left out keeps what is stored.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsInput {
    #[serde(deserialize_with = "present")]
    pub repo: Option<Option<String>>,
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    pub directory: Option<String>,
    pub install_command: Option<String>,
    pub run_args: Option<String>,
    pub video: Option<String>,
    pub trace: Option<String>,
    pub env: Option<BTreeMap<String, String>>,
    pub secrets: Option<BTreeMap<String, Option<String>>>,
    pub timeout_minutes: Option<i64>,
    /// The address of the app explorations open; `null` or blank takes it away.
    #[serde(deserialize_with = "present")]
    pub app_url: Option<Option<String>>,
    /// The project's test accounts, all of them: what is sent replaces what is stored.
    pub accounts: Option<Vec<E2eAccount>>,
}

fn defaults() -> E2eSettings {
    E2eSettings {
        repo: None,
        project_repo: None,
        git_ref: DEFAULT_REF.to_string(),
        directory: String::new(),
        install_command: String::new(),
        run_args: String::new(),
        video: E2eVideoMode::On,
        trace: E2eTraceMode::On,
        env: BTreeMap::new(),
        secret_names: Vec::new(),
        timeout_minutes: DEFAULT_TIMEOUT_MINUTES,
        app_url: None,
        accounts: Vec::new(),
        may_need_own_suite: true,
    }
}

/// Where the core's `secret` table keeps a project's secret of this name.
fn secret_key(project_id: Id, name: &str) -> String {
    format!("{}{name}", secret_prefix(project_id))
}

fn secret_prefix(project_id: Id) -> String {
    format!("e2e:{project_id}:")
}

pub fn forget_secrets(connection: &Connection, project_id: Id) -> ApiResult<()> {
    let prefix = secret_prefix(project_id);
    connection.execute("DELETE FROM secret WHERE substr(name, 1, length(?1)) = ?1", [&prefix])?;

    Ok(())
}

fn secret_names(connection: &Connection, project_id: Id) -> ApiResult<Vec<String>> {
    let prefix = secret_prefix(project_id);

    query_all(
        connection,
        "SELECT substr(name, ?2) FROM secret WHERE substr(name, 1, ?3) = ?1 ORDER BY name",
        (&prefix, prefix.len() as i64 + 1, prefix.len() as i64),
        |row| row.get(0),
    )
}

/// The project's settings; the defaults, without a repository, when none were saved.
/// `project_repo` stays empty: `load_with_project_repo` fills it in.
pub fn load(connection: &Connection, project_id: Id) -> ApiResult<E2eSettings> {
    let stored = query_one(
        connection,
        "SELECT repo, git_ref, directory, install_command, run_args, video, trace, env, timeout_minutes, app_url, accounts FROM e2e_settings WHERE project_id = ?1",
        [project_id],
        |row| {
            let (video, trace, env): (String, String, String) = (row.get(5)?, row.get(6)?, row.get(7)?);

            Ok(E2eSettings {
                repo: row.get(0)?,
                project_repo: None,
                git_ref: row.get(1)?,
                directory: row.get(2)?,
                install_command: row.get(3)?,
                run_args: row.get(4)?,
                video: E2eVideoMode::parse(&video).unwrap_or(E2eVideoMode::On),
                trace: E2eTraceMode::parse(&trace).unwrap_or(E2eTraceMode::On),
                env: serde_json::from_str(&env).unwrap_or_default(),
                secret_names: Vec::new(),
                timeout_minutes: row.get(8)?,
                app_url: row.get(9)?,
                accounts: serde_json::from_str(&row.get::<_, String>(10)?).unwrap_or_default(),
                may_need_own_suite: true,
            })
        },
    )?;
    let mut settings = stored.unwrap_or_else(defaults);
    settings.secret_names = secret_names(connection, project_id)?;

    Ok(settings)
}

/// The project's settings with `project_repo`: what is shown, and what a job is made from.
/// Until the settings are first saved, the ref is that repository's default branch.
pub fn load_with_project_repo(app: &App, connection: &Connection, project_id: Id) -> ApiResult<E2eSettings> {
    let mut settings = load(connection, project_id)?;

    if let Some(repository) = app.project_repositories(connection, project_id)?.into_iter().next() {
        let saved = query_one(connection, "SELECT 1 FROM e2e_settings WHERE project_id = ?1", [project_id], |_| Ok(()))?.is_some();

        if !saved {
            settings.git_ref = repository.default_branch;
        }

        settings.project_repo = Some(repository.full_name);
    }

    settings.may_need_own_suite = match settings.repo_to_test() {
        Some(repo) => !crate::jobs::known_suite(connection, project_id, repo)?,
        None => true,
    };

    Ok(settings)
}

/// The values of the project's secrets, by name: for the runner that claims a job, and for the step
/// library (`library::Secrets`), which looks for them in a step's text to put their names there
/// instead. Never sent to a person.
pub fn secret_values(app: &App, connection: &Connection, project_id: Id) -> ApiResult<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();

    for name in secret_names(connection, project_id)? {
        if let Some(value) = get_secret(connection, &app.config.secret_key, &secret_key(project_id, &name))? {
            values.insert(name, value);
        }
    }

    Ok(values)
}

fn one_line(text: &str, what: &str, max_chars: usize) -> ApiResult<String> {
    let text = text.trim();

    if text.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!("{what} must be one line of plain text")));
    }

    if text.chars().count() > max_chars {
        return Err(ApiError::bad_request(format!("{what} can be at most {max_chars} characters")));
    }

    Ok(text.to_string())
}

/// `owner/name`, as GitHub writes a repository; blank for none.
fn checked_repo(text: &str) -> ApiResult<Option<String>> {
    let text = text.trim().trim_end_matches(".git");
    let allowed = |part: &str| {
        !part.is_empty() && part.len() <= 100 && !part.starts_with('.') && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };

    if text.is_empty() {
        return Ok(None);
    }

    match text.split_once('/') {
        Some((owner, name)) if allowed(owner) && allowed(name) => Ok(Some(text.to_string())),
        _ => Err(ApiError::bad_request("Write the repository as owner/name, for example acme/shop")),
    }
}

/// A branch, tag or commit. It ends up on a git command line, so it cannot look like an option.
pub fn checked_ref(text: &str) -> ApiResult<String> {
    let text = one_line(text, "The ref", 200)?;

    if text.is_empty() || text.starts_with('-') || text.chars().any(char::is_whitespace) {
        return Err(ApiError::bad_request("The ref is a branch, a tag or a commit, without spaces"));
    }

    Ok(text)
}

/// A folder inside the repository, written from its root.
pub(crate) fn checked_directory(text: &str) -> ApiResult<String> {
    let text = one_line(text, "The directory", 300)?;
    let text = text.trim_start_matches("./").trim_end_matches('/');

    if text.starts_with('/') || text.contains('\\') || text.split('/').any(|part| part == ".." || part.is_empty() && !text.is_empty()) {
        return Err(ApiError::bad_request("The directory is a path inside the repository, such as e2e or apps/web"));
    }

    Ok(text.to_string())
}

/// A name a shell can export: letters, digits and `_`, not starting with a digit.
fn checked_name(name: &str) -> ApiResult<()> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());

    if valid {
        Ok(())
    } else {
        Err(ApiError::bad_request(format!("\"{name}\" cannot name a variable: use letters, digits and _, not starting with a digit")))
    }
}

fn checked_value(name: &str, value: &str) -> ApiResult<()> {
    if value.contains('\0') || value.chars().count() > MAX_VALUE_CHARS {
        return Err(ApiError::bad_request(format!("The value of {name} can be at most {MAX_VALUE_CHARS} characters")));
    }

    Ok(())
}

/// The address of the app an exploration opens: an `http` or `https` address, without a user name
/// or password in it (it is shown with the project's settings, kept with each job and written to
/// the audit log), one line; blank for none.
pub fn checked_app_url(text: &str) -> ApiResult<Option<String>> {
    let text = one_line(text, "The address of the app", MAX_APP_URL_CHARS)?;

    if text.is_empty() {
        return Ok(None);
    }

    let wrong = || ApiError::bad_request("The address of the app starts with http:// or https://, for example https://staging.example.com");
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).ok_or_else(wrong)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");

    if authority.is_empty() || text.chars().any(char::is_whitespace) {
        return Err(wrong());
    }

    if authority.contains('@') {
        return Err(ApiError::bad_request(
            "The address of the app cannot hold a user name or password: keep those in the project's secrets",
        ));
    }

    Ok(Some(text))
}

/// The name of a test account: also the name of its session, so one `e2e explore --session` takes
/// (letters, digits, '.', '_' and '-', starting with a letter or a digit).
fn checked_account_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    let fits = name.chars().count() <= MAX_ACCOUNT_CHARS
        && name.chars().next().is_some_and(|first| first.is_ascii_alphanumeric())
        && name.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'));

    if !fits {
        return Err(ApiError::bad_request(format!(
            "\"{name}\" cannot name a test account: letters, digits, '.', '_' and '-', at most 64 characters, starting with a letter or a digit"
        )));
    }

    Ok(name.to_string())
}

/// The part of the variables e2e reads an account's values from (`E2E_USER_<NAME>_USERNAME`,
/// `docs/reference/config.mdx` of the e2e package → `credentials`): its name in capitals, every other
/// character `_`. Two accounts with the same one fail every e2e command.
fn account_variable(name: &str) -> String {
    name.chars().map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_uppercase() } else { '_' }).collect()
}

/// The test accounts as typed: at most `MAX_ACCOUNTS`, each with a name that can be a session's and
/// the names of two secrets, no two that e2e would read from the same variables.
fn checked_accounts(accounts: &[E2eAccount]) -> ApiResult<Vec<E2eAccount>> {
    if accounts.len() > MAX_ACCOUNTS {
        return Err(ApiError::bad_request(format!("A project can have at most {MAX_ACCOUNTS} test accounts")));
    }

    let mut checked: Vec<E2eAccount> = Vec::new();

    for account in accounts {
        let name = checked_account_name(&account.name)?;
        let (username_secret, password_secret) = (account.username_secret.trim().to_string(), account.password_secret.trim().to_string());

        if username_secret.is_empty() || password_secret.is_empty() {
            return Err(ApiError::bad_request(format!("The test account {name} needs the secret that holds its user name and the one that holds its password")));
        }

        checked_name(&username_secret)?;
        checked_name(&password_secret)?;

        if let Some(other) = checked.iter().find(|other| account_variable(&other.name) == account_variable(&name)) {
            return Err(ApiError::bad_request(format!("The test accounts {} and {name} are one account to e2e: rename one of them", other.name)));
        }

        checked.push(E2eAccount { name, username_secret, password_secret });
    }

    Ok(checked)
}

/// Every secret the accounts name is one the project has (`names`, as they are after the save): an
/// account cannot point at nothing, and a secret an account uses cannot be removed.
fn checked_account_secrets(accounts: &[E2eAccount], names: &[String]) -> ApiResult<()> {
    for account in accounts {
        for secret in [&account.username_secret, &account.password_secret] {
            if !names.contains(secret) {
                return Err(ApiError::bad_request(format!(
                    "The test account {} uses the secret {secret}, which this project does not have: add it under Secrets, or pick another",
                    account.name
                )));
            }
        }
    }

    Ok(())
}

pub fn checked_video(text: &str) -> ApiResult<E2eVideoMode> {
    E2eVideoMode::parse(text.trim()).ok_or_else(|| ApiError::bad_request("The video mode is one of: on, retain-on-failure, on-first-retry, off"))
}

pub fn checked_trace(text: &str) -> ApiResult<E2eTraceMode> {
    E2eTraceMode::parse(text.trim()).ok_or_else(|| ApiError::bad_request("The trace mode is one of: on, retain-on-failure, off"))
}

/// `current` with what `input` says, each field checked. `known` are the project's own
/// repositories, whose default branches the server knows: an empty ref is the default branch of
/// the repository tested when it is one of them, otherwise `main`.
fn merged(current: E2eSettings, input: &SettingsInput, known: &[ProjectRepository]) -> ApiResult<E2eSettings> {
    let mut settings = current;

    if let Some(repo) = &input.repo {
        settings.repo = checked_repo(repo.as_deref().unwrap_or(""))?;
    }

    if let Some(git_ref) = &input.git_ref {
        settings.git_ref = match git_ref.trim().is_empty() {
            false => checked_ref(git_ref)?,
            true => known
                .iter()
                .find(|known| settings.repo_to_test().is_some_and(|tested| tested.eq_ignore_ascii_case(&known.full_name)))
                .map_or_else(|| DEFAULT_REF.to_string(), |known| known.default_branch.clone()),
        };
    }

    if let Some(directory) = &input.directory {
        settings.directory = checked_directory(directory)?;
    }

    if let Some(command) = &input.install_command {
        // Empty: the runner picks it from the lockfile where it installs.
        settings.install_command = one_line(command, "The install command", MAX_COMMAND_CHARS)?;
    }

    if let Some(arguments) = &input.run_args {
        settings.run_args = one_line(arguments, "The run arguments", MAX_COMMAND_CHARS)?;
    }

    if let Some(video) = &input.video {
        settings.video = checked_video(video)?;
    }

    if let Some(trace) = &input.trace {
        settings.trace = checked_trace(trace)?;
    }

    if let Some(env) = &input.env {
        for (name, value) in env {
            checked_name(name)?;
            checked_value(name, value)?;
        }

        settings.env = env.clone();
    }

    if let Some(app_url) = &input.app_url {
        settings.app_url = checked_app_url(app_url.as_deref().unwrap_or(""))?;
    }

    if let Some(accounts) = &input.accounts {
        settings.accounts = checked_accounts(accounts)?;
    }

    if let Some(minutes) = input.timeout_minutes {
        if !(1..=MAX_TIMEOUT_MINUTES).contains(&minutes) {
            return Err(ApiError::bad_request(format!("The timeout is between 1 and {MAX_TIMEOUT_MINUTES} minutes")));
        }

        settings.timeout_minutes = minutes;
    }

    Ok(settings)
}

/// Stores, replaces and removes the secrets `changes` names, and leaves the others alone.
fn save_secrets(app: &App, tx: &Tx, project_id: Id, settings: &E2eSettings, changes: &BTreeMap<String, Option<String>>) -> ApiResult<()> {
    for (name, value) in changes {
        checked_name(name)?;

        match value.as_deref() {
            None => clear_secret(tx, &secret_key(project_id, name))?,
            Some("") => return Err(ApiError::bad_request(format!("The secret {name} has no value; leave it out to keep the stored one"))),
            Some(value) => {
                checked_value(name, value)?;
                set_secret(tx, &app.config.secret_key, &secret_key(project_id, name), value)?;
            }
        }
    }

    let names = secret_names(tx, project_id)?;

    checked_account_secrets(&settings.accounts, &names)?;

    for account in &settings.accounts {
        let password = get_secret(tx, &app.config.secret_key, &secret_key(project_id, &account.password_secret))?.unwrap_or_default();

        if password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(ApiError::bad_request(format!(
                "The test account {} needs a password of at least {MIN_PASSWORD_CHARS} characters in the secret {}: e2e refuses a shorter one",
                account.name, account.password_secret
            )));
        }
    }

    if let Some(twice) = names.iter().find(|name| settings.env.contains_key(*name)) {
        return Err(ApiError::bad_request(format!("{twice} is both a variable and a secret; keep one of them")));
    }

    if names.len() > MAX_VARIABLES || settings.env.len() > MAX_VARIABLES {
        return Err(ApiError::bad_request(format!("A project can have at most {MAX_VARIABLES} variables and {MAX_VARIABLES} secrets")));
    }

    Ok(())
}

/// Each stored secret of the project by name, with its sealed bytes: a secret saved again seals
/// anew, so it reads as replaced.
fn sealed_secrets(connection: &Connection, project_id: Id) -> ApiResult<BTreeMap<String, Vec<u8>>> {
    let prefix = secret_prefix(project_id);
    let rows = query_all(
        connection,
        "SELECT substr(name, ?2), sealed FROM secret WHERE substr(name, 1, ?3) = ?1",
        (&prefix, prefix.len() as i64 + 1, prefix.len() as i64),
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )?;

    Ok(rows.into_iter().collect())
}

/// Writes what a save changed to the audit log of the project's organization (TEAM-63): one
/// `SettingsChanged` entry with the plain settings that changed (the variables by name only), and
/// one entry for each secret set, replaced or removed, by name alone. Nothing when nothing changed.
fn audit_saved(tx: &Tx, access: &ProjectAccess, before: &E2eSettings, after: &E2eSettings, sealed: BTreeMap<String, Vec<u8>>) -> ApiResult<()> {
    let plain = |settings: &E2eSettings| -> ApiResult<Value> {
        let mut fields = serde_json::to_value(settings)?;

        if let Some(fields) = fields.as_object_mut() {
            for derived in ["projectRepo", "secretNames", "env", "mayNeedOwnSuite"] {
                fields.remove(derived);
            }
        }

        Ok(fields)
    };
    let mut changes = audit::differences(&plain(before)?, &plain(after)?);
    let mut variables = Map::new();

    for (list, names) in [
        ("added", after.env.keys().filter(|name| !before.env.contains_key(*name)).collect::<Vec<_>>()),
        ("changed", after.env.iter().filter(|(name, value)| before.env.get(*name).is_some_and(|old| old != *value)).map(|(name, _)| name).collect()),
        ("removed", before.env.keys().filter(|name| !after.env.contains_key(*name)).collect()),
    ] {
        if !names.is_empty() {
            variables.insert(list.to_string(), json!(names));
        }
    }

    if !variables.is_empty() {
        changes.insert("env".to_string(), Value::Object(variables));
    }

    if !changes.is_empty() {
        tx.audit_project(access, AuditKind::SettingsChanged, Target::in_project(access, "settings", None, "e2e"), json!({ "changes": changes }))?;
    }

    let now = sealed_secrets(tx, access.id)?;
    let names: std::collections::BTreeSet<&String> = sealed.keys().chain(now.keys()).collect();

    for name in names {
        let kind = match (sealed.get(name), now.get(name)) {
            (None, Some(_)) => AuditKind::SecretSet,
            (Some(old), Some(new)) if old != new => AuditKind::SecretRotated,
            (Some(_), None) => AuditKind::SecretRemoved,
            _ => continue,
        };

        tx.audit_project(access, kind, Target::in_project(access, "secret", None, name.as_str()), json!({}))?;
    }

    Ok(())
}

/// Saves a project administrator's changes and answers with the settings as they now are.
pub fn save(app: &App, tx: &Tx, user: &AuthUser, project_key: &str, input: &SettingsInput) -> ApiResult<E2eSettings> {
    let access = project_access(tx, user, project_key)?;
    access.require_admin()?;

    let known = app.project_repositories(tx, access.id)?;
    let current = load_with_project_repo(app, tx, access.id)?;
    let sealed = sealed_secrets(tx, access.id)?;
    let settings = merged(current.clone(), input, &known)?;

    tx.execute(
        "INSERT INTO e2e_settings (project_id, repo, git_ref, directory, install_command, run_args, video, trace, env, timeout_minutes, updated_at, app_url, accounts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT (project_id) DO UPDATE SET repo = ?2, git_ref = ?3, directory = ?4, install_command = ?5, run_args = ?6, video = ?7, trace = ?8,
                                                env = ?9, timeout_minutes = ?10, updated_at = ?11, app_url = ?12, accounts = ?13",
        rusqlite::params![
            access.id,
            settings.repo,
            settings.git_ref,
            settings.directory,
            settings.install_command,
            settings.run_args,
            settings.video.as_str(),
            settings.trace.as_str(),
            serde_json::to_string(&settings.env)?,
            settings.timeout_minutes,
            &tx.now,
            settings.app_url,
            serde_json::to_string(&settings.accounts)?,
        ],
    )?;
    save_secrets(app, tx, access.id, &settings, input.secrets.as_ref().unwrap_or(&BTreeMap::new()))?;
    audit_saved(tx, &access, &current, &settings, sealed)?;
    tx.emit("e2e.settings", Some(access.id), None, json!({ "repo": settings.repo }))?;

    load_with_project_repo(app, tx, access.id)
}

async fn read_settings(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> ApiResult<Json<E2eSettings>> {
    app.run(move |app| app.read(|connection| load_with_project_repo(app, connection, project_access(connection, &user, &key)?.id))).await.map(Json)
}

async fn write_settings(
    State(app): State<App>,
    user: AuthUser,
    Path(key): Path<String>,
    Json(input): Json<SettingsInput>,
) -> ApiResult<Json<E2eSettings>> {
    app.run(move |app| app.write(user.actor(), |tx| save(app, tx, &user, &key, &input))).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_refs_and_directories_are_checked() {
        assert_eq!(checked_repo(" acme/shop.git ").unwrap().as_deref(), Some("acme/shop"));
        assert_eq!(checked_repo("").unwrap(), None);
        assert!(checked_repo("https://github.com/acme/shop").is_err());
        assert!(checked_repo("acme/../shop").is_err());

        assert_eq!(checked_ref("feature/WEB-9").unwrap(), "feature/WEB-9");
        // It must not read as an option of git.
        assert!(checked_ref("--upload-pack=x").is_err());
        assert!(checked_ref("main branch").is_err());

        assert_eq!(checked_directory("./apps/web/").unwrap(), "apps/web");
        assert_eq!(checked_directory("").unwrap(), "");
        assert!(checked_directory("../other").is_err());
        assert!(checked_directory("/etc").is_err());
        assert!(checked_directory("a//b").is_err());
    }

    #[test]
    fn test_accounts_are_named_as_sessions_and_never_two_that_e2e_reads_from_the_same_variables() {
        let account = |name: &str, username: &str, password: &str| E2eAccount { name: name.into(), username_secret: username.into(), password_secret: password.into() };

        let checked = checked_accounts(&[account(" admin ", " ADMIN_USER", "ADMIN_PASSWORD "), account("team.lead_2", "LEAD_USER", "LEAD_PASSWORD")]).unwrap();
        assert_eq!(checked[0], account("admin", "ADMIN_USER", "ADMIN_PASSWORD"));
        assert_eq!(checked.len(), 2);

        for wrong in ["", "-admin", ".admin", "two words", "admin/x", &"a".repeat(65)] {
            assert!(checked_accounts(&[account(wrong, "U", "P")]).is_err(), "{wrong}");
        }

        // `svc-a` and `svc_a` are both E2E_USER_SVC_A_*.
        let twice = checked_accounts(&[account("svc-a", "U", "P"), account("svc_a", "U2", "P2")]).unwrap_err();
        assert!(twice.message.contains("svc-a and svc_a"), "{}", twice.message);
        assert!(checked_accounts(&[account("admin", "", "P")]).is_err());
        assert!(checked_accounts(&[account("admin", "1USER", "P")]).is_err());
        assert!(checked_accounts(&vec![account("a", "U", "P"); 21].iter().enumerate().map(|(at, one)| E2eAccount { name: format!("a{at}"), ..one.clone() }).collect::<Vec<_>>()).is_err());

        // Each secret an account names is one the project has.
        let names = vec!["ADMIN_PASSWORD".to_string(), "ADMIN_USER".to_string()];
        assert!(checked_account_secrets(&checked[..1], &names).is_ok());
        assert!(checked_account_secrets(&checked, &names).unwrap_err().message.contains("uses the secret LEAD_USER"));
    }

    #[test]
    fn the_address_of_the_app_is_a_web_address_without_credentials() {
        assert_eq!(checked_app_url(" https://staging.example.com/shop ").unwrap().as_deref(), Some("https://staging.example.com/shop"));
        assert_eq!(checked_app_url("http://127.0.0.1:3000").unwrap().as_deref(), Some("http://127.0.0.1:3000"));
        assert_eq!(checked_app_url("").unwrap(), None);
        assert!(checked_app_url("staging.example.com").is_err());
        assert!(checked_app_url("ftp://example.com").is_err());
        assert!(checked_app_url("https://").is_err());
        assert!(checked_app_url("https://ex ample.com").is_err());
        assert!(checked_app_url("https://ada:pw@example.com").is_err());
        assert!(checked_app_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn an_empty_ref_is_the_default_branch_of_the_project_repository_and_an_empty_install_command_stays_empty() {
        let known = [
            ProjectRepository { full_name: "acme/shop".into(), default_branch: "trunk".into(), git_base: None },
            ProjectRepository { full_name: "acme/admin".into(), default_branch: "develop".into(), git_base: None },
        ];
        let current = E2eSettings { project_repo: Some("acme/shop".into()), ..defaults() };
        let empty = SettingsInput { git_ref: Some(" ".into()), install_command: Some(" ".into()), ..Default::default() };

        let saved = merged(current.clone(), &empty, &known).unwrap();
        assert_eq!((saved.git_ref.as_str(), saved.install_command.as_str()), ("trunk", ""));

        // The project's second repository has its own default branch; another repository's is not known here.
        let admin = SettingsInput { repo: Some(Some("Acme/Admin".into())), ..empty.clone() };
        assert_eq!(merged(current.clone(), &admin, &known).unwrap().git_ref, "develop");
        let other = SettingsInput { repo: Some(Some("acme/other".into())), ..empty.clone() };
        assert_eq!(merged(current.clone(), &other, &known).unwrap().git_ref, "main");
        assert_eq!(merged(current.clone(), &empty, &[]).unwrap().git_ref, "main");

        let typed = SettingsInput { git_ref: Some("release".into()), install_command: Some("pnpm i".into()), ..Default::default() };
        let saved = merged(current, &typed, &known).unwrap();
        assert_eq!((saved.git_ref.as_str(), saved.install_command.as_str()), ("release", "pnpm i"));
    }
}
