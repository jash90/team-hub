//! Scenarios composed of the steps of a project's library (TEAM-84, `docs/e2e-jobs.md` → "Running a
//! scenario"): a name, a description and steps in order, each a step of the library in its latest
//! version (the login step with the test account it signs in as, the upload step with the test file
//! it uploads, TEAM-89), and optionally an expected result: one of the project's test files, which
//! the file the app offers for download in the step that downloads the result (the last step unless
//! another is picked) is compared with (`result_check`, TEAM-89). A scenario is run on a runner in
//! team-hub's own suite (`library_test::start_scenario_run`), never sent to the repository; each run
//! keeps a copy of its steps as they were when it started, and the result of each once the report
//! arrives.
//!
//! Reading takes reading the project; writing and running take editing it. A scenario of a project
//! the person does not see is not found.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use hub_app::access::{project_access, project_access_by_id, ProjectAccess};
use hub_app::db::{query_all, query_one};
use hub_app::{ApiError, ApiResult, App, AuthUser, RunRequester, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::library::{Secrets, ValueIn};
use crate::library_test::{library_test_downloading, start_scenario_run_downloading, step_results, PinnedRunner, ResolvedStep, SecretFacts, StepKind, TEST_FILE};
use crate::settings;
use crate::types::{
    E2eJobState, E2eLibraryRunStep, E2eLibraryRunStepStatus, E2eLibraryScenario, E2eLibraryScenarioCode, E2eLibraryScenarioInput, E2eLibraryScenarioLastRun, E2eLibraryScenarioRun,
    E2eLibraryScenarioRunInput, E2eLibraryScenarioStarted, E2eLibraryScenarioStep, E2eLibraryScenarios, E2eLibraryStepKind, E2eTestFileChoice,
};

type Reply<T> = ApiResult<Json<T>>;

/// The most scenarios a project's library holds.
pub const MAX_SCENARIOS: i64 = 500;
/// The most steps a scenario has: its test stays well within what a runner takes (`library_test::MAX_TEST_BYTES`).
pub const MAX_STEPS: usize = 200;
pub const MAX_NAME_CHARS: usize = 200;
pub const MAX_DESCRIPTION_CHARS: usize = 2000;
/// The runs of a scenario its history shows, newest first.
pub const RUNS_SHOWN: i64 = 50;
/// What the title of the login step names the account it signs in as by: in a scenario, and in the
/// test and the copy of a run, the account's name stands in its place.
pub const ACCOUNT_PLACEHOLDER: &str = "{konto}";
/// What the title of the upload step names the test file it uploads by: in a scenario, and in the
/// test and the copy of a run, the file's name stands in its place.
pub const FILE_PLACEHOLDER: &str = "{plik}";

const NO_NAME: &str = "A scenario needs a name";
const NAME_ONE_LINE: &str = "The name of a scenario is one line of plain text";
const DESCRIPTION_PLAIN: &str = "The description of a scenario is plain text";
const EXPECTED_NOT_A_TEST_FILE: &str = "The expected file of a scenario is one of the project's test files: pick one of them, or none";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/library/scenarios", get(list).post(create))
        .route("/library/scenarios/{id}", get(read).put(update).delete(remove))
        .route("/library/scenarios/{id}/code", get(code))
        .route("/library/scenarios/{id}/runs", get(runs).post(start))
}

// ---------- the rows ----------

struct ScenarioRow {
    id: Id,
    project_id: Id,
    name: String,
}

fn scenario_row(connection: &Connection, id: Id) -> ApiResult<Option<ScenarioRow>> {
    query_one(connection, "SELECT id, project_id, name FROM e2e_library_scenario WHERE id = ?1", [id], |row| {
        Ok(ScenarioRow { id: row.get(0)?, project_id: row.get(1)?, name: row.get(2)? })
    })
}

/// A scenario for `user`: one of a project they do not see is not found, and to change or run one
/// (`edit`) they have to be able to edit its project.
fn scenario_for(connection: &Connection, user: &AuthUser, id: Id, edit: bool) -> ApiResult<(ScenarioRow, ProjectAccess)> {
    let scenario = scenario_row(connection, id)?.ok_or_else(|| ApiError::not_found("Scenario"))?;
    let access = project_access_by_id(connection, user, scenario.project_id).map_err(|_| ApiError::not_found("Scenario"))?;

    if edit {
        access.require_edit()?;
    }

    Ok((scenario, access))
}

