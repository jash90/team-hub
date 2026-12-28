//! A project's test settings: which repository holds its suite and how a runner runs it.
//! Plain values are a row of `e2e_settings`; secret values are encrypted in the core's
//! `secret` table and leave the server only for the runner that claims a job. So do the passwords
//! of the project's test accounts (TEAM-89), each sealed for its account alone and kept apart
//! from the project's secrets (`account_key`).

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hub_app::access::{project_access, ProjectAccess};
use hub_app::db::{query_all, query_one};
use hub_app::secrets::{clear_secret, get_secret, set_secret};
use hub_app::services::audit::{self, Target};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, ProjectRepository, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::Connection;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};
use url::{Host, Url};

use crate::types::{E2eAccount, E2eAccountInput, E2eSettings, E2eTraceMode, E2eVideoMode};

const DEFAULT_REF: &str = "main";
/// What a runner that cannot pick the install command itself runs when none is set.
pub const DEFAULT_INSTALL: &str = "npm ci";
const DEFAULT_TIMEOUT_MINUTES: i64 = 30;
const MAX_TIMEOUT_MINUTES: i64 = 240;
/// Tests made from an exploration that one run verifies, unless the project says otherwise (TEAM-162).
/// On AT's run 42 (job 183) a test took 7 to 75 seconds, about 22 on average: ten fit well within the
/// 15 minutes an access token often lives, and 75 tests sign in 8 times, not 75 (signing in before each
/// test was refused with 429).
pub const DEFAULT_SCENARIO_BATCH_SIZE: i64 = 10;
const MAX_SCENARIO_BATCH_SIZE: i64 = 100;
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
/// The longest login of a test account.
const MAX_LOGIN_CHARS: usize = 256;
/// The start of the variables a runner hands an account's login and password in
/// (`E2E_USER_<NAME>_USERNAME`, `_PASSWORD`): no secret of the project may take one of them.
const ACCOUNT_VARIABLES: &str = "E2E_USER_";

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
    pub scenario_batch_size: Option<i64>,
    /// The address of the app explorations open; `null` or blank takes it away.
    #[serde(deserialize_with = "present")]
    pub app_url: Option<Option<String>>,
    /// The project's test accounts, all of them: what is sent replaces what is stored.
    pub accounts: Option<Vec<E2eAccountInput>>,
    /// The administrator keeps a new `repo` that no GitHub App installation of the organization
    /// reaches in this project (TEAM-96), knowing that only people's own runners and the desktop
    /// app, which clone it as a person, can test it. Without it such a repository is refused.
    pub own_runners_only: bool,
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
        scenario_batch_size: DEFAULT_SCENARIO_BATCH_SIZE,
        app_url: None,
        accounts: Vec::new(),
        former_account_secrets: Vec::new(),
        may_need_own_suite: true,
        repo_unreachable: false,
    }
}

/// Where the core's `secret` table keeps a project's secret of this name.
fn secret_key(project_id: Id, name: &str) -> String {
    format!("{}{name}", secret_prefix(project_id))
}

fn secret_prefix(project_id: Id) -> String {
    format!("e2e:{project_id}:")
}

/// Where the core's `secret` table keeps the password of the project's test account `name`
/// (TEAM-89): outside `secret_prefix`, so it is none of the project's secrets, is never listed with
/// them and never goes to a runner as one.
fn account_key(project_id: Id, name: &str) -> String {
    format!("{}{name}", account_prefix(project_id))
}

fn account_prefix(project_id: Id) -> String {
    format!("e2e-account:{project_id}:")
}

/// The project's secrets and the passwords of its test accounts, when the project is deleted.
pub fn forget_secrets(connection: &Connection, project_id: Id) -> ApiResult<()> {
    for prefix in [secret_prefix(project_id), account_prefix(project_id)] {
        connection.execute("DELETE FROM secret WHERE substr(name, 1, length(?1)) = ?1", [&prefix])?;
    }

    Ok(())
}

/// The names stored under `prefix` in the core's `secret` table, without it, sorted.
fn names_under(connection: &Connection, prefix: &str) -> ApiResult<Vec<String>> {
    query_all(
        connection,
        "SELECT substr(name, ?2) FROM secret WHERE substr(name, 1, ?3) = ?1 ORDER BY name",
        (prefix, prefix.len() as i64 + 1, prefix.len() as i64),
        |row| row.get(0),
    )
}

