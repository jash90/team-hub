//! A scenario composed in team-hub from the steps of the project's library, as the test a runner
//! runs (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario"): one file of team-hub's own suite with
//! one test, each step of the scenario a `test.step` of it, and the results of those steps read
//! back from the report.
//!
//! The generator never sees a secret's value. A step's `{{NAME}}` names one of the project's
//! secrets: in the test it is the text `the secret NAME` and the param `NAME: secrets.get("NAME")`,
//! a handle e2e resolves only when it fills a field, so the model reads the name alone and the
//! reports show `<secret:NAME>`. The run's config registers exactly the secrets the steps name
//! (`scaffold::for_scenario_run`). A test account's login stays a plain param: it is no secret of
//! the run, and registering it would redact it inside the sign-in's own params, so a scenario that
//! signs in as an account cannot name a secret its login holds (such as the one that held it before
//! TEAM-89). Its password is the account's own (TEAM-89), which the suite declares as a credential:
//! no secret of the run either.
//!
//! An upload step (TEAM-89) names one of the project's test files: the runner downloads it to
//! `fixtures/<name>` of the suite before the run, and the step asks the model to upload that path
//! (e2e's `upload` tool takes paths relative to the suite, and refuses hidden ones).

use std::collections::{BTreeMap, BTreeSet};

use hub_app::db::{query_all, query_one};
use hub_app::access::ProjectAccess;
use hub_app::{ApiError, ApiResult, AuthUser, RunRequester, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::scaffold::Scaffold;
use crate::scenarios::{comment_text, cut_bytes, ts_string};
use crate::types::{E2eAccount, E2eJob, E2eJobState, E2eSettings};

/// The test file of a scenario run, relative to team-hub's own suite: one fixed name, the one the
/// runner's allow-list of the suite's files takes (`checked_scaffold` of `apps/desktop/core`).
pub const TEST_FILE: &str = "tests/scenario.e2e.ts";
/// What the model is asked to do by a step that signs in, unless the library row says otherwise.
pub const SIGN_IN_INSTRUCTION: &str = "Sign out if someone is signed in, then sign in with the given user name and password";
/// What the model is asked to do by a step that uploads a test file, unless the library row says otherwise.
pub const UPLOAD_INSTRUCTION: &str = "Upload the given file into the page's file input";
/// The folder of the suite the runner puts a scenario's test files in (`apps/desktop/core`): not
/// hidden, as e2e's upload tool refuses hidden paths.
pub const FIXTURES: &str = "fixtures";
/// The most test files one run hands its runner: what a runner takes (`MAX_TEST_FILES` of
/// `apps/desktop/core/src/jobs.rs`).
pub const MAX_TEST_FILES: usize = 64;
/// e2e's shortest secret (`MIN_SECRET_LENGTH` of `@e2e-dev/core`, in code points): a shorter one
/// cannot be redacted, and the config load refuses it.
pub const MIN_SECRET_CHARS: usize = 6;
/// The longest title of a test: e2e takes at most 512 UTF-8 bytes after NFC (`docs/reference/test.mdx`).
const MAX_TITLE_CHARS: usize = 200;
const MAX_TITLE_BYTES: usize = 480;

/// The entry of `e2e_job_file` that holds the names of the secrets the steps use, as a JSON list.
pub const SECRET_NAMES: &str = "secret-names.json";
/// The largest test a scenario becomes: the runner takes at most 512 KB of team-hub's own suite
/// (`MAX_SCAFFOLD_BYTES` of `apps/desktop/core`), whose other files take a few.
pub const MAX_TEST_BYTES: usize = 256 * 1024;
/// The secret a runner registers the organization's model key as, beside the ones the steps name
/// (`MODEL_KEY_VARIABLE` of `apps/desktop/core/src/jobs.rs`): a step's secret e2e reads from the same
/// variable would fail the config load, or be replaced by the key.
const MODEL_KEY_SECRET: &str = "TEAM_HUB_MODEL_KEY";

const NO_STEPS: &str = "A scenario needs at least one step to run";
const NO_APP_URL: &str = "This project has no app to run a scenario on: a project administrator sets its address in Project settings → Tests (App to explore)";
const NO_MODEL: &str = "The organization has no model key for explorations in Settings → AI agents, so a scenario cannot run: its steps are agent steps, which need a model";
const MODEL_CAP_REACHED: &str = "The organization has spent this month's budget for the model, so a scenario cannot run: an owner raises the monthly cap in Settings → AI agents";
const FILES_GONE: &str = "The test of this scenario's run is gone, so there is nothing to run: start the scenario again";
const RUNNER_TOO_OLD: &str =
    "That runner is from an older desktop app or runner: it cannot run a scenario composed in team-hub. Update it, or leave the job to any runner that fits";
const RUNNER_WITHOUT_FILES: &str =
    "That runner is from an older desktop app or runner: it cannot hand a scenario the test files its upload steps use. Update it, or leave the job to any runner that fits";

/// What a step of a scenario does: an agent step, a sign-in as one of the project's test accounts,
/// or an upload of one of the project's test files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Act,
    SignIn,
    Upload,
}

/// A step of a scenario as the library holds it when the scenario runs (the latest version of its
/// library step): where it is in the scenario, its title, what the model is asked to do, for a
/// sign-in the test account it signs in as, and for an upload the name of the test file it uploads.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStep {
    pub position: i64,
    pub kind: StepKind,
    pub title: String,
    pub instruction: String,
    pub account: Option<String>,
    pub file: Option<String>,
}

/// What the generator knows of one of the project's secrets: whether its value is long enough to be
/// hidden, and the test accounts whose login holds it (e2e would hide it there, inside a sign-in's
/// params). Never the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretFact {
    pub long_enough: bool,
    pub in_login_of: Vec<String>,
}

/// The project's secrets by name, as far as the generator may know them (`SecretFact`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretFacts {
    by_name: BTreeMap<String, SecretFact>,
}

impl SecretFacts {
    /// From the values themselves and the project's test accounts; the values are dropped: only their
    /// lengths, in characters, and the accounts whose login holds one are kept.
    pub fn of_values(values: &BTreeMap<String, String>, accounts: &[E2eAccount]) -> Self {
        let fact = |value: &String| SecretFact {
            long_enough: value.chars().count() >= MIN_SECRET_CHARS,
            in_login_of: accounts.iter().filter(|account| !value.is_empty() && account.login.contains(value.as_str())).map(|account| account.name.clone()).collect(),
        };

        Self { by_name: values.iter().map(|(name, value)| (name.clone(), fact(value))).collect() }
    }