/// The title of a scenario's step: the login step's names its account in place of `{konto}`, the
/// upload step's its test file in place of `{plik}`.
pub fn step_title(title: &str, account: Option<&str>, file: Option<&str>) -> String {
    let title = match account {
        Some(account) if !account.is_empty() => title.replace(ACCOUNT_PLACEHOLDER, account),
        _ => title.to_string(),
    };

    match file {
        Some(file) if !file.is_empty() => title.replace(FILE_PLACEHOLDER, file),
        _ => title,
    }
}

/// The steps of a scenario in order, each its library step as it is now.
fn steps_of(connection: &Connection, scenario_id: Id) -> ApiResult<Vec<E2eLibraryScenarioStep>> {
    query_all(
        connection,
        "SELECT ss.position, s.id, s.kind, s.title, s.instruction, s.version, ss.account, ss.test_file_id, f.name
         FROM e2e_library_scenario_step ss JOIN e2e_library_step s ON s.id = ss.step_id LEFT JOIN e2e_test_file f ON f.id = ss.test_file_id
         WHERE ss.scenario_id = ?1 ORDER BY ss.position",
        [scenario_id],
        |row| {
            let kind: String = row.get(2)?;

            Ok(E2eLibraryScenarioStep {
                position: row.get(0)?,
                step_id: row.get(1)?,
                kind: E2eLibraryStepKind::parse(&kind).unwrap_or(E2eLibraryStepKind::Act),
                title: row.get(3)?,
                instruction: row.get(4)?,
                version: row.get(5)?,
                account: row.get(6)?,
                test_file_id: row.get(7)?,
                test_file: row.get(8)?,
            })
        },
    )
}

fn last_run(connection: &Connection, scenario_id: Id) -> ApiResult<Option<E2eLibraryScenarioLastRun>> {
    query_one(
        connection,
        "SELECT j.id, j.state, j.created_at FROM e2e_library_scenario_run sr JOIN e2e_job j ON j.id = sr.job_id WHERE sr.scenario_id = ?1 ORDER BY j.id DESC LIMIT 1",
        [scenario_id],
        |row| {
            let state: String = row.get(1)?;

            Ok(E2eLibraryScenarioLastRun { job_id: row.get(0)?, state: E2eJobState::parse(&state).unwrap_or(E2eJobState::Failed), created_at: row.get(2)? })
        },
    )
}

fn scenario_of(connection: &Connection, id: Id) -> ApiResult<E2eLibraryScenario> {
    let mut scenario = query_one(
        connection,
        "SELECT c.id, c.name, c.description, c.created_at, c.updated_at, u.name, c.expected_file_id, f.name, c.download_position
         FROM e2e_library_scenario c LEFT JOIN user u ON u.id = c.updated_by LEFT JOIN e2e_test_file f ON f.id = c.expected_file_id WHERE c.id = ?1",
        [id],
        |row| {
            Ok(E2eLibraryScenario {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                steps: Vec::new(),
                created_at: row.get(3)?,
                updated_at: row.get(4)?,
                updated_by: row.get(5)?,
                last_run: None,
                expected_file_id: row.get(6)?,
                expected_file: row.get(7)?,
                download_position: row.get(8)?,
            })
        },
    )?
    .ok_or_else(|| ApiError::not_found("Scenario"))?;
    scenario.steps = steps_of(connection, id)?;
    scenario.last_run = last_run(connection, id)?;

    Ok(scenario)
}

/// Open pages of the project's library and scenarios hear that a scenario changed.
pub(crate) fn announce(tx: &Tx, project_id: Id, scenario_id: Id) -> ApiResult<()> {
    tx.emit("e2e.library", Some(project_id), None, json!({ "scenarioIds": [scenario_id] }))
}

// ---------- what a scenario may be ----------

/// Plain text: no control characters, but for line breaks where `lines` allows them.
fn is_plain(text: &str, lines: bool) -> bool {
    text.chars().all(|character| !character.is_control() || (lines && matches!(character, '\n' | '\t')))
}