fn secret_names(connection: &Connection, project_id: Id) -> ApiResult<Vec<String>> {
    names_under(connection, &secret_prefix(project_id))
}

/// A test account as `e2e_settings.accounts` and `e2e_job.scaffold_accounts` keep it: its name
/// and login. Never its password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredAccount {
    pub name: String,
    pub login: String,
}

/// A test account as it was kept before accounts had a login and a password of their own (TEAM-89):
/// the names of two of the project's secrets.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAccount {
    name: String,
    username_secret: String,
    password_secret: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum KeptAccount {
    Current(StoredAccount),
    Legacy(LegacyAccount),
}

/// The accounts a JSON list of them holds, in either shape: an entry that is neither is left out
/// and logged (by its position: never its content), so that one odd entry never empties the list.
/// Reading never writes: `migrate_accounts` turns the old shape into the new one.
fn kept_accounts(text: &str, project_id: Id) -> Vec<KeptAccount> {
    let entries: Vec<Value> = match serde_json::from_str(text) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!("the test accounts of project {project_id} are not a JSON list: {error}");
            return Vec::new();
        }
    };

    entries
        .into_iter()
        .enumerate()
        .filter_map(|(at, entry)| match serde_json::from_value(entry) {
            Ok(account) => Some(account),
            Err(error) => {
                tracing::warn!("test account {at} of project {project_id} is left out: {error}");
                None
            }
        })
        .collect()
}

/// The names and logins of the accounts a JSON list holds, in either shape: an account of the old
/// shape has no login until `migrate_accounts` gives it one.
pub(crate) fn stored_accounts(text: &str, project_id: Id) -> Vec<StoredAccount> {
    kept_accounts(text, project_id)
        .into_iter()
        .map(|account| match account {
            KeptAccount::Current(account) => account,
            KeptAccount::Legacy(account) => StoredAccount { name: account.name, login: String::new() },
        })
        .collect()
}

/// The accounts as they are stored: name and login.
pub(crate) fn to_store(accounts: &[E2eAccount]) -> Vec<StoredAccount> {
    accounts.iter().map(|account| StoredAccount { name: account.name.clone(), login: account.login.clone() }).collect()
}

/// The accounts of `text` with whether each has a password stored.
fn accounts_of(connection: &Connection, project_id: Id, text: &str) -> ApiResult<Vec<E2eAccount>> {
    let with_password = names_under(connection, &account_prefix(project_id))?;

    Ok(stored_accounts(text, project_id)
        .into_iter()
        .map(|account| E2eAccount { has_password: with_password.contains(&account.name), name: account.name, login: account.login })
        .collect())
}

/// The secrets of the project that held an account's user name or password before TEAM-89 and are
/// still there.
fn former_account_secrets(connection: &Connection, project_id: Id, names: &[String]) -> ApiResult<Vec<String>> {
    let former: Vec<String> =
        query_all(connection, "SELECT name FROM e2e_former_account_secret WHERE project_id = ?1 ORDER BY name", [project_id], |row| row.get(0))?;

    Ok(former.into_iter().filter(|name| names.contains(name)).collect())
}

/// The project's settings; the defaults, without a repository, when none were saved.
/// `project_repo` stays empty: `load_with_project_repo` fills it in.
pub fn load(connection: &Connection, project_id: Id) -> ApiResult<E2eSettings> {
    let stored = query_one(
        connection,
        "SELECT repo, git_ref, directory, install_command, run_args, video, trace, env, timeout_minutes, app_url, accounts, scenario_batch_size FROM e2e_settings WHERE project_id = ?1",
        [project_id],
        |row| {
            let (video, trace, env): (String, String, String) = (row.get(5)?, row.get(6)?, row.get(7)?);
            let accounts: String = row.get(10)?;

            Ok((E2eSettings {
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
                scenario_batch_size: row.get(11)?,
                app_url: row.get(9)?,
                accounts: Vec::new(),
                former_account_secrets: Vec::new(),
                may_need_own_suite: true,
                repo_unreachable: false,
            }, accounts))
        },
    )?;
    let mut settings = match stored {
        Some((mut settings, accounts)) => {
            settings.accounts = accounts_of(connection, project_id, &accounts)?;
            settings
        }
        None => defaults(),
    };
    settings.secret_names = secret_names(connection, project_id)?;
    settings.former_account_secrets = former_account_secrets(connection, project_id, &settings.secret_names)?;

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
    settings.repo_unreachable = match settings.repo_to_test() {
        Some(repo) => !app.repository_reachable(connection, project_id, repo)?,
        None => false,
    };

    Ok(settings)
}