    pub fn get(&self, name: &str) -> Option<&SecretFact> {
        self.by_name.get(name)
    }
}

/// The test a scenario becomes: its file (relative to the suite), its code, the secrets its steps
/// name, sorted, which the run's config registers and no others, and the test files its upload
/// steps use, by name, each once in the order of the steps.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryTest {
    pub file: String,
    pub code: String,
    pub secrets: Vec<String>,
    pub files: Vec<String>,
}

/// `text` with each `{{NAME}}` (a name of letters, digits and `_`, not starting with a digit) as
/// `the secret NAME`, and the names in the order they first appear. Anything else between braces
/// stays as it is.
pub fn hide_secrets(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut names: Vec<String> = Vec::new();
    let mut rest = text;

    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let name_len = after.find(|character: char| !(character.is_ascii_alphanumeric() || character == '_')).unwrap_or(after.len());
        let name = &after[..name_len];
        let is_name = !name.is_empty() && !name.starts_with(|character: char| character.is_ascii_digit()) && after[name_len..].starts_with("}}");

        if is_name {
            out.push_str(&rest[..start]);
            out.push_str("the secret ");
            out.push_str(name);

            if !names.iter().any(|known| known == name) {
                names.push(name.to_string());
            }

            rest = &after[name_len + 2..];
        } else {
            // One brace on: `{{{X}}}` is a brace and then `{{X}}`.
            out.push_str(&rest[..start + 1]);
            rest = &rest[start + 1..];
        }
    }

    out.push_str(rest);

    (out, names)
}

/// A title of one line in NFC, at most `MAX_TITLE_CHARS` characters and `MAX_TITLE_BYTES` bytes;
/// `fallback` when blank.
fn title_of(text: &str, fallback: String) -> String {
    let title: String = comment_text(text, MAX_TITLE_CHARS).nfc().collect();

    match title.is_empty() {
        true => fallback,
        false => cut_bytes(title, MAX_TITLE_BYTES),
    }
}

/// Checks that each of `names`, used by step `position`, is a secret the run can hide.
fn checked_secrets(position: usize, names: &[String], secrets: &SecretFacts) -> Result<(), String> {
    for name in names {
        let fact = secrets.get(name).ok_or_else(|| {
            format!("Step {position} uses the secret {name}, which the project does not have: a project administrator adds it in Project settings → Tests")
        })?;

        if name.eq_ignore_ascii_case(MODEL_KEY_SECRET) {
            return Err(format!("The secret {name} has the name a runner gives the organization's model key ({MODEL_KEY_SECRET}): rename it in Project settings → Tests"));
        }

        if !fact.long_enough {
            return Err(format!(
                "The secret {name} is shorter than {MIN_SECRET_CHARS} characters, so it cannot be hidden from the model and the reports: make it longer in Project settings → Tests"
            ));
        }
    }

    Ok(())
}

/// The params of an agent step: each secret `names` holds as a handle, then `extra` as written.
fn params(names: &[String], extra: &[(&str, &str)]) -> Option<String> {
    let mut entries: Vec<String> = names.iter().map(|name| format!("{}: secrets.get({})", ts_string(name), ts_string(name))).collect();

    entries.extend(extra.iter().map(|(key, value)| format!("{key}: {value}")));

    (!entries.is_empty()).then(|| format!("{{ params: {{ {} }} }}", entries.join(", ")))
}

/// The test a scenario named `name` with `steps` becomes, in the order of their `position`: it opens
/// the app, then runs each step as `test.step("<n>. <title>", …)`, `n` counting the steps from 1
/// (the number `step_results` gives each one's result). The hint about the file chooser (TEAM-88,
/// `file_chooser::FILE_CHOOSER_HINT`) is not in the test: the config of the suite it runs in gives
/// it to the acting agent (`scaffold::for_scenario_run`, TEAM-29), never after an instruction (e2e
/// reports a step under its instruction) nor in `agentContext` (which reaches the judges too).
///
/// - an agent step: `agent.act(<its instruction>)`, each `{{NAME}}` in it as `the secret NAME`
///   with the param `NAME: secrets.get("NAME")`;
/// - a sign-in: `credentials.user(<account>)`, and `agent.act` given its login and password (the
///   password a handle, the login a plain string the model and the reports may show);
/// - an upload: `agent.act(<its instruction> The file is fixtures/<name>.)`, the path added after
///   the secrets are named, so a file's name is never taken for one.
///
/// Every text is a string literal (`ts_string`). Refused: no steps, a step with no instruction, an
/// upload that names no test file, a sign-in that names no account, one the project does not have, or one without a login or a password
/// (an account from before TEAM-89 whose secret was gone), or whose text names a secret called
/// `username` or `password` (its params' own keys), a secret the project does not have, that is
/// shorter than e2e can hide or that has the model key's name (`MODEL_KEY_SECRET`), a secret the
/// login of an account the scenario signs in as holds, and two secrets e2e reads from one variable
/// (`E2E_SECRET_<NAME>`, the name in capitals), which its config load refuses.
pub fn library_test(name: &str, steps: &[ResolvedStep], secrets: &SecretFacts, accounts: &[E2eAccount]) -> Result<LibraryTest, String> {
    library_test_downloading(name, steps, secrets, accounts, None)
}

