//! What this module runs on a schedule (`docs/schedule.md`): `e2e.job`, the project's test
//! suite; `e2e.explore`, an exploration of the app toward a goal; and `e2e.scenario`, a run of
//! one of the project's scenarios (TEAM-26). The schedule decides when; this file says what the
//! form holds, offers the project's own choices for it (its test accounts, the organization's
//! models, its scenarios), queues the job as the person the task runs as, and tells the schedule
//! how the job ended. A job a task queued is the same job a person starts by hand, with the same
//! checks (the organization's monthly cap among them) and the same report.

use hub_app::access::{project_access, ProjectAccess};
use hub_app::db::{query_all, query_one};
use hub_app::services::schedule::{self, Outcome};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::schedule::{ScheduledTask, TaskField, TaskFieldType, TaskKind, TaskOption, TaskStarted};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{Map, Value};

use crate::jobs::{self, NewJob, MAX_GOAL_CHARS};
use crate::library_scenarios::{self, ForTask};
use crate::library_test::TEST_FILE;
use crate::types::{E2eJob, E2eJobKind, E2eJobState, E2eLibraryScenarioRunInput};

pub const JOB_KIND: &str = "e2e.job";
pub const EXPLORE_KIND: &str = "e2e.explore";
pub const SCENARIO_KIND: &str = "e2e.scenario";
const MODULE: &str = "e2e";
/// How the journal labels jobs that a task asked for, next to the person it runs as.
const LABEL: &str = "Schedule";

const NO_SCENARIO: &str = "The task names no scenario: edit it and pick one of the project's scenarios";

fn option(value: &str, label: &str) -> TaskOption {
    TaskOption { value: value.to_string(), label: label.to_string() }
}

/// The runner a job of a task is sent to; the same field for every kind.
fn runner_field() -> TaskField {
    TaskField {
        name: "onRunner".to_string(),
        label: "Runner".to_string(),
        hint: Some("The id of the runner that carries it out, as the Runners page shows it. Leave empty for any runner that fits.".to_string()),
        kind: TaskFieldType::Text,
        ..TaskField::default()
    }
}

pub fn kinds() -> Vec<TaskKind> {
    vec![
        TaskKind {
            id: JOB_KIND.to_string(),
            module: MODULE.to_string(),
            name: "Run the test suite".to_string(),
            description: "Runs the project's e2e suite on a runner, with the repository and the settings from Project settings → Tests, and keeps the recording of the session."
                .to_string(),
            fields: vec![
                TaskField {
                    name: "ref".to_string(),
                    label: "Branch, tag or commit".to_string(),
                    hint: Some("Leave empty for the one in the project's test settings.".to_string()),
                    kind: TaskFieldType::Text,
                    ..TaskField::default()
                },
                TaskField {
                    name: "filter".to_string(),
                    label: "Only these tests".to_string(),
                    hint: Some("Test files, or a pattern for test names. Leave empty for the whole suite.".to_string()),
                    kind: TaskFieldType::Text,
                    ..TaskField::default()
                },
                TaskField {
                    name: "video".to_string(),
                    label: "Recording".to_string(),
                    kind: TaskFieldType::Select,
                    options: vec![
                        option("", "As in the project's test settings"),
                        option("on", "Record every test"),
                        option("retain-on-failure", "Keep recordings of failed tests"),
                        option("on-first-retry", "Record the first retry"),
                        option("off", "No recording"),
                    ],
                    ..TaskField::default()
                },
                runner_field(),
            ],
        },
        TaskKind {
            id: EXPLORE_KIND.to_string(),
            module: MODULE.to_string(),
            name: "Explore the app".to_string(),
            description: "An AI agent explores the app at the project's address toward a goal on a runner, as \"Explore the app\" on the Tests page does, and reports what it found."
                .to_string(),
            fields: vec![
                TaskField {
                    name: "goal".to_string(),
                    label: "Goal".to_string(),
                    hint: Some("What to explore and how, in a sentence or a few. Never write a password into it: the model reads it and the job list shows it.".to_string()),
                    required: true,
                    kind: TaskFieldType::Textarea,
                    max_chars: Some(MAX_GOAL_CHARS as u32),
                    ..TaskField::default()
                },
                TaskField {
                    name: "session".to_string(),
                    label: "Start signed in as".to_string(),
                    hint: Some("One of the project's test accounts: its setup test signs in first.".to_string()),
                    kind: TaskFieldType::Choice,
                    empty_label: Some("No sign-in".to_string()),
                    empty_hint: Some("The project has no test accounts: a project administrator adds them in Project settings → Tests.".to_string()),
                    ..TaskField::default()
                },
                TaskField {
                    name: "model".to_string(),
                    label: "Model".to_string(),
                    hint: Some("One of the models of the organization's provider, with its key, as an owner set it in Settings → AI agents. A model the suite sets itself is used instead.".to_string()),
                    kind: TaskFieldType::Choice,
                    empty_label: Some("The provider's default".to_string()),
                    ..TaskField::default()
                },
                TaskField {
                    name: "withoutBrief".to_string(),
                    label: "Without knowledge from earlier runs".to_string(),
                    hint: Some("Otherwise the agent starts with the titles of the project's library steps and the findings earlier explorations reported, so that it does not work them out or report them again.".to_string()),
                    kind: TaskFieldType::Boolean,
                    ..TaskField::default()
                },
                runner_field(),
            ],
        },
        TaskKind {
            id: SCENARIO_KIND.to_string(),
            module: MODULE.to_string(),
            name: "Run a scenario".to_string(),
            description: "Runs one of the project's scenarios on a runner, with the latest version of each of its steps, as \"Run the scenario\" does, and keeps the result of each step."
                .to_string(),
            fields: vec![
                TaskField {
                    name: "scenario".to_string(),
                    label: "Scenario to run".to_string(),
                    hint: Some("One of the scenarios of the project's step library.".to_string()),
                    required: true,
                    kind: TaskFieldType::Choice,
                    empty_hint: Some("The project has no scenarios yet: add one in Tests → Scenarios from steps.".to_string()),
                    ..TaskField::default()
                },
                runner_field(),
            ],
        },
    ]
}