/// Why a repository saved in the Tests settings is refused (TEAM-96): no GitHub App installation
/// of the organization reaches it in this project, so a runner without a person's own git access
/// could not clone it, and every job in it would fail when claimed.
pub const UNREACHABLE_REPO: &str = "repo_unreachable";

/// Refuses a new `repo` that the project's runners could not be given a token for
/// (`App::repository_reachable`), unless the administrator keeps it for people's own runners
/// (`own_runners_only`). Only a repository that changes is checked: one saved before stays
/// (the page warns about it, `E2eSettings::repo_unreachable`), and so does an empty field, which
/// tests the project's own repository (the page warns about that one too while nothing reaches it).
/// A repository connected to the project (`known`) is refused
/// too while no installation reaches it (TEAM-103): being connected is not enough for a token, so
/// the refusal then names what is missing, the organization's GitHub App installed on it.
fn check_reachable(
    app: &App,
    connection: &Connection,
    project_id: Id,
    known: &[ProjectRepository],
    saved: Option<&str>,
    repo: Option<&str>,
    own_runners_only: bool,
) -> ApiResult<()> {
    let Some(repo) = repo else { return Ok(()) };
    let same = |other: &str| other.eq_ignore_ascii_case(repo);

    if own_runners_only || saved.is_some_and(same) || app.repository_reachable(connection, project_id, repo)? {
        return Ok(());
    }

    let message = match known.iter().any(|known| same(&known.full_name)) {
        true => format!(
            "{repo} is connected to this project, but no GitHub App installation of the organization reaches it, so a shared runner gets nothing to clone it with; install the organization's GitHub App on the repository, or lift the installation's suspension"
        ),
        false => format!(
            "No GitHub App installation of the organization reaches {repo} in this project, so a shared runner gets nothing to clone it with; connect the repository in the project's GitHub settings, or leave the field empty"
        ),
    };

    Err(ApiError::new(axum::http::StatusCode::BAD_REQUEST, UNREACHABLE_REPO, message))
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

/// The passwords of the project's test accounts, by account name: for the runner that claims a
/// job, and for the step library, which looks for them in a step's text (`library::Secrets`).
/// Never sent to a person.
pub fn account_passwords(app: &App, connection: &Connection, project_id: Id) -> ApiResult<BTreeMap<String, String>> {
    let mut passwords = BTreeMap::new();

    for name in names_under(connection, &account_prefix(project_id))? {
        if let Some(password) = get_secret(connection, &app.config.secret_key, &account_key(project_id, &name))? {
            passwords.insert(name, password);
        }
    }

    Ok(passwords)
}

/// What the runner of a job gets of the project's test accounts, beside its secrets: for each
/// account with a login and a password, `E2E_USER_<NAME>_USERNAME` and `E2E_USER_<NAME>_PASSWORD`,
/// the variables e2e reads a credential from (`docs/reference/environment.mdx` of the e2e package),
/// which win over a value the suite's config sets and are ignored for a name it does not declare.
pub fn account_variables(app: &App, connection: &Connection, project_id: Id, accounts: &[E2eAccount]) -> ApiResult<BTreeMap<String, String>> {
    let passwords = account_passwords(app, connection, project_id)?;
    let mut variables = BTreeMap::new();

    for account in accounts.iter().filter(|account| !account.login.trim().is_empty()) {
        if let Some(password) = passwords.get(&account.name) {
            let name = account_variable(&account.name);

            variables.insert(format!("{ACCOUNT_VARIABLES}{name}_USERNAME"), account.login.clone());
            variables.insert(format!("{ACCOUNT_VARIABLES}{name}_PASSWORD"), password.clone());
        }
    }

    Ok(variables)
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

/// The address of the app an exploration opens: an `https` address, or an `http` one of the runner's own
/// computer, without a user name or password in it (it is shown with the project's settings, kept with
/// each job and written to the audit log), one line; blank for none. What else is refused here the e2e
/// package would refuse as `INVALID_APP_URL` (`docs/reference/errors.mdx`), once the runner has installed
/// the suite and fetched a browser (TEAM-232).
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

    let url = Url::parse(&text).map_err(|_| wrong())?;

    if url.query().is_some_and(|query| !query.is_empty()) || url.fragment().is_some_and(|fragment| !fragment.is_empty()) {
        return Err(ApiError::bad_request("The address of the app ends with its path: leave out what starts with ? or #"));
    }

    if url.scheme() == "http" && !of_the_runners_computer(&url) {
        return Err(ApiError::bad_request(
            "A test runner opens http:// only on its own computer (http://localhost): enter the address of the app that starts with https://",
        ));
    }

    Ok(Some(text))
}

/// Whether an address is one of the computer it is opened on, where the e2e package takes plain `http`
/// (`isLoopbackHost` of `@e2e-dev/core`).
fn of_the_runners_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');

            name == "localhost" || name.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The address of the project's app, for work that opens it: `none` when there is none. One stored before
/// `checked_app_url` refused it is refused here, when the work is started and not in the middle of it.
pub fn app_to_open(settings: &E2eSettings, none: &'static str) -> ApiResult<String> {
    let app_url = settings.app_url.clone().ok_or_else(|| ApiError::conflict(none))?;

    if checked_app_url(&app_url).is_err() {
        return Err(ApiError::conflict(
            "A test runner cannot open the address of this project's app: it has to start with https://, or be one of the runner's own computer (http://localhost), without ? or #. A project administrator changes it in Project settings → Tests (App to explore)",
        ));
    }

    Ok(app_url)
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
pub(crate) fn account_variable(name: &str) -> String {
    name.chars().map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_uppercase() } else { '_' }).collect()
}