/// Refuses a name or description that holds the value of one of the project's secrets or the
/// password of one of its test accounts (`library::Secrets`, as a step's text is read): they are
/// shown to everyone who sees the project, and the name goes into the scenario's test. A step's
/// value is replaced with the secret's name, `{{NAME}}`; a scenario's name and description are no
/// text a secret is typed in from, so the person writes them without it. The answer names the
/// secret or the account, never the value.
fn refuse_values(name: &str, description: &str, secrets: &Secrets) -> ApiResult<()> {
    match secrets.values_in(name).into_iter().next() {
        Some(ValueIn::Secret(secret)) => return Err(ApiError::bad_request(format!("The name of a scenario cannot hold the value of the secret {secret}: write the name without it"))),
        Some(ValueIn::Password(account)) => {
            return Err(ApiError::bad_request(format!("The name of a scenario cannot hold the password of the test account {account}: write the name without it")));
        }
        None => {}
    }

    match secrets.values_in(description).into_iter().next() {
        Some(ValueIn::Secret(secret)) => Err(ApiError::bad_request(format!("The description of a scenario cannot hold the value of the secret {secret}: write the description without it"))),
        Some(ValueIn::Password(account)) => {
            Err(ApiError::bad_request(format!("The description of a scenario cannot hold the password of the test account {account}: write the description without it")))
        }
        None => Ok(()),
    }
}

/// A step of a scenario as it is saved: its library step, the account of a login step, the test file of an upload step.
type SavedStep = (Id, Option<String>, Option<Id>);

/// A scenario as it is saved: its name, description and steps, its expected file and the step that
/// downloads the result.
struct Saved {
    name: String,
    description: String,
    steps: Vec<SavedStep>,
    expected_file_id: Option<Id>,
    download_position: Option<i64>,
}