/// The options of a `choice` field of one of this module's kinds in `project`: the project's
/// test accounts by name, the models of the organization's provider when it has a key to ask
/// them with, the project's scenarios by name (their ids as the values). None for a field that
/// is no choice of this module's.
pub fn field_options(app: &App, connection: &Connection, viewer: &AuthUser, project: &ProjectAccess, kind: &str, field: &str) -> Option<ApiResult<Vec<TaskOption>>> {
    match (kind, field) {
        (EXPLORE_KIND, "session") => Some(account_names(connection, project.id).map(|names| names.iter().map(|name| option(name, name)).collect())),
        (EXPLORE_KIND, "model") => Some(models(app, connection, viewer.org)),
        (SCENARIO_KIND, "scenario") => Some(query_all(
            connection,
            "SELECT id, name FROM e2e_library_scenario WHERE project_id = ?1 ORDER BY name COLLATE NOCASE, id",
            [project.id],
            |row| Ok(TaskOption { value: row.get::<_, Id>(0)?.to_string(), label: row.get(1)? }),
        )),
        _ => None,
    }
}

fn account_names(connection: &Connection, project_id: Id) -> ApiResult<Vec<String>> {
    Ok(crate::settings::load(connection, project_id)?.accounts.into_iter().map(|account| account.name).collect())
}

/// The models an exploration may name, as the explore dialog offers them: those of the provider
/// explorations ask (TEAM-12), while it has a key runners may have. None without one, or where the
/// provider's list is not known ahead: the exploration then takes the provider's default.
fn models(app: &App, connection: &Connection, org_id: Id) -> ApiResult<Vec<TaskOption>> {
    Ok(match app.org_model_for(connection, org_id, crate::jobs::MODEL_ACTIVITY) {
        Ok(Some(org)) if org.api_key.is_some() => org.models.iter().map(|model| option(&model.id, &model.name)).collect(),
        // The instance's administrator does not let the organization's AI explore: nothing to pick.
        Err(error) if error.status == axum::http::StatusCode::CONFLICT => Vec::new(),
        Err(error) => return Err(error),
        Ok(_) => Vec::new(),
    })
}

fn text(config: &Map<String, Value>, name: &str) -> Option<String> {
    config.get(name).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(String::from)
}