/// A test account as a save takes it: name and login checked, a new password when one was typed,
/// and the name it was stored under before this save (none for a new account).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedAccount {
    name: String,
    login: String,
    password: Option<String>,
    previous_name: Option<String>,
}

/// The test accounts as typed: at most `MAX_ACCOUNTS`, each with a name that can be a session's, a
/// login of one line (`MAX_LOGIN_CHARS`), a new password, if any, that e2e takes (`MIN_PASSWORD_CHARS`
/// or more), and no two that e2e would read from the same variables. Whether a login or a password is
/// missing is for `save_accounts`, which knows the accounts already stored.
fn checked_accounts(accounts: &[E2eAccountInput]) -> ApiResult<Vec<CheckedAccount>> {
    if accounts.len() > MAX_ACCOUNTS {
        return Err(ApiError::bad_request(format!("A project can have at most {MAX_ACCOUNTS} test accounts")));
    }

    let mut checked: Vec<CheckedAccount> = Vec::new();

    for account in accounts {
        let name = checked_account_name(&account.name)?;
        let login = account.login.trim().to_string();
        let password = account.password.clone().filter(|password| !password.is_empty());
        let previous_name = account.previous_name.as_deref().map(str::trim).filter(|previous| !previous.is_empty()).map(str::to_string);

        if login.chars().any(char::is_control) || login.chars().count() > MAX_LOGIN_CHARS {
            return Err(ApiError::bad_request(format!("The login of the test account {name} is one line of at most {MAX_LOGIN_CHARS} characters")));
        }

        if let Some(password) = &password {
            if password.chars().count() < MIN_PASSWORD_CHARS {
                return Err(ApiError::bad_request(format!(
                    "The password of the test account {name} needs at least {MIN_PASSWORD_CHARS} characters: e2e refuses a shorter one"
                )));
            }

            if password.contains('\0') || password.chars().count() > MAX_VALUE_CHARS {
                return Err(ApiError::bad_request(format!("The password of the test account {name} can be at most {MAX_VALUE_CHARS} characters")));
            }
        }

        if let Some(other) = checked.iter().find(|other| account_variable(&other.name) == account_variable(&name)) {
            return Err(ApiError::bad_request(format!("The test accounts {} and {name} are one account to e2e: rename one of them", other.name)));
        }

        checked.push(CheckedAccount { name, login, password, previous_name });
    }

    Ok(checked)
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

    if let Some(minutes) = input.timeout_minutes {
        if !(1..=MAX_TIMEOUT_MINUTES).contains(&minutes) {
            return Err(ApiError::bad_request(format!("The timeout is between 1 and {MAX_TIMEOUT_MINUTES} minutes")));
        }

        settings.timeout_minutes = minutes;
    }

    if let Some(size) = input.scenario_batch_size {
        if !(1..=MAX_SCENARIO_BATCH_SIZE).contains(&size) {
            return Err(ApiError::bad_request(format!("A batch of tests to verify holds between 1 and {MAX_SCENARIO_BATCH_SIZE} tests")));
        }

        settings.scenario_batch_size = size;
    }

    Ok(settings)
}