/// The name, description and steps of a scenario of project `project_id` as they are saved: a name
/// of one line, each step one of the project's library, a login step with one of the project's
/// test accounts, an upload step with one of its test files, and any other step with neither; an
/// expected file that is one of the project's test files, and the step that downloads the result one
/// of the steps (it counts only with an expected file, and is dropped without one).
fn checked(connection: &Connection, project_id: Id, input: &E2eLibraryScenarioInput, secrets: &Secrets) -> ApiResult<Saved> {
    let name = input.name.trim().to_string();
    let description = input.description.as_deref().unwrap_or("").trim().to_string();

    if name.is_empty() {
        return Err(ApiError::bad_request(NO_NAME));
    }

    if !is_plain(&name, false) {
        return Err(ApiError::bad_request(NAME_ONE_LINE));
    }

    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ApiError::bad_request(format!("The name of a scenario can be at most {MAX_NAME_CHARS} characters")));
    }

    if !is_plain(&description, true) {
        return Err(ApiError::bad_request(DESCRIPTION_PLAIN));
    }

    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(ApiError::bad_request(format!("The description of a scenario can be at most {MAX_DESCRIPTION_CHARS} characters")));
    }

    refuse_values(&name, &description, secrets)?;

    if input.steps.len() > MAX_STEPS {
        return Err(ApiError::bad_request(format!("A scenario has at most {MAX_STEPS} steps")));
    }

    let kinds: HashMap<Id, String> = query_all(connection, "SELECT id, kind FROM e2e_library_step WHERE project_id = ?1", [project_id], |row| Ok((row.get(0)?, row.get(1)?)))?.into_iter().collect();
    let accounts = settings::load(connection, project_id)?.accounts;
    let files: Vec<Id> = query_all(connection, "SELECT id FROM e2e_test_file WHERE project_id = ?1", [project_id], |row| row.get(0))?;
    let mut steps = Vec::with_capacity(input.steps.len());

    for (index, step) in input.steps.iter().enumerate() {
        let position = index + 1;
        let kind = kinds.get(&step.step_id).and_then(|kind| E2eLibraryStepKind::parse(kind)).ok_or_else(|| ApiError::bad_request(format!("Step {position} is not in the library of this project")))?;
        let account = step.account.as_deref().map(str::trim).filter(|account| !account.is_empty());

        let account = match (kind, account) {
            (E2eLibraryStepKind::SignIn, None) => return Err(ApiError::bad_request(format!("Step {position} signs in: pick the test account it signs in as"))),
            (E2eLibraryStepKind::SignIn, Some(account)) if !accounts.iter().any(|known| known.name == account) => {
                return Err(ApiError::bad_request(format!("Step {position} signs in as {account}, which is not one of the project's test accounts")));
            }
            (E2eLibraryStepKind::SignIn, Some(account)) => Some(account.to_string()),
            (E2eLibraryStepKind::Act | E2eLibraryStepKind::Upload, Some(_)) => {
                return Err(ApiError::bad_request(format!("Step {position} takes no test account: only the login step signs in as one")));
            }
            (E2eLibraryStepKind::Act | E2eLibraryStepKind::Upload, None) => None,
        };

        let file = match (kind, step.test_file_id) {
            (E2eLibraryStepKind::Upload, None) => return Err(ApiError::bad_request(format!("Step {position} uploads a file: pick the test file it uploads"))),
            (E2eLibraryStepKind::Upload, Some(file)) if !files.contains(&file) => {
                return Err(ApiError::bad_request(format!("Step {position} uploads a file that is not one of the project's test files")));
            }
            (E2eLibraryStepKind::Upload, Some(file)) => Some(file),
            (E2eLibraryStepKind::Act | E2eLibraryStepKind::SignIn, Some(_)) => {
                return Err(ApiError::bad_request(format!("Step {position} takes no test file: only the upload step uploads one")));
            }
            (E2eLibraryStepKind::Act | E2eLibraryStepKind::SignIn, None) => None,
        };

        steps.push((step.step_id, account, file));
    }

    if input.expected_file_id.is_some_and(|expected| !files.contains(&expected)) {
        return Err(ApiError::bad_request(EXPECTED_NOT_A_TEST_FILE));
    }

    let download_position = input.download_position.filter(|_| input.expected_file_id.is_some());

    if let Some(position) = download_position.filter(|position| *position < 1 || *position > steps.len() as i64) {
        return Err(ApiError::bad_request(format!(
            "The step that downloads the result is step {position}, but the scenario has {} steps: pick one of them, or leave it to the last step",
            steps.len()
        )));
    }

    Ok(Saved { name, description, steps, expected_file_id: input.expected_file_id, download_position })
}

/// The steps of a scenario, written again: positions 1..n in the order given.
fn write_steps(tx: &Tx, scenario_id: Id, steps: &[SavedStep]) -> ApiResult<()> {
    tx.execute("DELETE FROM e2e_library_scenario_step WHERE scenario_id = ?1", [scenario_id])?;
    let mut insert = tx.prepare("INSERT INTO e2e_library_scenario_step (scenario_id, position, step_id, account, test_file_id) VALUES (?1, ?2, ?3, ?4, ?5)")?;

    for (index, (step_id, account, file)) in steps.iter().enumerate() {
        insert.execute(rusqlite::params![scenario_id, index as i64 + 1, step_id, account, file])?;
    }

    Ok(())
}

/// The steps of a scenario as its test is written from them (`library_test`).
fn resolved(steps: &[E2eLibraryScenarioStep]) -> Vec<ResolvedStep> {
    steps
        .iter()
        .map(|step| ResolvedStep {
            position: step.position,
            kind: match step.kind {
                E2eLibraryStepKind::Act => StepKind::Act,
                E2eLibraryStepKind::SignIn => StepKind::SignIn,
                E2eLibraryStepKind::Upload => StepKind::Upload,
            },
            title: step_title(&step.title, step.account.as_deref(), step.test_file.as_deref()),
            instruction: step.instruction.clone(),
            account: step.account.clone(),
            file: step.test_file.clone(),
        })
        .collect()
}

// ---------- what the routes do ----------