/// Queues the job of a task of one of this module's kinds; none for another kind. The task stays
/// "running" until the job ends (`ended`).
pub fn start(app: &App, task: &ScheduledTask, actor: &AuthUser) -> Option<ApiResult<TaskStarted>> {
    match task.kind.as_str() {
        JOB_KIND => Some(start_suite(app, task, actor)),
        EXPLORE_KIND => Some(start_exploration(app, task, actor)),
        SCENARIO_KIND => Some(start_scenario(app, task, actor)),
        _ => None,
    }
}

fn start_suite(app: &App, task: &ScheduledTask, actor: &AuthUser) -> ApiResult<TaskStarted> {
    let new = NewJob {
        git_ref: text(&task.config, "ref"),
        filter: text(&task.config, "filter"),
        video: text(&task.config, "video"),
        trace: None,
        task_id: Some(task.id),
        on_runner: text(&task.config, "onRunner"),
        ..NewJob::default()
    };
    let job = app.write(Actor::user_via(actor.id, LABEL), |tx| jobs::create(tx, actor, &task.project_key, &new))?;

    Ok(TaskStarted::Running {
        summary: match &job.on_runner_name {
            Some(runner) => format!("Tests of {} queued for {runner}", job.git_ref),
            None => format!("Tests of {} queued for a runner", job.git_ref),
        },
    })
}

/// An exploration as "Explore the app" starts one: the goal, the account it starts signed in as
/// (still one of the project's, since accounts are renamed and removed), the model, whether the
/// agent starts without the knowledge of earlier runs (TEAM-29), and the runner.
fn start_exploration(app: &App, task: &ScheduledTask, actor: &AuthUser) -> ApiResult<TaskStarted> {
    let new = NewJob {
        kind: E2eJobKind::Explore,
        goal: text(&task.config, "goal"),
        session: text(&task.config, "session"),
        model: text(&task.config, "model"),
        without_brief: task.config.get("withoutBrief").and_then(Value::as_bool).unwrap_or(false),
        task_id: Some(task.id),
        on_runner: text(&task.config, "onRunner"),
        ..NewJob::default()
    };
    let job = app.write(Actor::user_via(actor.id, LABEL), |tx| {
        if let Some(session) = new.session.as_deref() {
            let access = project_access(tx, actor, &task.project_key)?;
            crate::settings::migrate_accounts(tx.app(), tx, access.id)?;

            if !account_names(tx, access.id)?.iter().any(|name| name == session) {
                return Err(ApiError::conflict(format!(
                    "{session} is no longer one of the project's test accounts: edit the task and pick another, or no sign-in"
                )));
            }
        }

        jobs::create(tx, actor, &task.project_key, &new)
    })?;

    Ok(TaskStarted::Running {
        summary: match &job.on_runner_name {
            Some(runner) => format!("Exploration queued for {runner}"),
            None => "Exploration queued for a runner".to_string(),
        },
    })
}

/// A run of the scenario the task names, as "Run the scenario" starts one; only a scenario of
/// the task's project.
fn start_scenario(app: &App, task: &ScheduledTask, actor: &AuthUser) -> ApiResult<TaskStarted> {
    let scenario_id: Id = text(&task.config, "scenario").and_then(|id| id.parse().ok()).ok_or_else(|| ApiError::bad_request(NO_SCENARIO))?;
    let input = E2eLibraryScenarioRunInput { runner: text(&task.config, "onRunner") };
    let (name, runner) = app.write(Actor::user_via(actor.id, LABEL), |tx| {
        let access = project_access(tx, actor, &task.project_key)?;
        let started = library_scenarios::start_run_in(tx, actor, scenario_id, &input, Some(ForTask { task_id: task.id, project_id: access.id }))?;
        let job = jobs::job_by_id(tx, started.job_id)?;
        let name: String = tx.query_row("SELECT name FROM e2e_library_scenario WHERE id = ?1", [scenario_id], |row| row.get(0))?;

        Ok((name, job.on_runner_name))
    })?;

    Ok(TaskStarted::Running {
        summary: match runner {
            Some(runner) => format!("Run of {name} queued for {runner}"),
            None => format!("Run of {name} queued for a runner"),
        },
    })
}