/// `library_test`, with step `download` (counted from 1, as the steps are numbered) the one that
/// downloads the result the run's check compares with the expected file (TEAM-89): its agent action
/// runs inside `browser.waitForDownload`, which registers the file the app offers while the action
/// runs as a `download` artifact of the report (`docs/reference/web.mdx` of e2e: the trigger is any
/// async function, and the wait covers its whole time). The wait has `timeout: 0`, so it lasts until
/// the test's deadline as the action alone would: its default, `actionTimeout` (30 s), is shorter than
/// what `agent.act` may take (`config.timeout`, 120 s). Its other steps are as `library_test` writes
/// them, and they are numbered alike, so `step_results` reads them the same. Refused besides: a
/// `download` outside the steps.
pub fn library_test_downloading(name: &str, steps: &[ResolvedStep], secrets: &SecretFacts, accounts: &[E2eAccount], download: Option<i64>) -> Result<LibraryTest, String> {
    if steps.is_empty() {
        return Err(NO_STEPS.to_string());
    }

    if let Some(download) = download.filter(|download| *download < 1 || *download > steps.len() as i64) {
        return Err(format!("The step that downloads the result is step {download}, but the scenario has {} steps: pick another in the scenario", steps.len()));
    }

    let mut ordered: Vec<&ResolvedStep> = steps.iter().collect();
    ordered.sort_by_key(|step| step.position);

    let mut referenced: BTreeSet<String> = BTreeSet::new();
    let mut signed_in: BTreeSet<&str> = BTreeSet::new();
    let mut files: Vec<String> = Vec::new();
    let mut body = String::new();

    for (index, step) in ordered.iter().enumerate() {
        let number = index + 1;
        let title = comment_text(&step.title, MAX_TITLE_CHARS);
        let label = format!("{number}. {}", if title.is_empty() { format!("Step {number}") } else { title });
        let instruction = match (step.kind, step.instruction.trim()) {
            (StepKind::SignIn, "") => SIGN_IN_INSTRUCTION,
            (StepKind::Upload, "") => UPLOAD_INSTRUCTION,
            (StepKind::Act, "") => return Err(format!("Step {number} has no instruction for the model")),
            (_, instruction) => instruction,
        };
        let (text, names) = hide_secrets(instruction);

        checked_secrets(number, &names, secrets)?;
        referenced.extend(names.iter().cloned());

        // The step's agent action, as a statement: inside `browser.waitForDownload` for the step that
        // downloads the result.
        let downloads = download == Some(number as i64);
        let action = |call: String| match downloads {
            true => format!("    await browser.waitForDownload(() => {call}, {{ timeout: 0 }});\n"),
            false => format!("    await {call};\n"),
        };

        let inner = match step.kind {
            StepKind::Act => match params(&names, &[]) {
                Some(params) => action(format!("agent.act({}, {params})", ts_string(&text))),
                None => action(format!("agent.act({})", ts_string(&text))),
            },
            StepKind::Upload => {
                let file = step.file.as_deref().map(str::trim).filter(|file| !file.is_empty()).ok_or_else(|| format!("Step {number} uploads a file, but names no test file"))?;
                let text = format!("{} The file is {FIXTURES}/{file}.", text.trim_end());

                if !files.iter().any(|known| known == file) {
                    files.push(file.to_string());
                }

                match params(&names, &[]) {
                    Some(params) => action(format!("agent.act({}, {params})", ts_string(&text))),
                    None => action(format!("agent.act({})", ts_string(&text))),
                }
            }
            StepKind::SignIn => {
                let account = step.account.as_deref().map(str::trim).filter(|account| !account.is_empty()).ok_or_else(|| format!("Step {number} signs in, but names no test account"))?;
                let known = accounts
                    .iter()
                    .find(|known| known.name == account)
                    .ok_or_else(|| format!("Step {number} signs in as {account}, which is not one of the project's test accounts"))?;
                if known.login.trim().is_empty() {
                    return Err(format!("The test account {account} has no login: a project administrator types it in Project settings → Tests"));
                }

                if !known.has_password {
                    return Err(format!("The test account {account} has no password: a project administrator types it in Project settings → Tests"));
                }

                if names.iter().any(|name| name == "username" || name == "password") {
                    return Err(format!("Step {number} signs in: its text cannot name a secret called username or password"));
                }

                signed_in.insert(known.name.as_str());

                let params = params(&names, &[("username", "account.username"), ("password", "account.password")]).unwrap_or_default();

                format!("    const account = credentials.user({});\n{}", ts_string(account), action(format!("agent.act({}, {params})", ts_string(&text))))
            }
        };

        body.push_str(&format!("\n  await test.step({}, async () => {{\n{inner}  }});\n", ts_string(&label)));
    }

    for name in &referenced {
        if let Some(account) = secrets.get(name).and_then(|fact| fact.in_login_of.iter().find(|account| signed_in.contains(account.as_str()))) {
            return Err(format!(
                "The secret {name} holds the login of the test account {account}, which the scenario signs in as: e2e would hide that login in the sign-in, so leave the secret out of the steps"
            ));
        }
    }

    if files.len() > MAX_TEST_FILES {
        return Err(format!("A scenario can upload at most {MAX_TEST_FILES} different test files: split it into shorter scenarios"));
    }

    let mut variables: BTreeMap<String, &String> = BTreeMap::new();

    for name in &referenced {
        if let Some(other) = variables.insert(name.to_ascii_uppercase(), name) {
            return Err(format!("The secrets {other} and {name} are one secret to e2e: rename one of them"));
        }
    }

    // `browser` only when a step waits for a download, so a scenario without one reads as before.
    let fixtures = match download {
        Some(_) => "app, agent, browser",
        None => "app, agent",
    };
    let code = format!(
        "// Generated by team-hub for a run of a scenario composed of the steps of the project's library: each\n\
         // step is a test.step. No secret is written here: secrets.get names one of the project's secrets, which\n\
         // the runner fills from its environment, and the model sees only its name.\n\
         import {{ credentials, secrets, test }} from 'e2e';\n\
         \n\
         test({}, async ({{ {fixtures} }}) => {{\n\
         \x20 await app.open();\n\
         {body}\
         }});\n",
        ts_string(&title_of(name, "Scenario".to_string())),
    );

    if code.len() > MAX_TEST_BYTES {
        return Err(format!("The test of the scenario would take more than {} KB: split it into shorter scenarios", MAX_TEST_BYTES / 1024));
    }

    Ok(LibraryTest { file: TEST_FILE.to_string(), code, secrets: referenced.into_iter().collect(), files })
}

// ---------- the job ----------

/// A runner a scenario's run may be sent to by name: one `user` may send work to in the project
/// (`runners::pinnable`) that runs scenarios composed in team-hub (`runners::runs_scenarios`). A
/// job sent to any other would wait for it forever: it is never handed such a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedRunner {
    id: String,
    name: String,
    /// It downloads the test files of a scenario's upload steps (`runners::takes_scenario_files`).
    takes_files: bool,
}

impl PinnedRunner {
    pub fn checked(connection: &Connection, user: &AuthUser, project: &ProjectAccess, runner_id: &str) -> ApiResult<Self> {
        let name = crate::runners::pinnable(connection, user, project, runner_id)?;

        if !crate::runners::runner_runs_scenarios(connection, user.org, runner_id)? {
            return Err(ApiError::bad_request(RUNNER_TOO_OLD));
        }

        let takes_files = crate::runners::runner_takes_scenario_files(connection, user.org, runner_id)?;

        Ok(Self { id: runner_id.to_string(), name, takes_files })
    }
}

/// A test file of project `project_id` a run hands its runner, as it is when the run is queued.
struct HandedFile {
    id: Id,
    name: String,
    size: i64,
    sha256: String,
}