/// The names of the properties of `Object.prototype` (`Object.getOwnPropertyNames(Object.prototype)`
/// in Node 25), which no secret takes.
pub const OBJECT_PROPERTIES: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// Stores, replaces and removes the secrets `changes` names, and leaves the others alone.
fn save_secrets(app: &App, tx: &Tx, project_id: Id, settings: &E2eSettings, changes: &BTreeMap<String, Option<String>>) -> ApiResult<()> {
    for (name, value) in changes {
        checked_name(name)?;

        match value.as_deref() {
            None => {
                clear_secret(tx, &secret_key(project_id, name))?;
                tx.execute("DELETE FROM e2e_former_account_secret WHERE project_id = ?1 AND name = ?2", (project_id, name))?;
            }
            Some("") => return Err(ApiError::bad_request(format!("The secret {name} has no value; leave it out to keep the stored one"))),
            // A runner gets each test account's login and password in such a variable: a secret
            // of that name would take its place, or lose it. One stored before can still go.
            Some(_) if name.to_ascii_uppercase().starts_with(ACCOUNT_VARIABLES) => {
                return Err(ApiError::bad_request(format!(
                    "{name} cannot name a secret: a runner gets the login and password of each test account in variables that start with E2E_USER_"
                )));
            }
            // The web keeps what a save will do to the secrets by name in a plain object, where such
            // a name is a property every object has already. One stored before can still go.
            Some(_) if OBJECT_PROPERTIES.contains(&name.as_str()) => {
                return Err(ApiError::bad_request(format!("{name} cannot name a secret: every JavaScript object has a property of that name")));
            }
            Some(value) => {
                checked_value(name, value)?;
                set_secret(tx, &app.config.secret_key, &secret_key(project_id, name), value)?;
            }
        }
    }

    let names = secret_names(tx, project_id)?;

    if let Some(twice) = names.iter().find(|name| settings.env.contains_key(*name)) {
        return Err(ApiError::bad_request(format!("{twice} is both a variable and a secret; keep one of them")));
    }

    if names.len() > MAX_VARIABLES || settings.env.len() > MAX_VARIABLES {
        return Err(ApiError::bad_request(format!("A project can have at most {MAX_VARIABLES} variables and {MAX_VARIABLES} secrets")));
    }

    Ok(())
}

/// Each name stored under `prefix` (without it) with its sealed bytes: a value saved again seals
/// anew, so it reads as replaced.
fn sealed_under(connection: &Connection, prefix: &str) -> ApiResult<BTreeMap<String, Vec<u8>>> {
    let rows = query_all(
        connection,
        "SELECT substr(name, ?2), sealed FROM secret WHERE substr(name, 1, ?3) = ?1",
        (prefix, prefix.len() as i64 + 1, prefix.len() as i64),
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )?;

    Ok(rows.into_iter().collect())
}

/// The sealed bytes of the project's secrets and of its accounts' passwords, the latter as
/// `account <name>`: what `audit_saved` compares before and after a save.
fn sealed_values(connection: &Connection, project_id: Id) -> ApiResult<BTreeMap<String, Vec<u8>>> {
    let mut sealed = sealed_under(connection, &secret_prefix(project_id))?;

    sealed.extend(sealed_under(connection, &account_prefix(project_id))?.into_iter().map(|(name, bytes)| (format!("account {name}"), bytes)));

    Ok(sealed)
}