/// Tells the schedule how a job that a task started has ended. A suite that ran is a result
/// even when tests failed: the summary says how many; an exploration says how many findings it
/// reported, a scenario's run how many of its steps passed. A job that could not be run, or was
/// cancelled, is a failure of the task.
pub fn ended(tx: &Tx, job: &E2eJob, state: E2eJobState, error: Option<&str>) -> ApiResult<()> {
    let Some(task_id) = query_one(tx, "SELECT task_id FROM e2e_job WHERE id = ?1", [job.id], |row| row.get::<_, Option<Id>>(0))?.flatten() else {
        return Ok(());
    };
    let job_link = jobs::job_path(&job.project_key, job.id);
    let failed = |cancelled: &str, fallback: &str| -> Result<Outcome, String> {
        match state {
            E2eJobState::Cancelled => Err(cancelled.to_string()),
            _ => Err(error.map(String::from).or_else(|| job.error.clone()).unwrap_or_else(|| fallback.to_string())),
        }
    };
    let outcome = match (job.kind, state) {
        (E2eJobKind::Explore, E2eJobState::Succeeded) => Ok(exploration_outcome(tx, job, job_link)?),
        (E2eJobKind::Explore, _) => failed("The exploration was cancelled", "The exploration failed"),
        (E2eJobKind::ScenarioRun, E2eJobState::Succeeded) => Ok(scenario_outcome(tx, job, job_link)?),
        (E2eJobKind::ScenarioRun, _) => failed("The scenario's run was cancelled", "The scenario's run failed"),
        (_, E2eJobState::Succeeded) => Ok(suite_outcome(tx, job, job_link)?),
        _ => failed("The test job was cancelled", "The test job failed"),
    };

    schedule::finish(tx, task_id, outcome)
}

fn suite_outcome(tx: &Tx, job: &E2eJob, link: String) -> ApiResult<Outcome> {
    let counts: Option<(i64, i64, i64, i64)> = match job.run_id {
        Some(run) => query_one(tx, "SELECT total, passed, failed, flaky FROM e2e_run WHERE id = ?1", [run], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?,
        None => None,
    };

    Ok(Outcome {
        summary: match counts {
            Some((total, passed, 0, 0)) if passed == total => format!("All {total} tests passed"),
            Some((total, _, failed, flaky)) => format!("{failed} of {total} tests failed, {flaky} flaky"),
            None => "The suite ran".to_string(),
        },
        link: Some(link),
    })
}

/// The findings of the exploration's report, and a link to the report: the run's page.
fn exploration_outcome(tx: &Tx, job: &E2eJob, job_link: String) -> ApiResult<Outcome> {
    let counts = match job.run_id {
        Some(run) => crate::model::exploration_findings(tx, run)?,
        None => None,
    };

    Ok(Outcome {
        summary: match counts {
            None => "The exploration ended without a report".to_string(),
            Some((0, 0, 0)) => "The exploration found nothing to report".to_string(),
            Some((issues, warnings, 0)) => format!("{} findings: {issues} issues, {warnings} warnings", issues + warnings),
            Some((issues, warnings, lost)) => format!("{} findings: {issues} issues, {warnings} warnings, {lost} more not kept", issues + warnings + lost),
        },
        link: Some(match job.run_id {
            Some(run) => format!("/p/{}/tests?run={run}", job.project_key),
            None => job_link,
        }),
    })
}

/// How many steps of the scenario's run passed, of how many it had, and a link to its result (the
/// session of its test), else its run, else its job.
fn scenario_outcome(tx: &Tx, job: &E2eJob, job_link: String) -> ApiResult<Outcome> {
    let (total, passed): (i64, i64) = tx.query_row(
        "SELECT count(*), coalesce(sum(status = 'passed'), 0) FROM e2e_library_run_step WHERE job_id = ?1",
        [job.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let result: Option<Id> = match job.run_id {
        Some(run) => query_one(
            tx,
            "SELECT x.id FROM e2e_result x JOIN e2e_test t ON t.id = x.test_id WHERE x.run_id = ?1 AND t.file = ?2 AND x.setup = 0 ORDER BY x.id LIMIT 1",
            rusqlite::params![run, TEST_FILE],
            |row| row.get(0),
        )?,
        None => None,
    };

    Ok(Outcome {
        summary: format!("{passed} of {total} steps passed"),
        link: Some(match (result, job.run_id) {
            (Some(result), _) => format!("/p/{}/tests/results/{result}", job.project_key),
            (None, Some(run)) => format!("/p/{}/tests?run={run}", job.project_key),
            (None, None) => job_link,
        }),
    })
}