/// The scenarios of project `key`, newest first.
pub fn scenarios(app: &App, user: &AuthUser, key: &str) -> ApiResult<E2eLibraryScenarios> {
    app.read(|connection| {
        let access = project_access(connection, user, key)?;
        let ids: Vec<Id> = query_all(connection, "SELECT id FROM e2e_library_scenario WHERE project_id = ?1 ORDER BY id DESC", [access.id], |row| row.get(0))?;
        let scenarios = ids.into_iter().map(|id| scenario_of(connection, id)).collect::<ApiResult<Vec<_>>>()?;
        let settings = settings::load(connection, access.id)?;
        let test_files = query_all(connection, "SELECT id, name FROM e2e_test_file WHERE project_id = ?1 ORDER BY name COLLATE NOCASE, id", [access.id], |row| {
            Ok(E2eTestFileChoice { id: row.get(0)?, name: row.get(1)? })
        })?;

        Ok(E2eLibraryScenarios {
            scenarios,
            accounts: settings.accounts.into_iter().map(|account| account.name).collect(),
            secret_names: settings.secret_names,
            test_files,
            has_app_url: settings.app_url.is_some(),
            can_edit: access.can_edit(),
        })
    })
}

pub fn create_scenario(app: &App, user: &AuthUser, key: &str, input: &E2eLibraryScenarioInput) -> ApiResult<E2eLibraryScenario> {
    app.write(user.actor(), |tx| {
        let access = project_access(tx, user, key)?;
        access.require_edit()?;

        let count: i64 = tx.query_row("SELECT count(*) FROM e2e_library_scenario WHERE project_id = ?1", [access.id], |row| row.get(0))?;

        if count >= MAX_SCENARIOS {
            return Err(ApiError::conflict(format!("The library of a project holds at most {MAX_SCENARIOS} scenarios")));
        }

        let secrets = Secrets::of_project(tx.app(), tx, access.id)?;
        let saved = checked(tx, access.id, input, &secrets)?;
        tx.execute(
            "INSERT INTO e2e_library_scenario (project_id, name, description, created_by, created_at, updated_by, updated_at, expected_file_id, download_position)
             VALUES (?1, ?2, ?3, ?4, ?5, ?4, ?5, ?6, ?7)",
            rusqlite::params![access.id, saved.name, saved.description, tx.actor.user_id, &tx.now, saved.expected_file_id, saved.download_position],
        )?;
        let id = tx.last_insert_rowid();
        write_steps(tx, id, &saved.steps)?;
        announce(tx, access.id, id)?;

        scenario_of(tx, id)
    })
}

/// A scenario's new name, description, steps (all of them) and expected result.
pub fn update_scenario(app: &App, user: &AuthUser, id: Id, input: &E2eLibraryScenarioInput) -> ApiResult<E2eLibraryScenario> {
    app.write(user.actor(), |tx| {
        let (scenario, _) = scenario_for(tx, user, id, true)?;
        let secrets = Secrets::of_project(tx.app(), tx, scenario.project_id)?;
        let saved = checked(tx, scenario.project_id, input, &secrets)?;
        tx.execute(
            "UPDATE e2e_library_scenario SET name = ?2, description = ?3, updated_by = ?4, updated_at = ?5, expected_file_id = ?6, download_position = ?7 WHERE id = ?1",
            rusqlite::params![id, saved.name, saved.description, tx.actor.user_id, &tx.now, saved.expected_file_id, saved.download_position],
        )?;
        write_steps(tx, id, &saved.steps)?;
        announce(tx, scenario.project_id, id)?;

        scenario_of(tx, id)
    })
}

/// Deletes a scenario and its steps. Its runs stay with their jobs, each with its copy of the steps.
pub fn delete_scenario(app: &App, user: &AuthUser, id: Id) -> ApiResult<()> {
    app.write(user.actor(), |tx| {
        let (scenario, _) = scenario_for(tx, user, id, true)?;
        tx.execute("DELETE FROM e2e_library_scenario WHERE id = ?1", [id])?;

        announce(tx, scenario.project_id, id)
    })
}

/// The step of `scenario` that downloads the result its runs are checked against, counted from 1:
/// the one picked, else the last; none without an expected file (or without steps).
fn download_step(scenario: &E2eLibraryScenario) -> Option<i64> {
    scenario.expected_file_id?;

    scenario.download_position.or(Some(scenario.steps.len() as i64)).filter(|position| *position >= 1)
}