/// The accounts of a save as the settings hold them, and their passwords stored, moved and removed
/// (TEAM-89). An account sent with `previous_name` is the stored account of that name, renamed or
/// not: it keeps that account's password unless a new one was typed. One sent without it is new and
/// takes nothing stored before, even under a name an account had. A password no account keeps is
/// removed. Every password is read before any is written, so two accounts that swap names each keep
/// their own. An empty login keeps the stored one for an account `migrated` just gave one (the form
/// read it before, without a login). Refused: a new account without a login or a password, and an
/// emptied login; an account stored without one (from before TEAM-89, its secret gone) may stay so,
/// and cannot sign in until a project administrator types it.
fn save_accounts(
    app: &App,
    tx: &Tx,
    project_id: Id,
    stored: &[E2eAccount],
    migrated: &[String],
    accounts: &[CheckedAccount],
) -> ApiResult<Vec<E2eAccount>> {
    let before = account_passwords(app, tx, project_id)?;
    let mut after: BTreeMap<String, String> = BTreeMap::new();
    let mut saved: Vec<E2eAccount> = Vec::new();

    for account in accounts {
        let had = account.previous_name.as_deref().and_then(|previous| stored.iter().find(|known| known.name == previous));
        let login = match had {
            Some(had) if account.login.is_empty() && migrated.contains(&had.name) => had.login.clone(),
            _ => account.login.clone(),
        };

        if login.is_empty() && had.is_none_or(|had| !had.login.is_empty()) {
            return Err(ApiError::bad_request(format!("Type the login of the test account {}", account.name)));
        }

        let kept = had.and_then(|had| before.get(&had.name)).cloned();

        match account.password.clone().or(kept) {
            Some(password) => {
                after.insert(account.name.clone(), password);
            }
            None if had.is_some_and(|had| !had.has_password) => {}
            None => return Err(ApiError::bad_request(format!("Type the password of the test account {}", account.name))),
        }

        saved.push(E2eAccount { has_password: after.contains_key(&account.name), name: account.name.clone(), login });
    }

    let names: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();

    for name in names {
        match (before.get(name), after.get(name)) {
            (old, Some(new)) if old != Some(new) => set_secret(tx, &app.config.secret_key, &account_key(project_id, name), new)?,
            (Some(_), None) => clear_secret(tx, &account_key(project_id, name))?,
            _ => {}
        }
    }

    Ok(saved)
}

/// Writes what a save changed to the audit log of the project's organization (TEAM-63): one
/// `SettingsChanged` entry with the plain settings that changed (the variables by name only, the
/// test accounts by name and login), and one entry for each secret or account password set,
/// replaced or removed, by name alone (`account <name>` for a password). Nothing when nothing changed.
fn audit_saved(tx: &Tx, access: &ProjectAccess, before: &E2eSettings, after: &E2eSettings, sealed: BTreeMap<String, Vec<u8>>) -> ApiResult<()> {
    let plain = |settings: &E2eSettings| -> ApiResult<Value> {
        let mut fields = serde_json::to_value(settings)?;

        if let Some(fields) = fields.as_object_mut() {
            for derived in ["projectRepo", "secretNames", "env", "mayNeedOwnSuite", "formerAccountSecrets"] {
                fields.remove(derived);
            }

            fields.insert("accounts".to_string(), serde_json::to_value(to_store(&settings.accounts))?);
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

    let now = sealed_values(tx, access.id)?;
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
    let migrated = migrate_accounts(app, tx, access.id)?;

    let known = app.project_repositories(tx, access.id)?;
    let current = load_with_project_repo(app, tx, access.id)?;
    let sealed = sealed_values(tx, access.id)?;
    let mut settings = merged(current.clone(), input, &known)?;
    check_reachable(app, tx, access.id, &known, current.repo.as_deref(), settings.repo.as_deref(), input.own_runners_only)?;

    if let Some(accounts) = &input.accounts {
        settings.accounts = save_accounts(app, tx, access.id, &current.accounts, &migrated, &checked_accounts(accounts)?)?;
    }

    tx.execute(
        "INSERT INTO e2e_settings (project_id, repo, git_ref, directory, install_command, run_args, video, trace, env, timeout_minutes, updated_at, app_url, accounts,
                                   scenario_batch_size)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT (project_id) DO UPDATE SET repo = ?2, git_ref = ?3, directory = ?4, install_command = ?5, run_args = ?6, video = ?7, trace = ?8,
                                                env = ?9, timeout_minutes = ?10, updated_at = ?11, app_url = ?12, accounts = ?13, scenario_batch_size = ?14",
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
            serde_json::to_string(&to_store(&settings.accounts))?,
            settings.scenario_batch_size,
        ],
    )?;
    save_secrets(app, tx, access.id, &settings, input.secrets.as_ref().unwrap_or(&BTreeMap::new()))?;
    audit_saved(tx, &access, &current, &settings, sealed)?;
    tx.emit("e2e.settings", Some(access.id), None, json!({ "repo": settings.repo }))?;

    load_with_project_repo(app, tx, access.id)
}

// ---------- test accounts from before TEAM-89 ----------