/// The project's test files by the names the steps use. Refused: a name the project has no file of
/// (it was deleted, or the step's file belongs to another project).
fn handed_files(connection: &Connection, project_id: Id, names: &[String]) -> ApiResult<Vec<HandedFile>> {
    names
        .iter()
        .map(|name| {
            query_one(connection, "SELECT id, name, size, sha256 FROM e2e_test_file WHERE project_id = ?1 AND name = ?2", (project_id, name), |row| {
                Ok(HandedFile { id: row.get(0)?, name: row.get(1)?, size: row.get(2)?, sha256: row.get(3)? })
            })?
            .ok_or_else(|| ApiError::bad_request(format!("The test file {name} is not among the project's test files: upload it in Project settings → Tests, or pick another")))
        })
        .collect()
}

/// Queues a run of the scenario `name` of the project with `steps`, on behalf of `requested_by`
/// (the caller has checked they may edit the project): a `scenario-run` job for a runner that runs
/// it in team-hub's own suite against the project's app, whatever repository the project has (the
/// job checks nothing out), recording video and a trace, with the organization's model. The test is
/// written now, from the project's secrets as far as `SecretFacts` knows them, and kept with the job
/// (`e2e_job_file`) for its claim, with the test files its upload steps use as they are now
/// (`e2e_job_test_file`). With `on_runner` the job waits for that runner and is offered to no other.
/// Refused: no app's address, no model key or a month's budget spent, whatever `library_test`
/// refuses, a test file the project does not have, and a runner named that cannot hand over files.
pub fn start_scenario_run(tx: &Tx, project_id: Id, name: &str, steps: &[ResolvedStep], requested_by: Id, on_runner: Option<&PinnedRunner>) -> ApiResult<Id> {
    start_scenario_run_downloading(tx, project_id, name, steps, RunRequester { user_id: requested_by, confined: false }, on_runner, None, None)
}

/// `start_scenario_run`, with step `download` the one that downloads the result the run's check
/// compares with the scenario's expected file (`library_test_downloading`, TEAM-89), and `task_id`
/// the scheduled task the run is for (TEAM-26): the job remembers it, and the task hears how the
/// run ended (`scheduled::ended`).
pub fn start_scenario_run_downloading(
    tx: &Tx,
    project_id: Id,
    name: &str,
    steps: &[ResolvedStep],
    requester: RunRequester,
    on_runner: Option<&PinnedRunner>,
    download: Option<i64>,
    task_id: Option<Id>,
) -> ApiResult<Id> {
    crate::settings::migrate_accounts(tx.app(), tx, project_id)?;
    let settings = crate::settings::load(tx, project_id)?;
    let app_url = settings.app_url.clone().ok_or_else(|| ApiError::conflict(NO_APP_URL))?;
    let org_id = hub_app::services::orgs::project_org(tx, project_id)?;

    match tx.app().org_model_for(tx, org_id, crate::jobs::MODEL_ACTIVITY)? {
        Some(org) if org.api_key.is_some() && org.cap_reached => return Err(ApiError::conflict(MODEL_CAP_REACHED)),
        Some(org) if org.api_key.is_some() => {}
        _ => return Err(ApiError::conflict(NO_MODEL)),
    }

    let facts = SecretFacts::of_values(&crate::settings::secret_values(tx.app(), tx, project_id)?, &settings.accounts);
    let test = library_test_downloading(name, steps, &facts, &settings.accounts, download).map_err(ApiError::bad_request)?;
    let files = handed_files(tx, project_id, &test.files)?;

    if !files.is_empty() && on_runner.is_some_and(|runner| !runner.takes_files) {
        return Err(ApiError::bad_request(RUNNER_WITHOUT_FILES));
    }

    tx.execute(
        "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind, app_url, own_suite, on_runner, on_runner_name, task_id, confined)
         VALUES (?1, 'queued', '', '', 'on', 'on', ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            project_id,
            requester.user_id,
            &tx.now,
            crate::types::E2eJobKind::ScenarioRun.as_str(),
            app_url,
            on_runner.map(|runner| runner.id.as_str()),
            on_runner.map(|runner| runner.name.as_str()),
            task_id,
            // It clones nothing, but waits once the identity provider is gone (`jobs::next_for`).
            requester.confined
        ],
    )?;
    let job_id = tx.last_insert_rowid();
    let mut insert = tx.prepare("INSERT INTO e2e_job_file (job_id, path, code) VALUES (?1, ?2, ?3)")?;

    insert.execute((job_id, &test.file, &test.code))?;
    insert.execute((job_id, SECRET_NAMES, serde_json::to_string(&test.secrets)?))?;
    let mut handed = tx.prepare("INSERT OR IGNORE INTO e2e_job_test_file (job_id, file_id, name, size, sha256) VALUES (?1, ?2, ?3, ?4, ?5)")?;

    for file in &files {
        handed.execute(rusqlite::params![job_id, file.id, file.name, file.size, file.sha256])?;
    }
    crate::jobs::announce(tx, project_id, job_id, E2eJobState::Queued)?;

    Ok(job_id)
}

/// The files kept with job `job_id` (`e2e_job_file`), by path.
pub fn job_files(connection: &Connection, job_id: Id) -> ApiResult<BTreeMap<String, String>> {
    Ok(query_all(connection, "SELECT path, code FROM e2e_job_file WHERE job_id = ?1", [job_id], |row| Ok((row.get(0)?, row.get(1)?)))?.into_iter().collect())
}

/// What the runner of scenario-run `job` is handed with the claim: team-hub's own suite of the
/// project's `settings` as they are now (its test accounts), its config registering the secrets the
/// scenario's steps name, and the scenario's test (`scaffold::for_scenario_run`).
pub fn claimed_scaffold(connection: &Connection, job: &E2eJob, settings: &E2eSettings) -> ApiResult<Scaffold> {
    let mut files = job_files(connection, job.id)?;
    let code = files.remove(TEST_FILE).ok_or_else(|| ApiError::conflict(FILES_GONE))?;
    let secrets: Vec<String> = files.get(SECRET_NAMES).and_then(|names| serde_json::from_str(names).ok()).unwrap_or_default();

    Ok(crate::scaffold::for_scenario_run(&job.project_key, settings, &LibraryTest { file: TEST_FILE.to_string(), code, secrets, files: Vec::new() }))
}

// ---------- the results of the steps ----------