/// The test the scenario becomes now, from the latest version of each of its steps, or why it
/// cannot run. The generator knows of each secret only whether it is long enough and which logins
/// hold it (`SecretFacts`), and of each test account its login and whether it has a password, never
/// a secret's value or a password.
pub fn scenario_code(app: &App, user: &AuthUser, id: Id) -> ApiResult<E2eLibraryScenarioCode> {
    app.read(|connection| {
        let (scenario, _) = scenario_for(connection, user, id, false)?;
        let saved = scenario_of(connection, id)?;
        let steps = resolved(&saved.steps);
        let accounts = settings::load(connection, scenario.project_id)?.accounts;
        let facts = SecretFacts::of_values(&settings::secret_values(app, connection, scenario.project_id)?, &accounts);

        Ok(match library_test_downloading(&scenario.name, &steps, &facts, &accounts, download_step(&saved)) {
            Ok(test) => E2eLibraryScenarioCode { code: Some(test.code), secret_names: test.secrets, problem: None },
            Err(problem) => E2eLibraryScenarioCode { code: None, secret_names: Vec::new(), problem: Some(problem) },
        })
    })
}

/// Starts a run of the scenario with the latest version of each of its steps, on the runner named
/// or on any that runs scenarios, and keeps a copy of its steps as they are now, each to take its
/// result when the report arrives, and, for a scenario with an expected result, the expected file as
/// it is now, its run's step that downloads the result waiting for the download (`result_check`).
/// All of it or nothing: a run that is refused leaves no job.
pub fn start_run(app: &App, user: &AuthUser, id: Id, input: &E2eLibraryScenarioRunInput) -> ApiResult<E2eLibraryScenarioStarted> {
    app.write(user.actor(), |tx| start_run_in(tx, user, id, input, None))
}

/// The scheduled task a scenario's run is started for (`scheduled.rs`), and the task's project.
#[derive(Debug, Clone, Copy)]
pub struct ForTask {
    pub task_id: Id,
    pub project_id: Id,
}