/// Gives the project's test accounts kept in the old shape (the names of two of the project's
/// secrets) a login and a password of their own (TEAM-89): the login is the value of the user name
/// secret, the password a copy of the password secret's value, sealed for the account. An account
/// whose secret is gone is kept without that value, and cannot sign in until a project administrator
/// types it. The old secrets stay: a suite in the repository may read them (`process.env.<NAME>`,
/// as the `e2e.config.ts` of the scenario pull requests of TEAM-30 does); they are listed as former
/// account secrets until a person removes them. One `SettingsChanged` entry, by the system, says so.
/// A secret that is there but cannot be opened (the instance key is not the one it was sealed with)
/// fails the call, so that nothing of the old accounts is lost: the project stays in the old shape
/// until the key is right. Nothing to do, and nothing written, for a project with no account of the
/// old shape. Answers the names of the accounts it turned. Run when the module starts
/// (`migrate_all_accounts`), and before a save, a claim and a scenario's run read the accounts.
pub fn migrate_accounts(app: &App, tx: &Tx, project_id: Id) -> ApiResult<Vec<String>> {
    let Some(text) = query_one(tx, "SELECT accounts FROM e2e_settings WHERE project_id = ?1", [project_id], |row| row.get::<_, String>(0))? else {
        return Ok(Vec::new());
    };
    let kept = kept_accounts(&text, project_id);

    if !kept.iter().any(|account| matches!(account, KeptAccount::Legacy(_))) {
        return Ok(Vec::new());
    }

    let key = &app.config.secret_key;
    let mut accounts: Vec<StoredAccount> = Vec::new();
    let mut former: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut turned: Vec<String> = Vec::new();

    for account in kept {
        match account {
            KeptAccount::Current(account) => accounts.push(account),
            KeptAccount::Legacy(account) => {
                let value_of = |secret: &str| get_secret(tx, key, &secret_key(project_id, secret));
                let (login, password) = (value_of(&account.username_secret)?, value_of(&account.password_secret)?);

                for (secret, value) in [(&account.username_secret, &login), (&account.password_secret, &password)] {
                    if value.is_some() {
                        former.insert(secret.clone());
                    }
                }

                // A password e2e would refuse is no password: the account then asks for one.
                if let Some(password) = password.filter(|password| password.chars().count() >= MIN_PASSWORD_CHARS) {
                    set_secret(tx, key, &account_key(project_id, &account.name), &password)?;
                }

                let login: String = login.unwrap_or_default().trim().chars().filter(|character| !character.is_control()).take(MAX_LOGIN_CHARS).collect();

                turned.push(account.name.clone());
                accounts.push(StoredAccount { name: account.name, login });
            }
        }
    }

    tx.execute("UPDATE e2e_settings SET accounts = ?1 WHERE project_id = ?2", (serde_json::to_string(&accounts)?, project_id))?;

    for name in &former {
        tx.execute("INSERT OR IGNORE INTO e2e_former_account_secret (project_id, name) VALUES (?1, ?2)", (project_id, name))?;
    }

    let org_id = hub_app::services::orgs::project_org(tx, project_id)?;
    let project_key: String = tx.query_row("SELECT key FROM project WHERE id = ?1", [project_id], |row| row.get(0))?;
    let before: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let target = Target { kind: "settings", id: None, label: "e2e".to_string(), project: Some(project_key) };

    audit::record(
        tx,
        &Actor::system("Tests"),
        org_id,
        AuditKind::SettingsChanged,
        target,
        json!({ "changes": { "accounts": audit::change(before, serde_json::to_value(&accounts)?) }, "reason": "accounts migrated" }),
    )?;
    tx.emit("e2e.settings", Some(project_id), None, json!({}))?;

    Ok(turned)
}