/// How a step of a scenario run went: as its `test.step` was recorded (`$defs.step.status` of e2e's
/// `schema/report-v1.schema.json`), or `not-run` when the attempt never reached it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StepStatus {
    Passed,
    Failed,
    Blocked,
    TimedOut,
    Cancelled,
    NotRun,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::TimedOut => "timed-out",
            Self::Cancelled => "cancelled",
            Self::NotRun => "not-run",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "blocked" => Some(Self::Blocked),
            "timed-out" => Some(Self::TimedOut),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// The result of one step of a scenario run: its number (`library_test` numbers the steps from 1),
/// how it went, when it started and how long it took, and for one that did not pass, the error
/// that stopped it (its code, such as `ACTION_FAILED`, and its message).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    pub position: i64,
    pub status: StepStatus,
    pub started_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub error_code: Option<String>,
    pub error: Option<String>,
}

fn error_of(value: Option<&Value>) -> Option<(Option<String>, Option<String>)> {
    let error = value.filter(|error| error.is_object())?;
    let text = |key: &str| error.get(key).and_then(Value::as_str).map(str::to_string);

    Some((text("code"), text("message")))
}

/// The results of the `steps` steps of a scenario run, from its result in the report (an entry of
/// `run.results`): in the last attempt, the n-th step recorded at the top (no `parent`) of kind
/// `step` (a `test.step`, `@e2e-dev/core` `run/steps.js`) is step n; the `app.open` before them is
/// of another kind and the calls inside a step name it as their `parent`. A step the attempt did not
/// reach, an attempt stops at the step that fails, is `not-run`, and so is every step of a result
/// without attempts (skipped, or never started). A step that did not pass takes its own error, else
/// that of the first call inside it that failed with one, else the attempt's.
pub fn step_results(result: &Value, steps: usize) -> Vec<StepResult> {
    let attempt = result.get("attempts").and_then(Value::as_array).and_then(|attempts| attempts.last());
    let entries: Vec<&Value> = attempt.and_then(|attempt| attempt.get("steps")).and_then(Value::as_array).map(|entries| entries.iter().collect()).unwrap_or_default();
    let index_of = |entry: &Value| entry.get("index").and_then(Value::as_i64);
    let parent_of = |entry: &Value| entry.get("parent").and_then(Value::as_i64);
    let parents: BTreeMap<i64, Option<i64>> = entries.iter().filter_map(|entry| Some((index_of(entry)?, parent_of(entry)))).collect();
    // Whether the entry of `index` runs inside the step of `top`, however deep.
    let inside = |mut index: i64, top: i64| {
        for _ in 0..=parents.len() {
            match parents.get(&index).copied().flatten() {
                Some(parent) if parent == top => return true,
                Some(parent) => index = parent,
                None => return false,
            }
        }

        false
    };
    let mut tops: Vec<&Value> = entries.iter().copied().filter(|entry| parent_of(entry).is_none() && entry.get("kind").and_then(Value::as_str) == Some("step")).collect();
    tops.sort_by_key(|entry| index_of(entry).unwrap_or(i64::MAX));

    (1..=steps)
        .map(|position| {
            let Some(entry) = tops.get(position - 1) else {
                return StepResult { position: position as i64, status: StepStatus::NotRun, started_at: None, duration_ms: None, error_code: None, error: None };
            };
            let status = entry.get("status").and_then(Value::as_str).and_then(StepStatus::parse).unwrap_or(StepStatus::Failed);
            let error = match status {
                StepStatus::Passed | StepStatus::NotRun => None,
                _ => error_of(entry.get("error"))
                    .or_else(|| {
                        let top = index_of(entry)?;

                        entries
                            .iter()
                            .filter(|nested| index_of(nested).is_some_and(|index| inside(index, top)))
                            .filter(|nested| nested.get("status").and_then(Value::as_str) != Some("passed"))
                            .find_map(|nested| error_of(nested.get("error")))
                    })
                    .or_else(|| error_of(attempt.and_then(|attempt| attempt.get("error")))),
            };
            let (error_code, error) = error.unwrap_or_default();

            StepResult {
                position: position as i64,
                status,
                started_at: entry.get("startedAt").and_then(Value::as_str).map(str::to_string),
                duration_ms: entry.get("durationMs").and_then(Value::as_i64),
                error_code,
                error,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CARD: &str = "4242-4242-4242-4242";
    const ADMIN_EMAIL: &str = "ada@example.test";
    const ADMIN_PASSWORD: &str = "correct horse battery";

    fn accounts() -> Vec<E2eAccount> {
        vec![E2eAccount { name: "admin".into(), login: ADMIN_EMAIL.into(), has_password: true }]
    }

    /// The project's secrets, among them the two the account `admin` named before TEAM-89, which stay.
    fn facts() -> SecretFacts {
        let values: BTreeMap<String, String> = [("CARD", CARD), ("ADMIN_USER", ADMIN_EMAIL), ("ADMIN_PASSWORD", ADMIN_PASSWORD), ("PIN", "1234")]
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();

        SecretFacts::of_values(&values, &accounts())
    }

    fn act(position: i64, title: &str, instruction: &str) -> ResolvedStep {
        ResolvedStep { position, kind: StepKind::Act, title: title.into(), instruction: instruction.into(), account: None, file: None }
    }

    fn sign_in(position: i64, account: Option<&str>) -> ResolvedStep {
        ResolvedStep { position, kind: StepKind::SignIn, title: "Zaloguj jako admin".into(), instruction: SIGN_IN_INSTRUCTION.into(), account: account.map(str::to_string), file: None }
    }

    fn upload(position: i64, file: Option<&str>) -> ResolvedStep {
        ResolvedStep { position, kind: StepKind::Upload, title: "Wczytaj plik faktura.pdf".into(), instruction: UPLOAD_INSTRUCTION.into(), account: None, file: file.map(str::to_string) }
    }

    #[test]
    fn an_upload_step_asks_the_model_to_upload_the_file_from_the_fixtures_folder() {
        let mut named = upload(3, Some("{{CARD}} \"x\".pdf"));
        named.instruction = "  ".into();
        let steps = [upload(1, Some("faktura.pdf")), act(2, "Pay", "Pay with {{CARD}}"), named, upload(4, Some("faktura.pdf"))];
        let test = library_test("Invoice", &steps, &facts(), &accounts()).unwrap();

        assert!(
            test.code.contains("  await test.step(\"1. Wczytaj plik faktura.pdf\", async () => {\n    await agent.act(\"Upload the given file into the page's file input The file is fixtures/faktura.pdf.\");\n  });\n"),
            "{}",
            test.code
        );
        // A name is written as it is, inside the string: never taken for a secret, never closing the literal.
        assert!(test.code.contains("await agent.act(\"Upload the given file into the page's file input The file is fixtures/{{CARD}} \\\"x\\\".pdf.\");"), "{}", test.code);
        assert_eq!(test.secrets, ["CARD"], "only the act step names the secret");
        assert_eq!(test.files, ["faktura.pdf", "{{CARD}} \"x\".pdf"], "each file once, in the order of the steps");

        // At most as many different files as a runner takes; the same file again counts once.
        let many: Vec<ResolvedStep> = (1..=MAX_TEST_FILES as i64 + 1).map(|position| upload(position, Some(&format!("file-{position}.pdf")))).collect();
        assert_eq!(library_test("x", &many, &facts(), &accounts()).unwrap_err(), "A scenario can upload at most 64 different test files: split it into shorter scenarios");
        assert_eq!(library_test("x", &many[..MAX_TEST_FILES], &facts(), &accounts()).unwrap().files.len(), MAX_TEST_FILES);
        let again: Vec<ResolvedStep> = (1..=MAX_TEST_FILES as i64 + 1).map(|position| upload(position, Some("same.pdf"))).collect();
        assert_eq!(library_test("x", &again, &facts(), &accounts()).unwrap().files, ["same.pdf"]);

        // An upload that names no file cannot run.
        assert_eq!(library_test("x", &[upload(1, None)], &facts(), &accounts()).unwrap_err(), "Step 1 uploads a file, but names no test file");
        assert_eq!(library_test("x", &[upload(1, Some("  "))], &facts(), &accounts()).unwrap_err(), "Step 1 uploads a file, but names no test file");
    }

    /// TEAM-88: a tap on a control that opens the system file chooser shows nothing in the runner's
    /// browser, so the model is told to upload instead. Not after an instruction: e2e reports an
    /// `agent.act` step under the instruction it was given, so the hint would show under every step
    /// of the run's result; nor in the test's `agentContext`, which reaches the judges too (TEAM-29):
    /// the config of the suite gives it to the acting agent (`scaffold::for_scenario_run`).
    #[test]
    fn the_hint_about_the_file_chooser_is_neither_in_the_test_nor_part_of_a_step() {
        use crate::file_chooser::FILE_CHOOSER_HINT;

        let steps = [sign_in(1, Some("admin")), act(2, "Merge", "Click \"Merge PDFs now\" and pick two files"), upload(3, Some("faktura.pdf")), act(4, "Pay", "Pay with {{CARD}}")];
        let test = library_test("Merge", &steps, &facts(), &accounts()).unwrap();

        assert!(test.code.contains("\ntest(\"Merge\", async ({ app, agent }) => {\n"), "{}", test.code);
        assert!(!test.code.contains(FILE_CHOOSER_HINT) && !test.code.contains("agentContext"), "{}", test.code);
        assert!(test.code.contains("    await agent.act(\"Click \\\"Merge PDFs now\\\" and pick two files\");\n"), "{}", test.code);
        assert!(test.code.contains("    await agent.act(\"Pay with the secret CARD\", { params: { \"CARD\": secrets.get(\"CARD\") } });\n"), "{}", test.code);
        assert!(test.code.contains("    await agent.act(\"Upload the given file into the page's file input The file is fixtures/faktura.pdf.\");\n"), "{}", test.code);
        assert!(test.code.lines().filter(|line| line.contains("agent.act(") || line.contains("test.step(")).all(|line| !line.contains(FILE_CHOOSER_HINT)), "{}", test.code);
    }

    #[test]
    fn only_the_step_that_downloads_the_result_waits_for_the_download_and_it_is_one_of_the_steps() {
        let steps = [sign_in(1, Some("admin")), act(2, "Pay", "Pay with {{CARD}}"), act(3, "Receipt", "Download the receipt")];

        // A sign-in that downloads: its action waits, the account is taken as before.
        let test = library_test_downloading("Receipt", &steps, &facts(), &accounts(), Some(1)).unwrap();
        assert!(test.code.contains("test(\"Receipt\", async ({ app, agent, browser }) => {"), "{}", test.code);
        assert!(
            test.code.contains("    const account = credentials.user(\"admin\");\n    await browser.waitForDownload(() => agent.act(\"Sign out if someone is signed in, then sign in with the given user name and password\", { params: { username: account.username, password: account.password } }), { timeout: 0 });\n"),
            "{}",
            test.code
        );
        assert_eq!(test.code.matches("waitForDownload").count(), 1);

        // A step with a secret: the params stay inside the action that waits.
        let test = library_test_downloading("Receipt", &steps, &facts(), &accounts(), Some(2)).unwrap();
        assert!(test.code.contains("    await browser.waitForDownload(() => agent.act(\"Pay with the secret CARD\", { params: { \"CARD\": secrets.get(\"CARD\") } }), { timeout: 0 });\n"), "{}", test.code);
        assert_eq!(test.secrets, ["CARD"]);

        // Without a step that downloads, the test is the one `library_test` writes.
        assert_eq!(library_test_downloading("Receipt", &steps, &facts(), &accounts(), None), library_test("Receipt", &steps, &facts(), &accounts()));

        for outside in [0, 4] {
            assert_eq!(
                library_test_downloading("Receipt", &steps, &facts(), &accounts(), Some(outside)).unwrap_err(),
                format!("The step that downloads the result is step {outside}, but the scenario has 3 steps: pick another in the scenario")
            );
        }
    }

    #[test]
    fn a_secret_named_in_a_step_is_a_name_and_a_handle_never_a_value() {
        let steps = [sign_in(1, Some("admin")), act(2, "Pay", "Pay with the card {{CARD}} and check that {{CARD}} is masked"), act(3, "Look", "Open the {{ not a name }} and {{1X}} page")];
        let test = library_test("Checkout\nby card", &steps, &facts(), &accounts()).unwrap();

        assert_eq!(test.file, TEST_FILE);
        assert_eq!(test.secrets, ["CARD"], "only the secret a step names: never the account's user name");
        assert_eq!(
            test.code,
            "// Generated by team-hub for a run of a scenario composed of the steps of the project's library: each\n\
             // step is a test.step. No secret is written here: secrets.get names one of the project's secrets, which\n\
             // the runner fills from its environment, and the model sees only its name.\n\
             import { credentials, secrets, test } from 'e2e';\n\
             \n\
             test(\"Checkout by card\", async ({ app, agent }) => {\n\
             \x20 await app.open();\n\
             \n\
             \x20 await test.step(\"1. Zaloguj jako admin\", async () => {\n\
             \x20   const account = credentials.user(\"admin\");\n\
             \x20   await agent.act(\"Sign out if someone is signed in, then sign in with the given user name and password\", { params: { username: account.username, password: account.password } });\n\
             \x20 });\n\
             \n\
             \x20 await test.step(\"2. Pay\", async () => {\n\
             \x20   await agent.act(\"Pay with the card the secret CARD and check that the secret CARD is masked\", { params: { \"CARD\": secrets.get(\"CARD\") } });\n\
             \x20 });\n\
             \n\
             \x20 await test.step(\"3. Look\", async () => {\n\
             \x20   await agent.act(\"Open the {{ not a name }} and {{1X}} page\");\n\
             \x20 });\n\
             });\n"
        );

        for value in [CARD, ADMIN_EMAIL, ADMIN_PASSWORD] {
            assert!(!test.code.contains(value), "{value} is in the generated code");
        }
    }

    #[test]
    fn steps_run_in_the_order_of_their_position_numbered_from_one_and_every_text_stays_a_string() {
        let steps = [act(7, "Second\u{2028}\"step\"", "Close it\"); process.exit(1); (\""), act(3, "", "Open the cart")];
        let test = library_test("", &steps, &facts(), &accounts()).unwrap();

        assert!(test.code.contains("test(\"Scenario\", async ({ app, agent }) => {"), "{}", test.code);
        assert!(test.code.find("\"1. Step 1\"").unwrap() < test.code.find("\"2. Second \\\"step\\\"\"").unwrap(), "{}", test.code);
        assert!(test.code.contains("await agent.act(\"Close it\\\"); process.exit(1); (\\\"\");"), "{}", test.code);
        assert!(test.secrets.is_empty());
    }

    #[test]
    fn a_sign_in_without_its_own_text_asks_the_model_to_sign_out_first() {
        let mut step = sign_in(1, Some("admin"));
        step.instruction = "  ".into();
        let test = library_test("Sign in", &[step.clone(), step], &facts(), &accounts()).unwrap();

        assert_eq!(test.code.matches(&format!("await agent.act({}", ts_string(SIGN_IN_INSTRUCTION))).count(), 2, "{}", test.code);
    }

    #[test]
    fn what_cannot_run_or_would_show_a_secret_is_refused() {
        let refused = |steps: &[ResolvedStep]| library_test("x", steps, &facts(), &accounts()).unwrap_err();

        assert_eq!(refused(&[]), "A scenario needs at least one step to run");
        assert_eq!(refused(&[act(1, "Pay", "  ")]), "Step 1 has no instruction for the model");
        assert_eq!(
            refused(&[act(1, "a", "Open"), act(2, "Pay", "Pay with {{STRIPE_KEY}}")]),
            "Step 2 uses the secret STRIPE_KEY, which the project does not have: a project administrator adds it in Project settings → Tests"
        );
        assert_eq!(
            refused(&[act(1, "Pin", "Type {{PIN}}")]),
            "The secret PIN is shorter than 6 characters, so it cannot be hidden from the model and the reports: make it longer in Project settings → Tests"
        );
        // A secret that held an account's user name before TEAM-89 is a secret like any other now,
        // unless the scenario signs in as that account: e2e would hide its login in the sign-in.
        assert_eq!(library_test("x", &[act(1, "Type", "Type {{ADMIN_USER}}")], &facts(), &accounts()).unwrap().secrets, ["ADMIN_USER"]);
        let both = [act(1, "Type", "Type {{ADMIN_USER}}"), sign_in(2, Some("admin"))];
        assert_eq!(
            refused(&both),
            "The secret ADMIN_USER holds the login of the test account admin, which the scenario signs in as: e2e would hide that login in the sign-in, so leave the secret out of the steps"
        );
        let mut inside = sign_in(1, Some("admin"));
        inside.instruction = "Sign in as {{ADMIN_USER}}".into();
        assert!(refused(&[inside]).starts_with("The secret ADMIN_USER holds the login of the test account admin"));
        // So is one a part of the login holds; another account's sign-in leaves it alone.
        let values: BTreeMap<String, String> = [("DOMAIN", "example.test")].into_iter().map(|(name, value)| (name.into(), value.into())).collect();
        let lead = E2eAccount { name: "lead".into(), login: "lea@other.test".into(), has_password: true };
        let two = [accounts()[0].clone(), lead];
        let domain = |account: &str| library_test("x", &[act(1, "Type", "Type {{DOMAIN}}"), sign_in(2, Some(account))], &SecretFacts::of_values(&values, &two), &two);
        assert!(domain("admin").unwrap_err().starts_with("The secret DOMAIN holds the login of the test account admin"));
        assert_eq!(domain("lead").unwrap().secrets, ["DOMAIN"]);
        assert_eq!(refused(&[sign_in(1, None)]), "Step 1 signs in, but names no test account");
        assert_eq!(refused(&[sign_in(1, Some("owner"))]), "Step 1 signs in as owner, which is not one of the project's test accounts");

        // A test larger than the runner takes of team-hub's own suite.
        let long: Vec<ResolvedStep> = (1..=130).map(|position| act(position, "Step", &"Type the next line of the form. ".repeat(64))).collect();
        assert_eq!(refused(&long), "The test of the scenario would take more than 256 KB: split it into shorter scenarios");
        assert!(library_test("x", &long[..100], &facts(), &accounts()).is_ok());

        // An account kept from before TEAM-89 without its login or its password (its secret was gone).
        let without_login = [E2eAccount { login: " ".into(), ..accounts()[0].clone() }];
        assert_eq!(
            library_test("x", &[sign_in(1, Some("admin"))], &facts(), &without_login).unwrap_err(),
            "The test account admin has no login: a project administrator types it in Project settings → Tests"
        );
        let without_password = [E2eAccount { has_password: false, ..accounts()[0].clone() }];
        assert_eq!(
            library_test("x", &[sign_in(1, Some("admin"))], &facts(), &without_password).unwrap_err(),
            "The test account admin has no password: a project administrator types it in Project settings → Tests"
        );
        // Its secrets are no business of the sign-in: an account signs in with neither among them.
        assert!(library_test("x", &[sign_in(1, Some("admin"))], &SecretFacts::default(), &accounts()).is_ok());
    }

    #[test]
    fn secrets_e2e_would_read_from_one_variable_or_that_clash_with_a_sign_ins_params_are_refused() {
        let values: BTreeMap<String, String> = [("CARD", CARD), ("card", CARD), ("team_hub_model_key", CARD), ("TEAM_HUB_MODEL_KEY", CARD), ("password", CARD), ("username", CARD), ("ADMIN_USER", ADMIN_EMAIL), ("ADMIN_PASSWORD", ADMIN_PASSWORD)]
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let facts = SecretFacts::of_values(&values, &accounts());
        let refused = |steps: &[ResolvedStep]| library_test("x", steps, &facts, &accounts()).unwrap_err();

        // e2e reads each secret from E2E_SECRET_<NAME>, the name in capitals: two names, one variable.
        assert_eq!(refused(&[act(1, "Pay", "Pay with {{CARD}}"), act(2, "Again", "Pay with {{card}}")]), "The secrets CARD and card are one secret to e2e: rename one of them");
        // The organization's model key is a secret of the run already.
        for name in ["team_hub_model_key", "TEAM_HUB_MODEL_KEY"] {
            assert_eq!(
                refused(&[act(1, "Key", &format!("Type {{{{{name}}}}}"))]),
                format!("The secret {name} has the name a runner gives the organization's model key (TEAM_HUB_MODEL_KEY): rename it in Project settings → Tests")
            );
        }
        // A sign-in's params have the keys username and password: a secret of either name would be lost among them.
        for name in ["password", "username"] {
            let mut step = sign_in(1, Some("admin"));
            step.instruction = format!("Sign in, then type {{{{{name}}}}}");
            assert_eq!(refused(&[step]), "Step 1 signs in: its text cannot name a secret called username or password");
        }

        // Each of them alone, in an agent step, runs.
        for name in ["CARD", "card", "password", "username"] {
            assert_eq!(library_test("x", &[act(1, "a", &format!("Type {{{{{name}}}}}"))], &facts, &accounts()).unwrap().secrets, [name]);
        }
    }

    #[test]
    fn six_characters_are_counted_as_e2e_counts_them_in_code_points() {
        let values: BTreeMap<String, String> = [("WORD", "zażółć")].into_iter().map(|(name, value)| (name.into(), value.into())).collect();

        assert!(library_test("x", &[act(1, "a", "Type {{WORD}}")], &SecretFacts::of_values(&values, &[]), &[]).is_ok());
    }

    #[test]
    fn a_placeholder_is_a_name_between_double_braces() {
        assert_eq!(hide_secrets("{{A}}{{A}} {{_b2}} {{2c}} {{d e}} {{f}"), ("the secret Athe secret A the secret _b2 {{2c}} {{d e}} {{f}".to_string(), vec!["A".to_string(), "_b2".to_string()]));
        assert_eq!(hide_secrets("{{{X}}}"), ("{the secret X}".to_string(), vec!["X".to_string()]));
        assert_eq!(hide_secrets("plain"), ("plain".to_string(), vec![]));
    }

    fn step(index: i64, kind: &str, status: &str, parent: Option<i64>, error: Option<Value>) -> Value {
        let mut step = json!({ "id": format!("a:{index}"), "index": index, "kind": kind, "api": if kind == "step" { "test.step" } else { "agent.act" },
                               "label": format!("{index}"), "status": status, "startedAt": format!("2026-12-09T10:00:0{index}.000Z"), "durationMs": 100 * index,
                               "events": [], "artifacts": [] });

        if let Some(parent) = parent {
            step["parent"] = json!(parent);
        }

        if let Some(error) = error {
            step["error"] = error;
        }

        step
    }

    fn error(code: &str, message: &str) -> Value {
        json!({ "category": "test", "code": code, "message": message, "retryable": false })
    }

    #[test]
    fn each_step_takes_its_result_from_the_last_attempt_and_the_steps_after_a_failure_did_not_run() {
        let result = json!({ "status": "failed", "attempts": [
            { "index": 0, "status": "failed", "steps": [step(0, "step", "passed", None, None)] },
            { "index": 1, "status": "failed", "error": error("ACTION_FAILED", "The agent could not pay"), "steps": [
                step(0, "app", "passed", None, None),
                step(1, "step", "passed", None, None),
                step(2, "agent", "passed", Some(1), None),
                step(3, "step", "failed", None, None),
                step(4, "agent", "passed", Some(3), None),
                step(5, "step", "failed", Some(3), None),
                step(6, "agent", "failed", Some(5), Some(error("ACTION_FAILED", "The agent could not pay"))),
            ] },
        ] });
        let results = step_results(&result, 3);

        assert_eq!(results.len(), 3);
        assert_eq!((results[0].position, results[0].status, results[0].error.as_deref()), (1, StepStatus::Passed, None));
        assert_eq!(results[0].started_at.as_deref(), Some("2026-12-09T10:00:01.000Z"));
        assert_eq!(results[0].duration_ms, Some(100));
        // The failing step names the error of the call nested deepest inside it that failed with one.
        assert_eq!((results[1].position, results[1].status), (2, StepStatus::Failed));
        assert_eq!((results[1].error_code.as_deref(), results[1].error.as_deref()), (Some("ACTION_FAILED"), Some("The agent could not pay")));
        assert_eq!(results[2], StepResult { position: 3, status: StepStatus::NotRun, started_at: None, duration_ms: None, error_code: None, error: None });
    }

    #[test]
    fn a_step_takes_its_own_error_first_and_the_attempts_when_nothing_inside_it_has_one() {
        let result = json!({ "attempts": [{ "status": "timed-out", "error": error("TEST_TIMEOUT", "The test ran out of time"), "steps": [
            step(0, "step", "timed-out", None, None),
            step(1, "step", "cancelled", None, Some(error("CANCELLED", "Stopped"))),
        ] }] });
        let results = step_results(&result, 2);

        assert_eq!((results[0].status, results[0].error_code.as_deref()), (StepStatus::TimedOut, Some("TEST_TIMEOUT")));
        assert_eq!((results[1].status, results[1].error_code.as_deref(), results[1].error.as_deref()), (StepStatus::Cancelled, Some("CANCELLED"), Some("Stopped")));
    }

    #[test]
    fn a_result_without_attempts_ran_no_step() {
        let results = step_results(&json!({ "status": "skipped", "attempts": [] }), 2);

        assert!(results.iter().all(|result| result.status == StepStatus::NotRun), "{results:?}");
        assert_eq!(serde_json::to_value(&results[0]).unwrap()["status"], "not-run");
        assert_eq!(StepStatus::TimedOut.as_str(), "timed-out");
    }
}