/// `start_run` in `tx`. With `for_task` the job remembers the task, so the task hears how the run
/// ended, and only a scenario of the task's project is run: one of another project is not found.
pub fn start_run_in(tx: &Tx, user: &AuthUser, id: Id, input: &E2eLibraryScenarioRunInput, for_task: Option<ForTask>) -> ApiResult<E2eLibraryScenarioStarted> {
    let (scenario, access) = scenario_for(tx, user, id, true)?;

    if for_task.is_some_and(|task| task.project_id != scenario.project_id) {
        return Err(ApiError::not_found("Scenario"));
    }

    let saved = scenario_of(tx, id)?;
    let steps = saved.steps.clone();
    let download = download_step(&saved);
    let on_runner = match input.runner.as_deref().map(str::trim).filter(|runner| !runner.is_empty()) {
        Some(runner_id) => Some(PinnedRunner::checked(tx, user, &access, runner_id)?),
        None => None,
    };
    let requester = RunRequester { user_id: user.id, confined: user.confined };
    let job_id = start_scenario_run_downloading(tx, scenario.project_id, &scenario.name, &resolved(&steps), requester, on_runner.as_ref(), download, for_task.map(|task| task.task_id))?;

    if let (Some(expected_file_id), Some(download)) = (saved.expected_file_id, download) {
        crate::result_check::snapshot(tx, job_id, expected_file_id, download)?;
    }

    tx.execute("INSERT INTO e2e_library_scenario_run (job_id, scenario_id) VALUES (?1, ?2)", (job_id, scenario.id))?;
    let mut insert =
        tx.prepare("INSERT INTO e2e_library_run_step (job_id, position, step_id, step_version, title, account, test_file) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;

    for (index, step) in steps.iter().enumerate() {
        let title = step_title(&step.title, step.account.as_deref(), step.test_file.as_deref());

        insert.execute(rusqlite::params![job_id, index as i64 + 1, step.step_id, step.version, title, step.account, step.test_file])?;
    }

    announce(tx, scenario.project_id, scenario.id)?;

    Ok(E2eLibraryScenarioStarted { job_id })
}

/// The runs of a scenario, newest first: each job, the run and result its report became, and
/// each step. A step without a result in a job that has ended (cancelled, failed, or a report
/// without it) did not run.
pub fn scenario_runs(app: &App, user: &AuthUser, id: Id) -> ApiResult<Vec<E2eLibraryScenarioRun>> {
    app.read(|connection| {
        scenario_for(connection, user, id, false)?;

        let mut runs = query_all(
            connection,
            "SELECT j.id, j.state, j.error, u.name, j.on_runner_name, j.created_at, j.finished_at, j.run_id,
                    (SELECT x.id FROM e2e_result x JOIN e2e_test t ON t.id = x.test_id WHERE x.run_id = j.run_id AND t.file = ?2 AND x.setup = 0 ORDER BY x.id LIMIT 1)
             FROM e2e_library_scenario_run sr JOIN e2e_job j ON j.id = sr.job_id LEFT JOIN user u ON u.id = j.requested_by
             WHERE sr.scenario_id = ?1 ORDER BY j.id DESC LIMIT ?3",
            rusqlite::params![id, TEST_FILE, RUNS_SHOWN],
            |row| {
                let state: String = row.get(1)?;

                Ok(E2eLibraryScenarioRun {
                    job_id: row.get(0)?,
                    state: E2eJobState::parse(&state).unwrap_or(E2eJobState::Failed),
                    error: row.get(2)?,
                    requested_by: row.get(3)?,
                    on_runner_name: row.get(4)?,
                    created_at: row.get(5)?,
                    finished_at: row.get(6)?,
                    run_id: row.get(7)?,
                    result_id: row.get(8)?,
                    steps: Vec::new(),
                    result_check: None,
                })
            },
        )?;

        for run in &mut runs {
            let ended = run.state.ended();
            run.result_check = crate::result_check::check_of(connection, run.job_id)?;

            run.steps = query_all(
                connection,
                "SELECT position, step_id, step_version, title, account, status, started_at, duration_ms, error_code, error, test_file FROM e2e_library_run_step WHERE job_id = ?1 ORDER BY position",
                [run.job_id],
                |row| {
                    let status: Option<String> = row.get(5)?;

                    Ok(E2eLibraryRunStep {
                        position: row.get(0)?,
                        step_id: row.get(1)?,
                        step_version: row.get(2)?,
                        title: row.get(3)?,
                        account: row.get(4)?,
                        status: status.as_deref().and_then(E2eLibraryRunStepStatus::parse).or(ended.then_some(E2eLibraryRunStepStatus::NotRun)),
                        started_at: row.get(6)?,
                        duration_ms: row.get(7)?,
                        error_code: row.get(8)?,
                        error: row.get(9)?,
                        test_file: row.get(10)?,
                    })
                },
            )?;
        }

        Ok(runs)
    })
}

/// The result of the scenario's test in a report (the JSON document a runner posts, `run.results`):
/// the one of its file that is no setup. A report of team-hub's own suite also has the result of the
/// setup of each test account it signs in as.
pub fn scenario_result(document: &Value) -> Option<&Value> {
    document.get("run")?.get("results")?.as_array()?.iter().find(|result| {
        result.get("file").and_then(Value::as_str) == Some(TEST_FILE) && result.get("kind").and_then(Value::as_str) != Some("setup")
    })
}

/// Puts the result of each step of the scenario's run `job_id` from its report (`step_results`) on
/// the copy of the steps the run started with, and notes the file it downloaded for the check
/// against its expected file (`result_check`). A report without the scenario's test ran none of them.
pub fn record_step_results(tx: &Tx, job_id: Id, document: &Value) -> ApiResult<()> {
    crate::result_check::record_download(tx, job_id, scenario_result(document))?;

    let count: i64 = tx.query_row("SELECT count(*) FROM e2e_library_run_step WHERE job_id = ?1", [job_id], |row| row.get(0))?;

    if count == 0 {
        return Ok(());
    }

    let results = step_results(scenario_result(document).unwrap_or(&Value::Null), count as usize);
    let mut update =
        tx.prepare("UPDATE e2e_library_run_step SET status = ?3, started_at = ?4, duration_ms = ?5, error_code = ?6, error = ?7 WHERE job_id = ?1 AND position = ?2")?;

    for result in &results {
        update.execute(rusqlite::params![job_id, result.position, result.status.as_str(), result.started_at, result.duration_ms, result.error_code, result.error])?;
    }
    drop(update);

    // Each step that passed or failed is a use of its library step: one that failed may no longer work.
    crate::stale::note_scenario_run(tx, job_id)?;

    let scenario: Option<(Id, Id)> =
        query_one(tx, "SELECT c.project_id, c.id FROM e2e_library_scenario_run sr JOIN e2e_library_scenario c ON c.id = sr.scenario_id WHERE sr.job_id = ?1", [job_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;

    match scenario {
        Some((project_id, scenario_id)) => announce(tx, project_id, scenario_id),
        None => Ok(()),
    }
}

// ---------- the routes ----------

async fn list(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<E2eLibraryScenarios> {
    app.run(move |app| scenarios(app, &user, &key)).await.map(Json)
}

async fn create(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<E2eLibraryScenarioInput>) -> Reply<E2eLibraryScenario> {
    app.run(move |app| create_scenario(app, &user, &key, &input)).await.map(Json)
}

async fn read(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eLibraryScenario> {
    app.run(move |app| {
        app.read(|connection| {
            scenario_for(connection, &user, id, false)?;
            scenario_of(connection, id)
        })
    })
    .await
    .map(Json)
}

async fn update(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<E2eLibraryScenarioInput>) -> Reply<E2eLibraryScenario> {
    app.run(move |app| update_scenario(app, &user, id, &input)).await.map(Json)
}

async fn remove(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| delete_scenario(app, &user, id)).await?;

    Ok(Json(Value::Null))
}

async fn code(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eLibraryScenarioCode> {
    app.run(move |app| scenario_code(app, &user, id)).await.map(Json)
}

async fn runs(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Vec<E2eLibraryScenarioRun>> {
    app.run(move |app| scenario_runs(app, &user, id)).await.map(Json)
}

async fn start(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, input: Option<Json<E2eLibraryScenarioRunInput>>) -> ApiResult<(StatusCode, Json<E2eLibraryScenarioStarted>)> {
    let input = input.map(|Json(input)| input).unwrap_or_default();

    app.run(move |app| start_run(app, &user, id, &input)).await.map(|started| (StatusCode::CREATED, Json(started)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_step_names_its_account_in_place_of_the_placeholder() {
        assert_eq!(step_title("Zaloguj jako {konto}", Some("admin"), None), "Zaloguj jako admin");
        assert_eq!(step_title("Zaloguj jako {konto}", None, None), "Zaloguj jako {konto}");
        assert_eq!(step_title("Open the cart", None, None), "Open the cart");
    }

    #[test]
    fn the_upload_step_names_its_file_in_place_of_the_placeholder() {
        assert_eq!(step_title("Wczytaj plik {plik}", None, Some("faktura.pdf")), "Wczytaj plik faktura.pdf");
        assert_eq!(step_title("Wczytaj plik {plik}", None, None), "Wczytaj plik {plik}");
        // The name is put in once, as it is: a name that looks like the other placeholder stays.
        assert_eq!(step_title("Wczytaj plik {plik}", None, Some("{konto}.csv")), "Wczytaj plik {konto}.csv");
    }

    #[test]
    fn the_scenarios_result_is_its_test_and_not_a_setup() {
        let document = json!({ "run": { "results": [
            { "file": "tests/setup/admin.setup.e2e.ts", "kind": "setup", "status": "passed" },
            { "file": TEST_FILE, "kind": "test", "status": "failed" },
        ] } });

        assert_eq!(scenario_result(&document).and_then(|result| result.get("status")), Some(&json!("failed")));
        assert_eq!(scenario_result(&json!({ "run": { "results": [{ "file": "tests/setup/admin.setup.e2e.ts", "kind": "setup" }] } })), None);
        assert_eq!(scenario_result(&json!({})), None);
    }

    #[test]
    fn plain_text_takes_line_breaks_only_where_allowed() {
        assert!(is_plain("Checkout", false));
        assert!(!is_plain("Check\nout", false));
        assert!(is_plain("Line one\nline two", true));
        assert!(!is_plain("bell\u{7}", true));
    }
}