/// `migrate_accounts` for every project that still has an account of the old shape, each in a
/// write of its own; a project that fails is logged and left for its next save or claim. Answers
/// how many projects changed.
pub fn migrate_all_accounts(app: &App) -> ApiResult<usize> {
    let projects: Vec<Id> =
        app.read(|connection| query_all(connection, r#"SELECT project_id FROM e2e_settings WHERE instr(accounts, '"usernameSecret"') > 0 ORDER BY project_id"#, [], |row| row.get(0)))?;
    let mut changed = 0;

    for project_id in projects {
        match app.write(Actor::system("Tests"), |tx| migrate_accounts(app, tx, project_id)) {
            Ok(turned) if !turned.is_empty() => changed += 1,
            Ok(_) => {}
            Err(error) => tracing::warn!("could not give the test accounts of project {project_id} a login and password of their own: {}", error.message),
        }
    }

    Ok(changed)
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
    fn test_accounts_are_named_as_sessions_with_a_login_of_one_line_and_never_two_that_e2e_reads_from_the_same_variables() {
        let account = |name: &str, login: &str, password: Option<&str>| E2eAccountInput {
            name: name.into(),
            login: login.into(),
            password: password.map(str::to_string),
            previous_name: None,
        };

        let checked = checked_accounts(&[account(" admin ", " ada@example.test ", Some("correct horse")), account("team.lead_2", "lea", Some(""))]).unwrap();
        assert_eq!(
            checked[0],
            CheckedAccount { name: "admin".into(), login: "ada@example.test".into(), password: Some("correct horse".into()), previous_name: None }
        );
        // An empty password keeps the stored one.
        assert_eq!(checked[1].password, None);

        for wrong in ["", "-admin", ".admin", "two words", "admin/x", &"a".repeat(65)] {
            assert!(checked_accounts(&[account(wrong, "x", None)]).is_err(), "{wrong}");
        }

        // `svc-a` and `svc_a` are both E2E_USER_SVC_A_*.
        let twice = checked_accounts(&[account("svc-a", "a", None), account("svc_a", "b", None)]).unwrap_err();
        assert!(twice.message.contains("svc-a and svc_a"), "{}", twice.message);
        assert!(checked_accounts(&[account("admin", "two\nlines", None)]).unwrap_err().message.contains("is one line of at most 256 characters"));
        assert!(checked_accounts(&[account("admin", &"x".repeat(257), None)]).is_err());
        assert!(checked_accounts(&[account("admin", &"x".repeat(256), None)]).is_ok());
        // e2e counts a password's characters in code points, and refuses fewer than 6.
        let short = checked_accounts(&[account("admin", "a", Some("12345"))]).unwrap_err();
        assert_eq!(short.message, "The password of the test account admin needs at least 6 characters: e2e refuses a shorter one");
        assert!(checked_accounts(&[account("admin", "a", Some("zażółć"))]).is_ok());
        let many: Vec<E2eAccountInput> = (0..21).map(|at| account(&format!("a{at}"), "x", None)).collect();
        assert!(checked_accounts(&many).is_err());
        assert!(checked_accounts(&many[..20]).is_ok());
    }

    #[test]
    fn accounts_are_read_in_either_shape_and_an_entry_that_is_neither_is_left_out() {
        let text = r#"[{"name":"admin","login":"ada@example.test"},{"name":"lead","usernameSecret":"LEAD_USER","passwordSecret":"LEAD_PASSWORD"},{"nope":1},"x"]"#;
        let stored = stored_accounts(text, 1);

        assert_eq!(
            stored,
            vec![StoredAccount { name: "admin".into(), login: "ada@example.test".into() }, StoredAccount { name: "lead".into(), login: String::new() }]
        );
        assert!(matches!(kept_accounts(text, 1)[1], KeptAccount::Legacy(_)));
        assert_eq!(stored_accounts("not json", 1), Vec::<StoredAccount>::new());
        // What is stored holds the name and the login, never more.
        let account = E2eAccount { name: "admin".into(), login: "ada@example.test".into(), has_password: true };
        assert_eq!(serde_json::to_string(&to_store(&[account])).unwrap(), r#"[{"name":"admin","login":"ada@example.test"}]"#);
        assert_eq!(account_variable("team.lead-2"), "TEAM_LEAD_2");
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
    fn plain_http_is_for_the_runners_own_computer_and_an_address_ends_with_its_path() {
        for fine in [
            "http://localhost:3000",
            "http://shop.localhost/",
            "http://localhost.:3000",
            "http://127.0.0.1",
            "http://127.1.2.3:8080/shop",
            "http://[::1]:3000",
            "https://staging.example.com:8443/shop/",
            "https://10.0.0.7",
        ] {
            assert_eq!(checked_app_url(fine).unwrap().as_deref(), Some(fine));
        }

        for (refused, why) in [
            ("http://staging.example.com", "http:// only on its own computer"),
            ("http://10.0.0.7:3000", "http:// only on its own computer"),
            ("http://localhost.example.com", "http:// only on its own computer"),
            ("http://127.0.0.1.example.com", "http:// only on its own computer"),
            ("https://staging.example.com/?tenant=1", "leave out what starts with ? or #"),
            ("https://staging.example.com/#/shop", "leave out what starts with ? or #"),
        ] {
            assert!(checked_app_url(refused).unwrap_err().message.contains(why), "{refused}");
        }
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
