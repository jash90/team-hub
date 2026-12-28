//! Test jobs: somebody asks for a project's suite to be run, a runner claims the job, says
//! what it is doing and sends its output, and ends it with the report or with a reason.
//! `docs/e2e-jobs.md` is the contract runners are written against.

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use hub_app::access::{project_access, project_access_by_id};
use hub_app::auth::RunnerOrMember;
use hub_app::db::{query_all, query_one};
use hub_app::services::account_deletion::DELETED_NAME;
use hub_app::services::audit::Target;
use hub_app::services::runner_credentials::GONE;
use hub_app::services::sso;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::{Connection, Row};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::report::{ModelUsage, ParsedRun};
use crate::runners::{self, Presence};
use crate::settings;
use crate::types::{E2eJob, E2eJobDetail, E2eJobKind, E2eJobState, E2eLogLine, E2eSettings, E2eVideoMode};

/// Lines of a job's log that are kept; older ones go as new ones arrive.
pub const LOG_LINES_KEPT: i64 = 2000;
const MAX_LINE_CHARS: usize = 2000;
/// Open pages hear of new log lines at most this often.
const LOG_ANNOUNCE_EVERY: Duration = Duration::from_secs(1);
/// A claimed or running job whose runner has been quiet this long has lost its runner.
const RUNNER_QUIET_MINUTES: i64 = 10;
const RUNNER_GONE: &str = "the runner stopped answering";
/// A job of a runner that is gone for good (`runner_credentials::GONE`, TEAM-230).
const RUNNER_REVOKED: &str = "the credential of its runner was revoked: start it again on another runner";
const NO_REPORT: &str = "the runner finished without sending a report";
const NO_LIST: &str = "the runner finished without sending the tests it found";
const NO_EXPLORATION: &str = "the runner finished without sending the report of the exploration";
const NO_SCENARIOS_REPORT: &str = "the runner finished without sending the report of the tests it verified";
const SCENARIOS_FROM_REPORT: &str = "Tests made from an exploration are started from its report, with the steps and findings they are made of";
const SCENARIO_RUN_FROM_SCENARIO: &str = "A scenario is run from the scenario itself, with the steps it is made of";
const NO_SCENARIO_REPORT: &str = "the runner finished without sending the report of the scenario's run";
/// The goal of an exploration: what `e2e explore` takes (`docs/reference/cli.mdx`, the `[goal]` of
/// `e2e explore`; `schema/report-v1.schema.json`, `explore.goal` has at most 2000 characters).
pub const MAX_GOAL_CHARS: usize = 2000;
const NO_APP_URL: &str =
    "This project has no app to explore: a project administrator sets its address in Project settings → Tests (App to explore)";
const RUNNER_FAILED: &str = "the runner could not run the suite";
/// The session an exploration starts signed in as: a name a setup test saves (`e2e explore
/// --session <name>`, `docs/explore.mdx` of the e2e package → "Start signed in").
const MAX_SESSION_CHARS: usize = 64;
const BAD_SESSION: &str =
    "A session is the name a setup test of the suite saves it under, such as admin: letters, digits, '.', '_' and '-', at most 64 characters, starting with a letter or a digit";
/// The steps an exploration takes at most and its time limit in ms (TEAM-133): what `e2e explore
/// --max-steps` and `--timeout` take (`STEP_BOUNDS` and `TIMEOUT_BOUNDS` of e2e 0.26's
/// `dist/explore/bounds.js`). Left out, e2e's defaults: 8 steps, 600000 ms.
pub const EXPLORE_STEPS: std::ops::RangeInclusive<i64> = 1..=100;
pub const EXPLORE_TIMEOUT_MS: std::ops::RangeInclusive<i64> = 180_000..=7_200_000;
/// The steps `e2e explore` takes when it is not told (`--max-steps`).
pub const DEFAULT_EXPLORE_STEPS: i64 = 8;
const BAD_STEPS: &str = "An exploration takes 1 to 100 steps";
const BAD_TIMEOUT: &str = "An exploration's time limit is 3 minutes to 2 hours (180000 to 7200000 ms)";
const NO_MODEL_KEY: &str =
    "The organization has no model key for explorations in Settings → AI agents, so an exploration cannot name a model: leave the model out to use the suite's own";
const MODEL_CAP_REACHED: &str =
    "The organization has spent this month's budget for the model, so an exploration cannot use its key: an owner raises the monthly cap in Settings → AI agents";
/// `model_source` of an exploration on its requester's own Codex (ChatGPT) sign-in (TEAM-134): the same
/// word as the agents engine that runs Codex on it (`docs/runners.md`).
pub const CODEX_LOGIN: &str = "codex-login";
/// The model an exploration on the requester's Codex sign-in takes when it names none.
pub const DEFAULT_CODEX_MODEL: &str = "gpt-6.3-astra";
/// The longest model id an exploration on a sign-in takes, Codex or Claude.
const MAX_SIGN_IN_MODEL_CHARS: usize = 64;
const BAD_MODEL_SOURCE: &str =
    "An exploration runs on the organization's key (\"org\"), on your own Codex sign-in (\"codex-login\") or on your own Claude subscription (\"claude-login\")";
const BAD_CODEX_MODEL: &str =
    "A Codex model is named like gpt-6.3-astra: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter";
const SCHEDULED_ON_CODEX_LOGIN: &str =
    "A scheduled exploration runs on the organization's key: an exploration on your Codex sign-in is started by you, on your desktop app";
/// `model_source` of an exploration on its requester's own Claude subscription (TEAM-157): the Claude
/// Code login of their desktop app, which runs the agent on it.
pub const CLAUDE_LOGIN: &str = "claude-login";
/// The model an exploration on the requester's Claude subscription takes when it names none.
pub const DEFAULT_CLAUDE_MODEL: &str = "claude-sonnet-5-5";
const BAD_CLAUDE_MODEL: &str =
    "A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter";
const SCHEDULED_ON_CLAUDE_LOGIN: &str =
    "A scheduled exploration runs on the organization's key: an exploration on your Claude subscription is started by you, on your desktop app";
/// The give-back (TEAM-156) that fails a job instead of queueing it again, the third: a sign-in whose
/// limit keeps coming back does not hold the job forever.
const MAX_RELEASES: i64 = 3;
const NOT_RELEASABLE: &str =
    "Only an exploration on its requester's own sign-in, or tests verified on their Claude subscription, are given back: any other job is finished, with the reason when it failed";
const RELEASED_WITH_REPORT: &str = "The report of this exploration, or of this batch of tests, has arrived: finish the job instead of giving it back";
const NO_RELEASE_REASON: &str = "\"reason\" is required: why the runner gives the job back";
const BAD_RELEASE_UNTIL: &str = "\"until\" is a time like 2026-12-19T09:20:00Z: when the job can be taken again";
const JOBS_SHOWN: i64 = 20;
const MAX_JOBS_SHOWN: i64 = 100;

type Reply<T> = ApiResult<Json<T>>;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/jobs", get(list_jobs).post(request_job))
        .route("/jobs/claim", post(claim_job))
        .route("/jobs/{id}", get(job_detail).patch(patch_job))
        .route("/jobs/{id}/cancel", post(cancel_job))
        .route("/jobs/{id}/log", post(append_log))
        .route("/jobs/{id}/finish", post(finish_job))
        .route("/jobs/{id}/release", post(release_job))
}

/// What somebody asks for when they queue a job; what is left out comes from the project's settings.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NewJob {
    /// Run the suite (the default), only list its tests, or explore the app.
    pub kind: E2eJobKind,
    /// What an exploration is to find out, in a sentence or a few; required for `explore`, and
    /// only taken for it.
    pub goal: Option<String>,
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    /// The branch `ref` was taken from, when `ref` is the commit it pointed at: shown with
    /// the job, and given to the run its report makes.
    pub branch: Option<String>,
    /// Test files or a `--grep` pattern, as typed.
    pub filter: Option<String>,
    /// The folder of the suite to run, as a listing found it ("" for the root); only for a run.
    pub suite: Option<String>,
    pub video: Option<String>,
    pub trace: Option<String>,
    /// The scheduled task this job runs for, when the schedule started it.
    pub task_id: Option<Id>,
    /// The id of the runner the job is sent to; any runner that fits when left out.
    pub on_runner: Option<String>,
    /// The model of the organization's provider an exploration asks for (TEAM-27); its default
    /// when left out. Only taken for `explore`.
    pub model: Option<String>,
    /// The session an exploration starts signed in as; only taken for `explore`.
    pub session: Option<String>,
    /// An exploration without the knowledge of earlier runs (TEAM-29, `brief`): its runner is handed
    /// no brief. Left out: with it. Only taken for `explore`.
    pub without_brief: bool,
    /// The steps an exploration takes at most (TEAM-133, `e2e explore --max-steps`, 1 to 100); left
    /// out: e2e's default, 8. Only taken for `explore`.
    pub max_steps: Option<i64>,
    /// An exploration's time limit in ms (TEAM-133, `e2e explore --timeout`, 180000 to 7200000); left
    /// out: e2e's default, 600000. Only taken for `explore`.
    pub timeout_ms: Option<i64>,
    /// Whose model an exploration runs on (TEAM-134): "org" (left out: the same), the organization's;
    /// "codex-login", the requester's own Codex (ChatGPT) sign-in, held by their desktop app, which
    /// `on_runner` must name; or "claude-login", the requester's own Claude subscription, the Claude
    /// Code login of their desktop app, which `on_runner` must name the same way (TEAM-157). `model` is
    /// then a Codex model id (`DEFAULT_CODEX_MODEL` when left out) or a Claude one
    /// (`DEFAULT_CLAUDE_MODEL`), and nothing of the organization's goes with the job. Only taken for
    /// `explore`.
    pub model_source: Option<String>,
}

const JOB_COLUMNS: &str =
    "j.id, p.key, j.state, j.repo, j.git_ref, j.commit_sha, j.filter, j.video, j.trace, j.requested_by, j.runner_name, j.run_id,
    j.error, j.cancel_requested, j.step, j.created_at, j.started_at, j.finished_at, j.on_runner, j.on_runner_name, j.kind, j.branch, j.suite, j.goal, j.app_url,
    j.model, j.model_provider, j.session, j.source_run_id, j.pull_request_url, j.max_steps, j.timeout_ms, j.model_source,
    j.released_count, j.waiting_reason, j.waiting_until";

fn map_job(row: &Row) -> rusqlite::Result<E2eJob> {
    let state: String = row.get(2)?;

    Ok(E2eJob {
        id: row.get(0)?,
        project_key: row.get(1)?,
        kind: E2eJobKind::parse(&row.get::<_, String>(20)?).unwrap_or_default(),
        state: E2eJobState::parse(&state).unwrap_or(E2eJobState::Failed),
        repo: row.get(3)?,
        git_ref: row.get(4)?,
        branch: row.get(21)?,
        commit: row.get(5)?,
        filter: row.get(6)?,
        goal: row.get(23)?,
        app_url: row.get(24)?,
        model: row.get(25)?,
        model_provider: row.get(26)?,
        model_source: row.get(32)?,
        session: row.get(27)?,
        max_steps: row.get(30)?,
        timeout_ms: row.get(31)?,
        suite: row.get(22)?,
        video: row.get(7)?,
        trace: row.get(8)?,
        requested_by: row.get(9)?,
        on_runner: row.get(18)?,
        on_runner_name: row.get(19)?,
        runner_name: row.get(10)?,
        run_id: row.get(11)?,
        error: row.get(12)?,
        cancel_requested: row.get(13)?,
        step: row.get(14)?,
        created_at: row.get(15)?,
        started_at: row.get(16)?,
        finished_at: row.get(17)?,
        source_run_id: row.get(28)?,
        pull_request_url: row.get(29)?,
        released_count: row.get(33)?,
        waiting_reason: row.get(34)?,
        waiting_until: row.get(35)?,
    })
}

/// A job with what the routes need to decide about it: its project, which runner claimed it, and whose token
/// it did so with (none for a runner's own credential).
pub(crate) struct Held {
    pub(crate) job: E2eJob,
    pub(crate) project_id: Id,
    runner_id: Option<String>,
    runner_user_id: Option<Id>,
}

pub(crate) fn held(connection: &Connection, id: Id) -> ApiResult<Held> {
    query_one(
        connection,
        &format!("SELECT {JOB_COLUMNS}, j.project_id, j.runner_id, j.runner_user_id FROM e2e_job j JOIN project p ON p.id = j.project_id WHERE j.id = ?1"),
        [id],
        |row| Ok(Held { job: map_job(row)?, project_id: row.get(36)?, runner_id: row.get(37)?, runner_user_id: row.get(38)? }),
    )?
    .ok_or_else(|| ApiError::not_found("Job"))
}

pub(crate) fn job_by_id(connection: &Connection, id: Id) -> ApiResult<E2eJob> {
    held(connection, id).map(|held| held.job)
}

pub(crate) fn announce(tx: &Tx, project_id: Id, job_id: Id, state: E2eJobState) -> ApiResult<()> {
    tx.emit("e2e.job", Some(project_id), None, json!({ "jobId": job_id, "state": state.as_str() }))
}

pub(crate) fn tidy(text: Option<&str>, max_chars: usize) -> Option<String> {
    text.map(str::trim).filter(|text| !text.is_empty()).map(|text| text.chars().take(max_chars).collect())
}

/// The page that shows a job.
pub fn job_path(project_key: &str, id: Id) -> String {
    format!("/p/{project_key}/tests/jobs/{id}")
}

/// Queues a job for the project on behalf of `user`, who must be able to edit it. Also the
/// way in for scheduled tasks: `new.task_id` names the task, and the job remembers it. With
/// `new.on_runner` the job waits for that runner and is offered to no other.
pub fn create(tx: &Tx, user: &AuthUser, project_key: &str, new: &NewJob) -> ApiResult<E2eJob> {
    let access = project_access(tx, user, project_key)?;
    access.require_edit()?;

    if new.kind == E2eJobKind::Scenarios {
        return Err(ApiError::bad_request(SCENARIOS_FROM_REPORT));
    }

    if new.kind == E2eJobKind::ScenarioRun {
        return Err(ApiError::bad_request(SCENARIO_RUN_FROM_SCENARIO));
    }

    let settings = settings::load_with_project_repo(tx.app(), tx, access.id)?;
    let repo = settings.repo_to_test().map(str::to_string);

    // An exploration needs only the app: without a repository its runner explores in a suite of its
    // own, and the job has no repository, ref or commit (`docs/e2e-jobs.md` → "Without a suite in
    // the repository"). Everything else checks a repository out.
    if repo.is_none() && new.kind != E2eJobKind::Explore {
        return Err(ApiError::conflict(
            "This project has no repository to test: a project administrator sets it in Project settings → Tests, or connects one in Project settings → Code",
        ));
    }

    let (git_ref, branch) = match repo {
        None => (String::new(), None),
        Some(_) => (
            match tidy(new.git_ref.as_deref(), 200) {
                Some(git_ref) => settings::checked_ref(&git_ref)?,
                None => settings.git_ref.clone(),
            },
            tidy(new.branch.as_deref(), 200).map(|branch| settings::checked_ref(&branch)).transpose()?,
        ),
    };
    // Only a runner that makes a suite of its own takes an exploration that may need one.
    let own_suite = new.kind == E2eJobKind::Explore && settings.may_need_own_suite;
    // A list job lists every test: what is picked from that list is the filter of the run after it.
    // An exploration runs no tests.
    let filter = match new.kind {
        E2eJobKind::Run => tidy(new.filter.as_deref(), 500),
        E2eJobKind::List | E2eJobKind::Explore | E2eJobKind::Scenarios | E2eJobKind::ScenarioRun => None,
    };
    // On the requester's own Codex sign-in (TEAM-134) or Claude subscription (TEAM-157): only an
    // exploration, sent to their desktop app.
    let source = match new.kind {
        E2eJobKind::Explore => checked_model_source(new.model_source.as_deref())?,
        E2eJobKind::Run | E2eJobKind::List | E2eJobKind::Scenarios | E2eJobKind::ScenarioRun => ModelSource::Org,
    };
    let (goal, app_url, model, session, max_steps, timeout_ms) = match new.kind {
        E2eJobKind::Explore => {
            let app_url = crate::settings::app_to_open(&settings, NO_APP_URL)?;
            let goal = checked_goal(new.goal.as_deref().unwrap_or(""))?;
            let session = tidy(new.session.as_deref(), 200).map(|session| checked_session(&session)).transpose()?;
            let max_steps = new.max_steps.map(checked_max_steps).transpose()?;
            let timeout_ms = new.timeout_ms.map(checked_timeout_ms).transpose()?;

            // No exploration at all, on a sign-in neither, while the instance's administrator has
            // turned the organization's AI off; `checked_model` refuses the rest of what they limit.
            hub_app::services::limits::refuse_if_ai_off(tx, user.org)?;

            // A model on a sign-in asks nothing of the organization: no key, no list of its provider's,
            // no cap.
            let model = match source {
                ModelSource::CodexLogin => Some(checked_codex_model(new.model.as_deref())?),
                ModelSource::ClaudeLogin => Some(checked_claude_model(new.model.as_deref())?),
                ModelSource::Org => checked_model(tx, user.org, new.model.as_deref())?,
            };

            (Some(goal), Some(app_url), model, session, max_steps, timeout_ms)
        }
        E2eJobKind::Run | E2eJobKind::List | E2eJobKind::Scenarios | E2eJobKind::ScenarioRun => (None, None, None, None, None, None),
    };

    if filter.as_deref().is_some_and(|filter| filter.chars().any(char::is_control)) {
        return Err(ApiError::bad_request("The filter must be one line: test files, or a --grep pattern"));
    }

    // A run of one suite of a listing; a list job finds every suite.
    let suite = match (new.kind, new.suite.as_deref()) {
        (E2eJobKind::Run, Some(suite)) => Some(settings::checked_directory(suite)?),
        _ => None,
    };

    let mut video = new.video.as_deref().map(settings::checked_video).transpose()?.unwrap_or(settings.video);

    // An exploration is one attempt with no retry, so a retry mode would record nothing
    // (`docs/reference/cli.mdx`, `e2e explore` → `--trace` and `--video`).
    if new.kind == E2eJobKind::Explore && video == E2eVideoMode::OnFirstRetry {
        video = E2eVideoMode::On;
    }

    let trace = new.trace.as_deref().map(settings::checked_trace).transpose()?.unwrap_or(settings.trace);

    let on_runner = tidy(new.on_runner.as_deref(), 200);

    // Only to the requester's own desktop app that holds the sign-in, by name: before `pinnable`, so
    // that each way it does not fit says so. Never from a schedule, which runs with nobody there.
    if source != ModelSource::Org {
        let (scheduled, not_yours) = match source {
            ModelSource::ClaudeLogin => (SCHEDULED_ON_CLAUDE_LOGIN, runners::NOT_YOUR_DESKTOP_FOR_CLAUDE),
            ModelSource::CodexLogin | ModelSource::Org => (SCHEDULED_ON_CODEX_LOGIN, runners::NOT_YOUR_DESKTOP),
        };

        if new.task_id.is_some() {
            return Err(ApiError::bad_request(scheduled));
        }

        let runner_id = on_runner.as_deref().ok_or_else(|| ApiError::bad_request(not_yours))?;
        let why = match source {
            ModelSource::ClaudeLogin => runners::claude_login_runner(tx, user, runner_id)?,
            ModelSource::CodexLogin | ModelSource::Org => runners::codex_login_runner(tx, user, runner_id)?,
        };

        if let Some(why) = why {
            return Err(ApiError::bad_request(why));
        }
    }

    let on_runner_name = on_runner.as_deref().map(|runner_id| runners::pinnable(tx, user, &access, runner_id)).transpose()?;

    // A runner from before suites were found would list or run the folder of the settings; one
    // from before explorations cannot explore.
    if let Some(runner_id) = on_runner.as_deref() {
        if new.kind == E2eJobKind::Explore && !runners::runner_explores(tx, user.org, runner_id)? {
            return Err(ApiError::bad_request(
                "That runner is from an older desktop app or runner: it cannot explore an app. Update it, or leave the job to any runner that fits",
            ));
        }

        if (new.kind == E2eJobKind::List || suite.is_some()) && !runners::runner_finds_suites(tx, user.org, runner_id)? {
            return Err(ApiError::bad_request(
                "That runner is from an older desktop app or runner: it cannot find a branch's suites. Update it, or leave the job to any runner that fits",
            ));
        }

        // A model on a sign-in is not the organization's: the runner explores on its own sign-in.
        if (session.is_some() || (model.is_some() && source == ModelSource::Org)) && !runners::runner_takes_org_model(tx, user.org, runner_id)? {
            return Err(ApiError::bad_request(
                "That runner is from an older desktop app or runner: it cannot start signed in or use the organization's model. Update it, or leave the job to any runner that fits",
            ));
        }

        if (max_steps.is_some() || timeout_ms.is_some()) && !runners::runner_takes_explore_budgets(tx, user.org, runner_id)? {
            return Err(ApiError::bad_request(
                "That runner is from an older desktop app or runner: it cannot set an exploration's steps or time limit. Update it, or leave the job to any runner that fits",
            ));
        }

        if own_suite {
            refuse_without_own_suite(tx, user.org, runner_id)?;
        }
    }

    tx.execute(
        "INSERT INTO e2e_job (project_id, state, repo, git_ref, filter, video, trace, requested_by, task_id, on_runner, on_runner_name, created_at, kind, branch, suite,
                             goal, app_url, model, session, own_suite, without_brief, max_steps, timeout_ms, model_source, confined)
         VALUES (?1, 'queued', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
        rusqlite::params![
            access.id,
            repo.unwrap_or_default(),
            git_ref,
            filter,
            video.as_str(),
            trace.as_str(),
            user.id,
            new.task_id,
            on_runner,
            on_runner_name,
            &tx.now,
            new.kind.as_str(),
            branch,
            suite,
            goal,
            app_url,
            model,
            session,
            own_suite,
            new.kind == E2eJobKind::Explore && new.without_brief,
            max_steps,
            timeout_ms,
            source.stored(),
            user.confined
        ],
    )?;
    let id = tx.last_insert_rowid();
    announce(tx, access.id, id, E2eJobState::Queued)?;

    job_by_id(tx, id)
}

/// Whether anything shows that repository `repo` of the project has an e2e suite: a listing of its
/// tests, a test reported from a job of it that is neither an exploration's (its virtual file
/// `explore`) nor a setup (the name of its file, as `report::is_setup_file` tells it), or a job of it
/// that succeeded without a suite of the runner's own (every one from before TEAM-24 did; one that
/// may have needed it counts when its runner said it found the repository's after all,
/// `e2e_job.repo_suite`). Each sign counts only for the repository its job checked out: a project
/// pointed at another repository knows nothing of that one's suite yet, and a report posted
/// without a job (from CI) names no repository, so it does not count. Without a sign, an
/// exploration or a `scenarios` job may need a suite the runner makes itself, and goes only to a
/// runner that can (`e2e_job.own_suite`). A runner that finds the repository's suite after all runs that one; a
/// repository whose suite was taken away after it was listed fails on a runner from before TEAM-24
/// as it did before.
pub(crate) fn known_suite(connection: &Connection, project_id: Id, repo: &str) -> ApiResult<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM e2e_catalog c JOIN e2e_job j ON j.id = c.job_id WHERE c.project_id = ?1 AND j.repo = ?2 COLLATE NOCASE)
             OR EXISTS (SELECT 1 FROM e2e_job j JOIN e2e_result r ON r.run_id = j.run_id JOIN e2e_test t ON t.id = r.test_id
                        WHERE j.project_id = ?1 AND j.repo = ?2 COLLATE NOCASE AND (j.own_suite = 0 OR j.repo_suite = 1) AND j.scenario_scaffold = 0 AND t.file <> 'explore'
                        AND replace(t.file, rtrim(t.file, replace(t.file, '/', '')), '') NOT LIKE '%.setup.%')
             OR EXISTS (SELECT 1 FROM e2e_job WHERE project_id = ?1 AND state = 'succeeded' AND repo = ?2 COLLATE NOCASE AND (own_suite = 0 OR repo_suite = 1) AND scenario_scaffold = 0)",
        rusqlite::params![project_id, repo],
        |row| row.get(0),
    )?)
}

/// Refuses to send a job that may need a suite of the runner's own to the runner `runner_id` when it
/// cannot make one: it would fail for want of a suite.
pub(crate) fn refuse_without_own_suite(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<()> {
    match runners::runner_makes_own_suite(connection, org_id, runner_id)? {
        true => Ok(()),
        false => Err(ApiError::bad_request(
            "That runner is from an older desktop app or runner: it cannot test this project without an e2e suite in its repository. Update it, or leave the job to any runner that fits",
        )),
    }
}

/// The goal of an exploration as typed: some text, at most `MAX_GOAL_CHARS`, that `e2e explore`
/// cannot take for one of its options. Lines are kept; other control characters are not.
fn checked_goal(text: &str) -> ApiResult<String> {
    let kept: String = text.chars().filter(|character| !character.is_control() || *character == '\n').collect();
    let goal = kept.trim();

    if goal.is_empty() {
        return Err(ApiError::bad_request("Say what the exploration is to find out: a goal in a sentence or a few"));
    }

    if goal.chars().count() > MAX_GOAL_CHARS {
        return Err(ApiError::bad_request(format!("The goal of an exploration can be at most {MAX_GOAL_CHARS} characters")));
    }

    if goal.starts_with('-') {
        return Err(ApiError::bad_request("The goal of an exploration cannot start with -"));
    }

    Ok(goal.to_string())
}

/// The session of an exploration as typed: a name `e2e explore --session` takes, which no option
/// can pass for.
fn checked_session(text: &str) -> ApiResult<String> {
    let fits = text.chars().count() <= MAX_SESSION_CHARS
        && text.chars().next().is_some_and(|first| first.is_ascii_alphanumeric())
        && text.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'));

    if !fits {
        return Err(ApiError::bad_request(BAD_SESSION));
    }

    Ok(text.to_string())
}

/// The steps an exploration takes at most, as `e2e explore --max-steps` takes them.
fn checked_max_steps(steps: i64) -> ApiResult<i64> {
    match EXPLORE_STEPS.contains(&steps) {
        true => Ok(steps),
        false => Err(ApiError::bad_request(BAD_STEPS)),
    }
}

/// An exploration's time limit in ms, as `e2e explore --timeout` takes it.
fn checked_timeout_ms(ms: i64) -> ApiResult<i64> {
    match EXPLORE_TIMEOUT_MS.contains(&ms) {
        true => Ok(ms),
        false => Err(ApiError::bad_request(BAD_TIMEOUT)),
    }
}

/// Whose model an exploration runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelSource {
    /// The organization's, as before (or the suite's own).
    Org,
    /// Its requester's own Codex (ChatGPT) sign-in (TEAM-134).
    CodexLogin,
    /// Its requester's own Claude subscription (TEAM-157).
    ClaudeLogin,
}

impl ModelSource {
    /// As `model_source` keeps it: nothing for the organization's.
    fn stored(self) -> Option<&'static str> {
        match self {
            ModelSource::Org => None,
            ModelSource::CodexLogin => Some(CODEX_LOGIN),
            ModelSource::ClaudeLogin => Some(CLAUDE_LOGIN),
        }
    }
}

/// Whose model an exploration runs on: "codex-login", its requester's own Codex sign-in (TEAM-134);
/// "claude-login", their own Claude subscription (TEAM-157); "org", or nothing, the organization's
/// model, as before.
fn checked_model_source(source: Option<&str>) -> ApiResult<ModelSource> {
    match source.map(str::trim) {
        None | Some("" | "org") => Ok(ModelSource::Org),
        Some(CODEX_LOGIN) => Ok(ModelSource::CodexLogin),
        Some(CLAUDE_LOGIN) => Ok(ModelSource::ClaudeLogin),
        Some(_) => Err(ApiError::bad_request(BAD_MODEL_SOURCE)),
    }
}

/// The Codex model an exploration on the requester's sign-in names, as `chatgpt(model)` of e2e takes
/// it (TEAM-134): an id such as gpt-6.3-astra, `DEFAULT_CODEX_MODEL` when none is named. Not checked
/// against any list: the plan of the person's ChatGPT account decides what it serves, and the
/// organization's provider has nothing to do with it.
fn checked_codex_model(named: Option<&str>) -> ApiResult<String> {
    checked_sign_in_model(named, DEFAULT_CODEX_MODEL, BAD_CODEX_MODEL)
}

/// The Claude model an exploration on the requester's Claude subscription names, as Claude Code takes
/// it (TEAM-157): an id such as claude-sonnet-5-5, `DEFAULT_CLAUDE_MODEL` when none is named. Not
/// checked against any list either: the person's subscription decides what it serves.
pub(crate) fn checked_claude_model(named: Option<&str>) -> ApiResult<String> {
    checked_sign_in_model(named, DEFAULT_CLAUDE_MODEL, BAD_CLAUDE_MODEL)
}

/// A model id on a sign-in, `^[a-z][a-z0-9.-]{0,63}$`: nothing an option, a path or another
/// provider's id could pass for. `default` when none is named; `refused` says what fits.
fn checked_sign_in_model(named: Option<&str>, default: &str, refused: &'static str) -> ApiResult<String> {
    let Some(model) = named.map(str::trim).filter(|model| !model.is_empty()) else { return Ok(default.to_string()) };
    let fits = model.chars().count() <= MAX_SIGN_IN_MODEL_CHARS
        && model.chars().next().is_some_and(|first| first.is_ascii_lowercase())
        && model.chars().all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || matches!(character, '.' | '-'));

    match fits {
        true => Ok(model.to_string()),
        false => Err(ApiError::bad_request(refused)),
    }
}

/// The activity whose provider and model an owner may set apart from the organization's default
/// (`App::org_model_for`, TEAM-12): every job handed the organization's model goes by it (an
/// exploration, the tests made from one, a scenario's run), so the model checked when a job is
/// asked for is the one its runner is handed.
pub(crate) const MODEL_ACTIVITY: &str = "explore";

/// The model an exploration names, checked against the organization's model for explorations
/// (`App::org_model_for`):
/// one of its provider's models, where that list is known, and only when there is a key to ask it
/// with. None leaves it to the provider's default, or to the suite when there is no key. An
/// organization that has spent its month's budget starts no exploration with its key.
pub(crate) fn checked_model(tx: &Tx, org_id: Id, named: Option<&str>) -> ApiResult<Option<String>> {
    let named = tidy(named, 200);
    let Some(org) = tx.app().org_model_for(tx, org_id, MODEL_ACTIVITY)? else {
        return match named {
            Some(_) => Err(ApiError::bad_request(NO_MODEL_KEY)),
            None => Ok(None),
        };
    };

    if org.api_key.is_none() {
        return match named {
            Some(_) => Err(ApiError::bad_request(NO_MODEL_KEY)),
            None => Ok(None),
        };
    }

    if org.cap_reached {
        return Err(ApiError::conflict(MODEL_CAP_REACHED));
    }

    match named {
        Some(model) if model.chars().any(char::is_control) || (!org.models.is_empty() && !org.knows(&model)) => Err(ApiError::bad_request(
            format!("{model} is not one of the models of {}, the organization's provider: pick one of them, or leave the model out for its default", org.provider_name),
        )),
        named => Ok(named),
    }
}

/// Ends a job: every way a job stops being queued, claimed or running comes through here.
pub(crate) fn end(tx: &Tx, held: &Held, state: E2eJobState, error: Option<&str>) -> ApiResult<()> {
    charge_unreported(tx, held.job.id)?;

    tx.execute(
        "UPDATE e2e_job SET state = ?1, error = coalesce(?2, error), finished_at = ?3, step = NULL WHERE id = ?4",
        (state.as_str(), error, &tx.now, held.job.id),
    )?;

    // A scenario's run with an expected result and no report has no downloaded file to compare.
    crate::result_check::job_ended(tx, held.job.id)?;

    // A job that a scheduled task started is that task's attempt: the schedule hears how it ended.
    crate::scheduled::ended(tx, &job_by_id(tx, held.job.id)?, state, error)?;

    announce(tx, held.project_id, held.job.id, state)
}

/// A project's jobs, newest first.
pub fn project_jobs(connection: &Connection, project_id: Id, limit: i64) -> ApiResult<Vec<E2eJob>> {
    query_all(
        connection,
        &format!("SELECT {JOB_COLUMNS} FROM e2e_job j JOIN project p ON p.id = j.project_id WHERE j.project_id = ?1 ORDER BY j.id DESC LIMIT ?2"),
        (project_id, limit),
        map_job,
    )
}

/// The Tests panel pages finished jobs only. Its first page also includes every live job,
/// even if the runner took it before a large batch was queued. Successful listings are
/// already in the run dialog. Select both sets in one snapshot as jobs may finish mid-read.
fn panel_jobs(connection: &Connection, project_id: Id, limit: i64, before: Option<Id>) -> ApiResult<Vec<E2eJob>> {
    query_all(
        connection,
        &format!(
            "WITH history AS (
                 SELECT id FROM e2e_job WHERE project_id = ?1 AND (?3 IS NULL OR id < ?3)
                 AND state IN ('succeeded', 'failed', 'cancelled') AND NOT (kind = 'list' AND state = 'succeeded')
                 ORDER BY id DESC LIMIT ?2
             ), visible AS (
                 SELECT id FROM history UNION ALL
                 SELECT id FROM e2e_job WHERE project_id = ?1 AND ?3 IS NULL AND state IN ('claimed', 'running', 'queued')
             )
             SELECT {JOB_COLUMNS} FROM visible v JOIN e2e_job j ON j.id = v.id JOIN project p ON p.id = j.project_id ORDER BY j.id DESC"
        ),
        (project_id, limit, before),
        map_job,
    )
}

pub(crate) fn minutes_ago(minutes: i64) -> String {
    (Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Fails the claimed and running jobs whose runner has gone quiet, and at once those that a runner
/// gone for good took or was sent by name. Cheap when there are none, so reads call it before they
/// answer, and the module's background thread calls it for the jobs nobody is looking at.
pub fn fail_stale(app: &App) -> ApiResult<()> {
    let quiet_since = minutes_ago(RUNNER_QUIET_MINUTES);
    let stale = |connection: &Connection| {
        query_all(
            connection,
            &format!(
                "SELECT id, 0 FROM e2e_job WHERE state IN ('claimed', 'running') AND coalesce(heard_at, started_at, created_at) < ?1
                 UNION ALL SELECT j.id, 1 FROM e2e_job j JOIN project p ON p.id = j.project_id JOIN e2e_runner n ON n.org_id = p.org_id AND n.id = coalesce(j.runner_id, j.on_runner)
                 WHERE j.state IN ('queued', 'claimed', 'running') AND {GONE} ORDER BY 1, 2 DESC"
            ),
            [&quiet_since],
            |row| Ok((row.get::<_, Id>(0)?, row.get::<_, bool>(1)?)),
        )
    };

    if app.read(stale)?.is_empty() {
        return Ok(());
    }

    app.write(Actor::system("Tests"), |tx| {
        for (id, gone) in stale(tx)? {
            let held = held(tx, id)?;

            // One both quiet and gone is there twice, with the runner that is gone first.
            if !held.job.state.ended() {
                end(tx, &held, E2eJobState::Failed, Some(if gone { RUNNER_REVOKED } else { RUNNER_GONE }))?;
            }
        }

        Ok(())
    })
}

/// The job for a caller who may see its project; a job of a project they cannot see does not exist.
fn visible(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<(Held, hub_app::access::ProjectAccess)> {
    let held = held(connection, id)?;
    let access = project_access_by_id(connection, user, held.project_id).map_err(|_| ApiError::not_found("Job"))?;

    Ok((held, access))
}

/// The job for the runner that claimed it, while it can still be written to.
pub(crate) fn for_its_runner(tx: &Tx, user: &AuthUser, id: Id) -> ApiResult<Held> {
    let (held, access) = visible(tx, user, id)?;
    access.require_edit()?;

    if !user.holds(held.runner_id.as_deref(), held.runner_user_id) {
        return Err(ApiError::forbidden("Only the runner that claimed this job can write to it"));
    }

    Ok(held)
}

pub(crate) fn still_open(held: &Held) -> ApiResult<()> {
    if held.job.state.ended() {
        return Err(ApiError::conflict(format!("This job has ended ({})", held.job.state.as_str())));
    }

    Ok(())
}

pub(crate) fn heard(tx: &Tx, job_id: Id) -> ApiResult<()> {
    tx.execute("UPDATE e2e_job SET heard_at = ?1 WHERE id = ?2", (&tx.now, job_id))?;

    Ok(())
}

#[derive(Deserialize)]
struct Shown {
    limit: Option<i64>,
    #[serde(default)]
    panel: bool,
    before: Option<Id>,
}

async fn list_jobs(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Query(shown): Query<Shown>) -> Reply<Vec<E2eJob>> {
    app.run(move |app| {
        fail_stale(app)?;

        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;

            let limit = shown.limit.unwrap_or(JOBS_SHOWN).clamp(1, MAX_JOBS_SHOWN);
            if shown.panel {
                panel_jobs(connection, access.id, limit, shown.before)
            } else {
                project_jobs(connection, access.id, limit)
            }
        })
    })
    .await
    .map(Json)
}

async fn request_job(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(new): Json<NewJob>) -> Reply<E2eJob> {
    app.run(move |app| app.write(user.actor(), |tx| create(tx, &user, &key, &new))).await.map(Json)
}

#[derive(Deserialize)]
struct After {
    after: Option<i64>,
}

async fn job_detail(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Query(after): Query<After>) -> Reply<E2eJobDetail> {
    app.run(move |app| {
        fail_stale(app)?;

        app.read(|connection| {
            let (held, _) = visible(connection, &user, id)?;
            let log = query_all(
                connection,
                "SELECT seq, text FROM e2e_job_log WHERE job_id = ?1 AND seq > ?2 ORDER BY seq",
                (id, after.after.unwrap_or(0)),
                |row| Ok(E2eLogLine { seq: row.get(0)?, text: row.get(1)? }),
            )?;
            let oldest: Option<i64> = connection.query_row("SELECT min(seq) FROM e2e_job_log WHERE job_id = ?1", [id], |row| row.get(0))?;

            Ok(E2eJobDetail { job: held.job, log, log_truncated: oldest.is_some_and(|oldest| oldest > 1) })
        })
    })
    .await
    .map(Json)
}

/// A queued job is cancelled at once. One a runner holds is marked, and ends when the runner
/// next writes to it and so learns that it should stop.
async fn cancel_job(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eJob> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let (held, access) = visible(tx, &user, id)?;
            access.require_edit()?;
            call_off(tx, &held)?;

            job_by_id(tx, id)
        })
    })
    .await
    .map(Json)
}

fn call_off(tx: &Tx, held: &Held) -> ApiResult<()> {
    match held.job.state {
        E2eJobState::Queued => end(tx, held, E2eJobState::Cancelled, None),
        E2eJobState::Claimed | E2eJobState::Running if !held.job.cancel_requested => {
            tx.execute("UPDATE e2e_job SET cancel_requested = 1 WHERE id = ?1", [held.job.id])?;
            announce(tx, held.project_id, held.job.id, held.job.state)
        }
        _ => Ok(()),
    }
}

/// Cancels every job `user_id` asked for that is not over: their account is being deleted.
pub fn call_off_all(tx: &Tx, user_id: Id) -> ApiResult<()> {
    let open: Vec<Id> =
        query_all(tx, "SELECT id FROM e2e_job WHERE requested_by = ?1 AND state IN ('queued', 'claimed', 'running') ORDER BY id", [user_id], |row| row.get(0))?;

    open.into_iter().try_for_each(|id| call_off(tx, &held(tx, id)?))
}

/// A runner asking for a job. Each time it asks it also says it is there, and what it is.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claim {
    runner_id: String,
    #[serde(default)]
    runner_name: Option<String>,
    /// Project keys the runner works for; every project its person can edit when left out.
    #[serde(default)]
    projects: Option<Vec<String>>,
    /// Somebody's computer with the person at it; false for a service. True when left out.
    #[serde(default)]
    interactive: Option<bool>,
    #[serde(default)]
    version: Option<String>,
    /// Take only jobs sent to this runner by name.
    #[serde(default)]
    pinned_only: bool,
    /// The team's runner (`docs/runners.md`): it works on anyone's job with that person's keys.
    #[serde(default)]
    shared: bool,
    /// The kinds of job it can do ("run", "list"). A runner that leaves this out only runs
    /// the suite, and is never handed a list job, which it would take for a run of everything.
    #[serde(default)]
    kinds: Option<Vec<String>>,
    /// Until when the desktop app's Codex (ChatGPT) sign-in is at its usage limit (TEAM-156, RFC 3339):
    /// meanwhile it names no "explore-codex-login", and explorations sent to it on that sign-in wait.
    #[serde(default)]
    codex_limited_until: Option<String>,
}

/// What a runner is handed with a job: how to run the suite, secret values included, and the
/// logins and passwords of the project's test accounts as `E2E_USER_<NAME>_*` among them
/// (`settings::account_variables`). The one place those leave the server.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunnerSettings {
    #[serde(flatten)]
    settings: E2eSettings,
    secrets: std::collections::BTreeMap<String, String>,
    /// No install command is set: the runner picks one from the lockfile where it installs.
    /// `installCommand` is then "npm ci", for a runner too old to pick.
    install_auto: bool,
}

/// What the runner that claimed a job clones with, for that job only (`docs/runners.md`): the
/// requester's own GitHub token on their own runner that is not shared, otherwise, and whenever a
/// confined session (`AuthUser::confined`) asked for the job or claimed it, a token for the job's
/// repository alone. Either may expire (`githubTokenExpiresAt`). Made when the
/// claim is answered and kept nowhere else.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Credentials {
    #[serde(rename = "githubToken")]
    token: String,
    #[serde(rename = "githubTokenExpiresAt", skip_serializing_if = "Option::is_none")]
    token_expires_at: Option<String>,
    /// Where the job's repository is cloned from: the runner is not set up with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    git_base: Option<String>,
}

const NOT_LINKED: &str = "This test job is on your own runner, which works on GitHub as you, but your GitHub account is not linked; link it in Settings → Profile, then run the tests again";

/// It may ask GitHub, so it is never called inside a write. The requester's token goes only to
/// a runner of theirs that is not shared: never to somebody else's machine, nor to whoever signs
/// people in to one organization, which their GitHub account is not limited to. An error means the
/// runner can get nothing to clone with: the caller ends the job.
fn credentials(app: &App, project_id: Id, job: &E2eJob, runner: &Presence, user: &AuthUser) -> ApiResult<Credentials> {
    let asked_by_confined = || app.read(|connection| Ok(connection.query_row("SELECT confined FROM e2e_job WHERE id = ?1", [job.id], |row| row.get::<_, bool>(0))?));
    let (token, token_expires_at) = if !runner.shared && user.id == job.requested_by && !user.confined && !asked_by_confined()? {
        let token = app.user_token(job.requested_by)?.ok_or_else(|| ApiError::conflict(NOT_LINKED))?;

        (token.token, token.expires_at)
    } else {
        let token = app.repository_token(project_id, &job.repo)?.ok_or_else(|| {
            ApiError::conflict(format!(
                "No GitHub App installation reaches {} in this project, so the runner gets nothing to clone it with; connect the repository through the GitHub App, then run the tests again",
                job.repo
            ))
        })?;

        (token.token, Some(token.expires_at))
    };

    let git_base = app.git_base(project_id).unwrap_or_else(|error| {
        tracing::warn!("no git address for test job {}: {}", job.id, error.message);
        None
    });

    Ok(Credentials { token, token_expires_at, git_base })
}

#[derive(Serialize)]
struct Claimed {
    job: E2eJob,
    settings: RunnerSettings,
    /// Only for a runner nobody sits at: somebody's computer works with their own git sign-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    credentials: Option<Credentials>,
    /// Only for an exploration, and for the tests made from one: the organization's model and key
    /// (TEAM-27), null when none is set; the runner then leaves the model to the suite.
    #[serde(skip_serializing_if = "Handed::is_not_taken")]
    model: Handed,
    /// Only for a `scenarios` job: the files of tests it verifies (TEAM-30).
    #[serde(skip_serializing_if = "Option::is_none")]
    scenarios: Option<crate::scenarios::ClaimedScenarios>,
    /// Only for an exploration and a `scenarios` job: team-hub's own suite, which the runner makes
    /// when it finds no suite in the repository, or has no repository to check out (TEAM-24). For a
    /// scenario's run (TEAM-84), the suite it always runs in, with the scenario's test among its files.
    #[serde(skip_serializing_if = "Option::is_none")]
    scaffold: Option<crate::scaffold::Scaffold>,
    /// Only for a scenario's run whose upload steps use test files (TEAM-89): each file, as it was
    /// when the run was queued, which the runner downloads to `fixtures/<name>` of the suite
    /// (`GET /jobs/{id}/test-files/{fileId}`) and checks by its size and SHA-256.
    #[serde(rename = "testFiles", skip_serializing_if = "Vec::is_empty")]
    test_files: Vec<crate::test_files::HandedTestFile>,
    /// Only for an exploration whose runner names "explore-brief", unless it was asked without it:
    /// what earlier runs of the project left (TEAM-29, `brief`), which the runner puts in
    /// `agents.default.system` of the config it explores with. Never added to the goal.
    #[serde(skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
    /// What one file of the run, and its files together, may take in the job's project (`limits`),
    /// so that the runner leaves out what the server would refuse rather than send it. A runner from
    /// before these were handed keeps its own 200 MB and 2 GB.
    #[serde(rename = "artifactLimits")]
    artifact_limits: crate::types::E2eArtifactLimits,
}

/// The model the runner of an exploration, or of the tests made from one, is handed with the job,
/// or that there is none; nothing at all for another kind of job.
#[derive(Serialize)]
#[serde(untagged)]
enum Handed {
    NotTaken,
    Model(Option<RunnerModel>),
}

impl Handed {
    fn is_not_taken(&self) -> bool {
        matches!(self, Self::NotTaken)
    }
}

/// The organization's model as the runner of an exploration gets it (`docs/e2e-jobs.md` →
/// "Exploring the app"), the key included: made when the claim is answered, kept nowhere else,
/// and in no answer but the claim's.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunnerModel {
    provider: String,
    provider_name: String,
    /// `messages` or `chat` (`hub_app::OrgModel::wire`).
    wire: &'static str,
    api_url: String,
    model: String,
    api_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_role: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens_field: Option<&'static str>,
}

/// The organization's model and key for the exploration (or `scenarios`) `job` that `runner` claimed, when an
/// owner set a key: written down with the job and in the audit log (the key named, never shown).
/// A month whose budget is spent hands nothing: the error says so, and the caller ends the job.
fn hand_model(app: &App, user: &AuthUser, runner: &Presence, project_id: Id, job: &E2eJob) -> ApiResult<Option<RunnerModel>> {
    app.write(user.actor(), |tx| {
        let org_id = hub_app::services::orgs::project_org(tx, project_id)?;
        let Some(org) = tx.app().org_model_for(tx, org_id, MODEL_ACTIVITY)? else { return Ok(None) };
        let Some(api_key) = org.api_key.clone() else { return Ok(None) };

        if org.cap_reached {
            return Err(ApiError::conflict(MODEL_CAP_REACHED));
        }

        // A model named before the owner chose another provider is not this one's: its default then.
        let model = org.model_for(job.model.as_deref());

        tx.execute("UPDATE e2e_job SET model = ?1, model_provider = ?2 WHERE id = ?3", (&model, &org.provider, job.id))?;
        let target = Target { project: Some(job.project_key.clone()), ..Target::new("e2e_job", Some(job.id), format!("{} model key → {}", org.provider_name, runner.name)) };
        tx.audit(
            org_id,
            AuditKind::SecretHanded,
            target,
            json!({ "secret": "model key", "provider": org.provider, "model": model, "jobId": job.id, "runner": runner.name, "runnerId": runner.id }),
        )?;

        Ok(Some(RunnerModel {
            provider: org.provider,
            provider_name: org.provider_name,
            wire: org.wire,
            api_url: org.api_url,
            model,
            api_key,
            system_role: org.system_role,
            max_tokens_field: org.max_tokens_field,
        }))
    })
}

/// A queued job as `next_for` weighs it: what it is, and what it asks of the runner that takes it.
struct Queued {
    id: Id,
    project_id: Id,
    key: String,
    kind: String,
    one_suite: bool,
    asks_org_model: bool,
    own_suite: bool,
    files: bool,
    budgets: bool,
    /// On its requester's own sign-in: "codex-login" (TEAM-134) or "claude-login" (TEAM-157).
    model_source: Option<String>,
    /// Sent to this runner by name.
    pinned_here: bool,
    requested_by: Id,
}

/// The job this runner takes next, in a project its person may edit (and that it names,
/// when it names any): one sent to it by name before an older one anybody may take, and
/// never one sent to another runner. A job of somebody who has left the organization, is switched
/// off there, or whom the instance's administrator suspended waits: no runner is given the project's
/// secrets and the organization's model key for work in their name. So does one asked for in a session of
/// the organization's identity provider once that is gone (`sso::still_lets_in`).
fn next_for(tx: &Tx, user: &AuthUser, runner: &Presence) -> ApiResult<Option<(Id, Id)>> {
    let let_in = sso::still_lets_in(tx.app(), "j", "confined");
    let queued: Vec<Queued> = query_all(
        tx,
        &format!(
            "SELECT j.id, j.project_id, p.key, j.kind, j.suite IS NOT NULL,
                    j.session IS NOT NULL OR (j.model IS NOT NULL AND (j.model_source IS NULL OR j.model_source NOT IN ('codex-login', 'claude-login'))), j.own_suite,
                    EXISTS (SELECT 1 FROM e2e_job_test_file f WHERE f.job_id = j.id), j.max_steps IS NOT NULL OR j.timeout_ms IS NOT NULL,
                    j.model_source, j.on_runner IS ?1, j.requested_by
             FROM e2e_job j JOIN project p ON p.id = j.project_id
             WHERE j.state = 'queued' AND (j.on_runner = ?1 OR (j.on_runner IS NULL AND NOT ?2))
               AND j.requested_by IN (SELECT m.user_id FROM org_member m JOIN user u ON u.id = m.user_id WHERE m.org_id = p.org_id AND m.active = 1 AND u.active = 1)
               AND {let_in}
             ORDER BY j.on_runner IS NULL, j.id"
        ),
        (&runner.id, runner.pinned_only),
        |row| {
            Ok(Queued {
                id: row.get(0)?,
                project_id: row.get(1)?,
                key: row.get(2)?,
                kind: row.get(3)?,
                one_suite: row.get(4)?,
                asks_org_model: row.get(5)?,
                own_suite: row.get(6)?,
                files: row.get(7)?,
                budgets: row.get(8)?,
                model_source: row.get(9)?,
                pinned_here: row.get(10)?,
                requested_by: row.get(11)?,
            })
        },
    )?;

    Ok(queued
        .into_iter()
        .filter(|job| runner.kinds.contains(&job.kind))
        // A list job, and a run of one suite, only for a runner that finds suites itself: an
        // older one would list or run the folder of the settings.
        .filter(|job| !(job.kind == "list" || job.one_suite) || runners::finds_suites(&runner.kinds))
        // An exploration that names a session or a model of the organization's only for a runner that
        // takes them: an older one would explore signed out, with the suite's own model.
        .filter(|job| !job.asks_org_model || runners::takes_org_model(&runner.kinds))
        // A job that may need a suite of the runner's own only for a runner that makes one: an older
        // one would fail it for want of a suite in the repository, or of a repository.
        .filter(|job| !job.own_suite || runners::makes_own_suite(&runner.kinds))
        // A scenario's run with test files only for a runner that downloads them (TEAM-89): an older
        // one would run its upload steps with nothing to upload.
        .filter(|job| !job.files || runners::takes_scenario_files(&runner.kinds))
        // An exploration with steps or a time limit of its own only for a runner that passes them on
        // (TEAM-133): an older one would explore with e2e's defaults, 8 steps and 10 minutes.
        .filter(|job| !job.budgets || runners::takes_explore_budgets(&runner.kinds))
        // An exploration on its requester's own Codex sign-in only for the desktop app it was sent to,
        // when that is the requester's own computer and holds a sign-in now (TEAM-134): nobody else's
        // runner, no service and no shared runner. One signed out leaves it queued until it signs in.
        // The same for one on their Claude subscription (TEAM-157), whose app names that instead: a
        // Codex sign-in does not carry a Claude job, nor the other way round. And for the tests made from
        // an exploration verified on that subscription (TEAM-163).
        // The requester and shared checks are defence in depth: the query takes only jobs pinned to this
        // runner id, `runners::seen` refuses an id of somebody else's runner and a shared runner with
        // somebody at it.
        .filter(|job| {
            let holds_it = match (job.model_source.as_deref(), job.kind.as_str()) {
                // The tests made from an exploration on it (TEAM-163) only for an app that verifies on it:
                // one from before would verify them with no model and leave every one out.
                (Some(CLAUDE_LOGIN), "scenarios") => runners::verifies_on_claude_login(&runner.kinds),
                (Some(CODEX_LOGIN), _) => runners::explores_on_codex_login(&runner.kinds),
                (Some(CLAUDE_LOGIN), _) => runners::explores_on_claude_login(&runner.kinds),
                _ => return true,
            };

            holds_it && job.pinned_here && job.requested_by == user.id && runner.interactive && !runner.shared
        })
        .filter(|job| runner.projects.as_ref().is_none_or(|wanted| wanted.iter().any(|name| name.eq_ignore_ascii_case(&job.key))))
        .find(|job| project_access_by_id(tx, user, job.project_id).is_ok_and(|access| access.can_edit()))
        .map(|job| (job.id, job.project_id)))
}

async fn claim_job(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Json(claim): Json<Claim>) -> Reply<Option<Claimed>> {
    app.run_blocking(move |app| {
        let id = tidy(Some(&claim.runner_id), 200).ok_or_else(|| ApiError::bad_request("\"runnerId\" is required: a name that stays the same for this runner"))?;
        let runner = Presence {
            name: tidy(claim.runner_name.as_deref(), 200).unwrap_or_else(|| id.clone()),
            id,
            projects: claim.projects.clone(),
            interactive: claim.interactive.unwrap_or(true),
            pinned_only: claim.pinned_only,
            shared: claim.shared,
            version: tidy(claim.version.as_deref(), 100).unwrap_or_default(),
            kinds: runners::kinds_or_run(claim.kinds.clone()),
            codex_limited_until: runners::limited_until(claim.codex_limited_until.as_deref()),
        };

        let claimed = app.write(user.actor(), |tx| {
            runners::seen(tx, &user, &runner)?;

            let Some((id, project_id)) = next_for(tx, &user, &runner)? else { return Ok(None) };

            tx.execute(
                "UPDATE e2e_job SET state = 'claimed', runner_id = ?1, runner_name = ?2, runner_user_id = ?3, started_at = ?4, heard_at = ?4,
                 waiting_reason = NULL, waiting_until = NULL WHERE id = ?5",
                (&runner.id, &runner.name, user.person(), &tx.now, id),
            )?;
            announce(tx, project_id, id, E2eJobState::Claimed)?;

            settings::migrate_accounts(app, tx, project_id)?;
            let mut settings = settings::load(tx, project_id)?;
            let mut secrets = settings::secret_values(app, tx, project_id)?;
            settings.secret_names = secrets.keys().cloned().collect();
            // Each test account's login and password (TEAM-89), in the variables e2e reads them
            // from; over a secret stored with such a name before those names were refused.
            secrets.extend(settings::account_variables(app, tx, project_id, &settings.accounts)?);

            let job = job_by_id(tx, id)?;
            let install_auto = settings.install_command.is_empty();
            // What the exploring agent starts with (TEAM-29, `brief`): made anew at each claim, so it
            // holds the project's steps and explorations as they are now, redacted with its secrets as
            // they are now, and kept with the job as handed, for the report. None for an exploration
            // asked without it, and for a runner that does not name "explore-brief": an older one would
            // drop it, and the report would show knowledge the agent never had. For the same reason a
            // runner whose suite's agent has an executor of its own, which takes no instructions, says
            // so (`Patch::brief_dropped`), and the job keeps none.
            let brief = match job.kind {
                E2eJobKind::Explore => {
                    let without: bool = tx.query_row("SELECT without_brief FROM e2e_job WHERE id = ?1", [id], |row| row.get(0))?;
                    // A brief that cannot be made is none: the exploration still runs, and the job
                    // is not left queued to fail every claim after it.
                    let brief = match !without && runners::takes_briefs(&runner.kinds) {
                        true => crate::brief::for_project(app, tx, project_id).unwrap_or_else(|error| {
                            tracing::warn!("no brief for exploration job {id}: {}", error.message);
                            None
                        }),
                        false => None,
                    };

                    tx.execute("UPDATE e2e_job SET brief = ?1 WHERE id = ?2", (&brief, id))?;
                    brief
                }
                _ => None,
            };

            if install_auto {
                settings.install_command = settings::DEFAULT_INSTALL.to_string();
            }

            let model = if job.kind.takes_model() { Handed::Model(None) } else { Handed::NotTaken };
            // A scenario's run is handed its test with the suite, and the suite's config registers the
            // secrets its steps name (TEAM-84); kept apart, as the files of a `scenarios` job are, so
            // that the claim stands when they are gone and the job ends with the reason below.
            let mut scenario_run = None;
            let scaffold = match job.kind {
                E2eJobKind::Explore => Some(crate::scaffold::for_job(&job.project_key, &settings, "tests")),
                E2eJobKind::Scenarios => Some(crate::scaffold::for_job(&job.project_key, &settings, &crate::scenarios::tests_folder(tx, job.id)?)),
                E2eJobKind::ScenarioRun => {
                    scenario_run = Some(crate::library_test::claimed_scaffold(tx, &job, &settings));
                    None
                }
                E2eJobKind::Run | E2eJobKind::List => None,
            };

            // The pull request of a `scenarios` job adds the suite its runner was handed, so the job
            // keeps it (`scenarios::handed_scaffold`).
            if let (E2eJobKind::Scenarios, Some(scaffold)) = (job.kind, &scaffold) {
                tx.execute(
                    "UPDATE e2e_job SET scaffold_folder = ?1, scaffold_accounts = ?2 WHERE id = ?3",
                    (&scaffold.folder, serde_json::to_string(&settings::to_store(&settings.accounts))?, id),
                )?;
            }

            // Its files, or why there are none (the exploration it was made from is gone): kept
            // apart, so that the claim stands and the job can end with the reason below.
            let scenarios = match job.kind {
                E2eJobKind::Scenarios => Some(crate::scenarios::claimed(tx, &job)),
                _ => None,
            };
            let test_files = crate::test_files::handed_to(tx, job.id)?;
            let artifact_limits = crate::limits::for_project(tx, project_id)?.for_runner();
            Ok(Some((
                project_id,
                Claimed {
                    job,
                    settings: RunnerSettings { settings, secrets, install_auto },
                    credentials: None,
                    model,
                    scenarios: None,
                    scaffold,
                    test_files,
                    brief,
                    artifact_limits,
                },
                scenarios,
                scenario_run,
            )))
        })?;
        let Some((project_id, mut claimed, scenarios, scenario_run)) = claimed else { return Ok(None) };

        match scenarios.transpose().and_then(|scenarios| Ok((scenarios, scenario_run.transpose()?))) {
            Ok((scenarios, scenario_run)) => {
                claimed.scenarios = scenarios;

                if scenario_run.is_some() {
                    claimed.scaffold = scenario_run;
                }
            }
            // Left queued it would come first for every runner on every claim, and keep the jobs
            // after it waiting.
            Err(error) => {
                app.write(user.actor(), |tx| end(tx, &held(tx, claimed.job.id)?, E2eJobState::Failed, Some(&error.message)))?;

                return Err(error);
            }
        }

        // An exploration of a project without a repository clones nothing.
        if !runner.interactive && !claimed.job.repo.is_empty() {
            match credentials(app, project_id, &claimed.job, &runner, &user) {
                Ok(credentials) => claimed.credentials = Some(credentials),
                // Left claimed it would come back to this runner on every claim.
                Err(error) => {
                    app.write(user.actor(), |tx| end(tx, &held(tx, claimed.job.id)?, E2eJobState::Failed, Some(&error.message)))?;

                    return Err(error);
                }
            }
        }

        // Once the runner has what it clones with: a key that went with a job that then failed
        // would be in the audit log for nothing. Only to a runner that builds the model: an older
        // one would drop the key, and its job would be charged for a model that never ran.
        // Never for an exploration on its requester's own sign-in, Codex (TEAM-134) or Claude
        // (TEAM-157): nothing of the organization's goes with it, so no key is handed or audited, the
        // model it named stays, and it is charged nothing (`model_provider` stays empty).
        if claimed.job.kind.takes_model() && runners::takes_org_model(&runner.kinds) && !on_a_sign_in(&claimed.job) {
            match hand_model(app, &user, &runner, project_id, &claimed.job) {
                Ok(model) => {
                    claimed.model = Handed::Model(model);
                    claimed.job = app.read(|connection| job_by_id(connection, claimed.job.id))?;
                }
                Err(error) => {
                    app.write(user.actor(), |tx| end(tx, &held(tx, claimed.job.id)?, E2eJobState::Failed, Some(&error.message)))?;

                    return Err(error);
                }
            }
        }

        // An exploration's goal as its runner hands it to `e2e explore`: with the hint about the file
        // chooser (TEAM-88, `file_chooser`). Last, after the job is read again for the model: only the
        // claim carries it, the job keeps the goal as typed, so a claim after a runner went quiet
        // does not add it twice.
        if claimed.job.kind == E2eJobKind::Explore {
            claimed.job.goal = claimed.job.goal.as_deref().map(crate::file_chooser::goal_for_runner);
        }

        Ok(Some(claimed))
    })
    .await
    .map(Json)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Patch {
    state: Option<String>,
    step: Option<String>,
    commit: Option<String>,
    error: Option<String>,
    /// An exploration's runner was handed the organization's model, or was to explore on its
    /// requester's own sign-in (TEAM-134, TEAM-157), but the suite's own ran instead (it brings one, or the
    /// runner could not add the other).
    #[serde(rename = "suiteModel")]
    suite_model: bool,
    /// An exploration's or a `scenarios` job's runner found the repository's own suite and runs in
    /// it, not in team-hub's (TEAM-63): the repository has a suite (`known_suite`).
    #[serde(rename = "repoSuite")]
    repo_suite: bool,
    /// An exploration's runner handed its config the brief (TEAM-29), but the suite's agent has an
    /// executor of its own, which takes no instructions: the agent explored without it.
    #[serde(rename = "briefDropped")]
    brief_dropped: bool,
}

/// The runner says what it is doing; the answer tells it whether to stop (`cancelRequested`).
/// A job somebody asked to cancel ends here, the moment its runner learns of it.
async fn patch_job(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(patch): Json<Patch>) -> Reply<E2eJob> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let held = for_its_runner(tx, &user, id)?;
            still_open(&held)?;
            heard(tx, id)?;

            if let Some(commit) = tidy(patch.commit.as_deref(), 100) {
                tx.execute("UPDATE e2e_job SET commit_sha = ?1 WHERE id = ?2", (commit, id))?;
            }

            // The organization's key went with the job but its model did not run: the job costs
            // the key nothing (`charge_model`, `charge_unreported`), and shows the suite's own. So
            // does one on its requester's own sign-in whose suite brought a model of its own. The tests
            // made from an exploration keep their source (TEAM-163): each of their batches is claimed anew,
            // and one on the requester's subscription would otherwise be handed the organization's key. Their
            // model goes instead, so that the job shows the suite's own, as an exploration's does.
            if patch.suite_model {
                tx.execute(
                    "UPDATE e2e_job SET model_provider = NULL, model_source = CASE WHEN kind = 'scenarios' THEN model_source END,
                     model = CASE WHEN kind = 'scenarios' AND model_source IS NOT NULL THEN NULL ELSE model END WHERE id = ?1",
                    [id],
                )?;
            }

            if patch.repo_suite && matches!(held.job.kind, E2eJobKind::Explore | E2eJobKind::Scenarios) {
                tx.execute("UPDATE e2e_job SET repo_suite = 1 WHERE id = ?1", [id])?;
            }

            // The agent never had the brief: the report does not show it as handed (`brief`).
            if patch.brief_dropped {
                tx.execute("UPDATE e2e_job SET brief = NULL WHERE id = ?1", [id])?;
            }

            if held.job.cancel_requested {
                end(tx, &held, E2eJobState::Cancelled, None)?;

                return job_by_id(tx, id);
            }

            match patch.state.as_deref() {
                None => {}
                Some("running") => {
                    tx.execute("UPDATE e2e_job SET state = 'running' WHERE id = ?1", [id])?;
                }
                Some("failed") => {
                    end(tx, &held, E2eJobState::Failed, Some(tidy(patch.error.as_deref(), 4000).as_deref().unwrap_or(RUNNER_FAILED)))?;

                    return job_by_id(tx, id);
                }
                Some(_) => return Err(ApiError::bad_request("A runner sets a job's state to running or failed; finish ends it")),
            }

            if let Some(step) = tidy(patch.step.as_deref(), 100) {
                tx.execute("UPDATE e2e_job SET step = ?1 WHERE id = ?2", (step, id))?;
            }

            let job = job_by_id(tx, id)?;
            announce(tx, held.project_id, id, job.state)?;

            Ok(job)
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct Lines {
    lines: Vec<String>,
}

#[derive(Serialize)]
struct Logged {
    seq: i64,
}

fn since(earlier: &str) -> Option<chrono::Duration> {
    Some(Utc::now() - DateTime::parse_from_rfc3339(earlier).ok()?.with_timezone(&Utc))
}

/// Tells open pages about log lines they have not heard of, unless they were told a moment ago.
/// True when there is nothing left untold.
pub(crate) fn announce_log(tx: &Tx, job_id: Id) -> ApiResult<bool> {
    let (project_id, seq, told_seq, told_at): (Id, i64, i64, Option<String>) =
        tx.query_row("SELECT project_id, log_seq, log_announced_seq, log_announced_at FROM e2e_job WHERE id = ?1", [job_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;

    if seq <= told_seq {
        return Ok(true);
    }

    let too_soon = told_at.as_deref().and_then(since).is_some_and(|ago| ago.to_std().is_ok_and(|ago| ago < LOG_ANNOUNCE_EVERY));

    if too_soon {
        return Ok(false);
    }

    tx.execute("UPDATE e2e_job SET log_announced_seq = ?1, log_announced_at = ?2 WHERE id = ?3", (seq, &tx.now, job_id))?;
    tx.emit("e2e.job.log", Some(project_id), None, json!({ "jobId": job_id, "seq": seq }))?;

    Ok(true)
}

/// A line of a terminal's output as a page shows it: without colours, cursor moves and other
/// control sequences, and no longer than a line may be.
fn plain(line: &str) -> String {
    let mut text = String::new();
    let mut characters = line.chars().peekable();

    while let Some(character) = characters.next() {
        if character == '\u{1b}' {
            // `ESC [ … letter` is a control sequence; any other escape is two characters.
            if characters.next() == Some('[') {
                while characters.next().is_some_and(|next| !('@'..='~').contains(&next)) {}
            }
        } else if !character.is_control() || character == '\t' {
            text.push(character);
        }
    }

    text.chars().take(MAX_LINE_CHARS).collect()
}

/// Adds lines to a job's log and drops the ones that fall out of what is kept.
pub(crate) fn add_lines(tx: &Tx, job_id: Id, lines: &[String]) -> ApiResult<i64> {
    let mut seq: i64 = tx.query_row("SELECT log_seq FROM e2e_job WHERE id = ?1", [job_id], |row| row.get(0))?;
    let mut insert = tx.prepare("INSERT INTO e2e_job_log (job_id, seq, text) VALUES (?1, ?2, ?3)")?;

    for line in lines {
        seq += 1;
        insert.execute((job_id, seq, plain(line)))?;
    }

    tx.execute("UPDATE e2e_job SET log_seq = ?1 WHERE id = ?2", (seq, job_id))?;
    tx.execute("DELETE FROM e2e_job_log WHERE job_id = ?1 AND seq <= ?2", (job_id, seq - LOG_LINES_KEPT))?;

    Ok(seq)
}

async fn append_log(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(lines): Json<Lines>) -> Reply<Logged> {
    let (seq, told) = app
        .run({
            let user = user.clone();

            move |app| {
                app.write(user.actor(), |tx| {
                    let held = for_its_runner(tx, &user, id)?;
                    still_open(&held)?;
                    heard(tx, id)?;

                    Ok((add_lines(tx, id, &lines.lines)?, announce_log(tx, id)?))
                })
            }
        })
        .await?;

    if !told {
        // Pages were told less than a moment ago. They still hear of these lines, once the
        // moment has passed, even if the runner sends nothing more.
        tokio::spawn(async move {
            tokio::time::sleep(LOG_ANNOUNCE_EVERY + Duration::from_millis(50)).await;

            let _ = app.run(move |app| app.write(user.actor(), |tx| announce_log(tx, id))).await;
        });
    }

    Ok(Json(Logged { seq }))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Finish {
    error: Option<String>,
}

/// The runner is done: succeeded when the report arrived and it names no error, failed
/// otherwise. A job that has already ended is answered as it ended, so a runner may always
/// finish what it claimed.
async fn finish_job(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, body: Option<Json<Finish>>) -> Reply<E2eJob> {
    let job = app
        .run(move |app| {
            let (job, delivery) = app.write(user.actor(), |tx| {
                let held = for_its_runner(tx, &user, id)?;

                if held.job.state.ended() {
                    return Ok((held.job, None));
                }

                heard(tx, id)?;

                let error = body.as_ref().and_then(|body| tidy(body.error.as_deref(), 4000));

                // A run job, an exploration and a scenario's run deliver a report; a list job the tests
                // it found; a `scenarios` job the report of the tests it verified.
                let delivered = match held.job.kind {
                    E2eJobKind::Run | E2eJobKind::Explore | E2eJobKind::ScenarioRun => held.job.run_id.is_some(),
                    E2eJobKind::List => crate::catalog::of_job(tx, id)?,
                    E2eJobKind::Scenarios => crate::scenarios::reported(tx, id)?,
                };
                let missing = match held.job.kind {
                    E2eJobKind::Run => NO_REPORT,
                    E2eJobKind::List => NO_LIST,
                    E2eJobKind::Explore => NO_EXPLORATION,
                    E2eJobKind::Scenarios => NO_SCENARIOS_REPORT,
                    E2eJobKind::ScenarioRun => NO_SCENARIO_REPORT,
                };

                let (ended, why) = match (held.job.cancel_requested, error, delivered) {
                    (true, _, _) => (E2eJobState::Cancelled, None),
                    (false, Some(error), _) => (E2eJobState::Failed, Some(error)),
                    (false, None, true) => (E2eJobState::Succeeded, None),
                    (false, None, false) => (E2eJobState::Failed, Some(missing.to_string())),
                };

                // The tests made from an exploration are verified in batches (TEAM-162): one whose batch
                // reported while another has tests left goes back to the queue for it, sent where it was
                // sent before. Its next claim hands that batch, in a run of its own that signs in anew.
                if let (E2eJobKind::Scenarios, E2eJobState::Succeeded) = (held.job.kind, ended) {
                    if let Some((next, batches)) = crate::scenarios::next_batch(tx, id)? {
                        queue_next_batch(tx, &held, next, batches)?;

                        return Ok((job_by_id(tx, id)?, None));
                    }
                }

                end(tx, &held, ended, why.as_deref())?;

                // The verified tests go to the repository once the job has succeeded: the pull
                // request is claimed and planned in this write, so the job is answered `opening`
                // (or `none`, or `failed` when what it needs is missing) at once.
                let delivery = match (held.job.kind, ended) {
                    (E2eJobKind::Scenarios, E2eJobState::Succeeded) => crate::scenarios::claim_first(tx, id)?,
                    _ => None,
                };

                Ok((job_by_id(tx, id)?, delivery))
            })?;

            // GitHub is asked in the background, never inside the write nor before the runner is
            // answered: opening the pull request takes a few calls of up to 20 seconds each, longer
            // than the runner waits. Handed off here, not after the `.await`, so a runner that stops
            // waiting cannot leave the claim unopened. `recover_deliveries` marks one the server
            // stopped in as failed.
            if let Some(delivery) = delivery {
                crate::scenarios::open_in_background(app, delivery);
            }

            // The file a scenario's run downloaded is compared with its expected file once the job
            // has ended: the runner finishes it after uploading every artifact. Read and compared
            // outside the write, and never before the runner is answered.
            if job.kind == E2eJobKind::ScenarioRun && job.state.ended() {
                crate::result_check::compare_in_background(app, id);
            }

            Ok(job)
        })
        .await?;

    Ok(Json(job))
}

/// Puts `scenarios` job `held` back in the queue for its batch `next` of `batches` (TEAM-162), as a
/// release does (`release_job`): what the claim set goes, what the job was sent to stays. Its ref
/// becomes the commit the batches before it verified on, so every batch, and the pull request built on
/// that commit, verify the same code even when the branch moves meanwhile. The give-backs of the batch
/// before do not count against this one (TEAM-163): a long job on a subscription may meet its limit at
/// more than three batches.
fn queue_next_batch(tx: &Tx, held: &Held, next: i64, batches: i64) -> ApiResult<()> {
    let id = held.job.id;
    let runner = held.job.runner_name.clone().unwrap_or_else(|| "its runner".to_string());

    add_lines(tx, id, &[format!("[server] {runner} verified its batch; batch {next} of {batches} is queued, to be verified in a run of its own")])?;
    announce_log(tx, id)?;
    tx.execute(
        "UPDATE e2e_job SET state = 'queued', runner_id = NULL, runner_name = NULL, runner_user_id = NULL, started_at = NULL, heard_at = NULL, step = NULL,
         git_ref = coalesce(commit_sha, git_ref), released_count = 0, waiting_reason = NULL, waiting_until = NULL WHERE id = ?1",
        [id],
    )?;
    announce(tx, held.project_id, id, E2eJobState::Queued)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Release {
    /// Why the runner gives the job back, as the job's page shows it while it waits.
    reason: Option<String>,
    /// When it may be taken again (RFC 3339), when the runner knows.
    until: Option<String>,
}

/// Whether an exploration runs on its requester's own sign-in, which only their desktop app holds: on
/// Codex (TEAM-134) or on a Claude subscription (TEAM-157); or the tests made from one are verified on
/// that subscription (TEAM-163). Nothing of the organization's went with it, so giving it back charges
/// nothing and hands no key again (`charge_unreported`, `hand_model`).
fn on_a_sign_in(job: &E2eJob) -> bool {
    match job.kind {
        E2eJobKind::Explore => matches!(job.model_source.as_deref(), Some(CODEX_LOGIN | CLAUDE_LOGIN)),
        E2eJobKind::Scenarios => job.model_source.as_deref() == Some(CLAUDE_LOGIN),
        E2eJobKind::Run | E2eJobKind::List | E2eJobKind::ScenarioRun => false,
    }
}

/// The runner gives back an exploration on its requester's own sign-in that the sign-in cannot carry
/// out now (TEAM-156): its usage limit was reached before a report came. The job is queued again for the
/// same runner, with the same model, and waits there; the third time it fails instead. Only the runner
/// that claimed it may, and never once its report has arrived: that exploration is finished.
async fn release_job(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, body: Option<Json<Release>>) -> Reply<E2eJob> {
    let Json(release) = body.unwrap_or_default();

    app.run(move |app| {
        app.write(user.actor(), |tx| {
            // A job no runner holds has no `runner_user_id` (403 here), one that ended is refused next
            // (409): what is left is claimed or running.
            let held = for_its_runner(tx, &user, id)?;
            still_open(&held)?;

            if !on_a_sign_in(&held.job) {
                return Err(ApiError::bad_request(NOT_RELEASABLE));
            }

            // An exploration's report is its run; the tests made from one report once for each batch
            // (TEAM-162), and only the batch handed, while its report has not come, is given back.
            let reported = match held.job.kind {
                E2eJobKind::Scenarios => crate::scenarios::reported(tx, id)?,
                _ => held.job.run_id.is_some(),
            };

            if reported {
                return Err(ApiError::conflict(RELEASED_WITH_REPORT));
            }

            let reason = tidy(release.reason.as_deref(), 4000).ok_or_else(|| ApiError::bad_request(NO_RELEASE_REASON))?;
            let until = match tidy(release.until.as_deref(), 100) {
                None => None,
                Some(text) => Some(
                    DateTime::parse_from_rfc3339(&text)
                        .map_err(|_| ApiError::bad_request(BAD_RELEASE_UNTIL))?
                        .with_timezone(&Utc)
                        .to_rfc3339_opts(SecondsFormat::Millis, true),
                ),
            };

            // Somebody asked to stop it: it ends, as it would at the runner's next write.
            if held.job.cancel_requested {
                end(tx, &held, E2eJobState::Cancelled, None)?;

                return job_by_id(tx, id);
            }

            let runner = held.job.runner_name.clone().unwrap_or_else(|| "its runner".to_string());
            add_lines(tx, id, &[format!("[server] Given back by {runner}: {reason}")])?;
            announce_log(tx, id)?;

            let released = held.job.released_count + 1;

            if released >= MAX_RELEASES {
                tx.execute("UPDATE e2e_job SET released_count = ?1 WHERE id = ?2", (released, id))?;
                end(tx, &held, E2eJobState::Failed, Some(&reason))?;

                return job_by_id(tx, id);
            }

            // Back in the queue as it was asked for: sent to the same runner (`on_runner`), on the same
            // sign-in and model. What the claim set goes; the next claim makes the brief anew and adds the
            // hint about the file chooser to the goal it hands on, which the job keeps as typed. The tests
            // made from an exploration stay on the commit they were checked out at, as from one batch to
            // the next (`queue_next_batch`); their next claim hands the same batch again.
            tx.execute(
                "UPDATE e2e_job SET state = 'queued', runner_id = NULL, runner_name = NULL, runner_user_id = NULL, started_at = NULL, heard_at = NULL,
                 step = NULL, brief = NULL, released_count = ?1, waiting_reason = ?2, waiting_until = ?3,
                 git_ref = CASE WHEN kind = 'scenarios' THEN coalesce(commit_sha, git_ref) ELSE git_ref END WHERE id = ?4",
                (released, &reason, &until, id),
            )?;
            announce(tx, held.project_id, id, E2eJobState::Queued)?;

            job_by_id(tx, id)
        })
    })
    .await
    .map(Json)
}

/// What kind of job `id` is, when there is one.
pub fn kind_of(connection: &Connection, id: Id) -> ApiResult<Option<E2eJobKind>> {
    Ok(query_one(connection, "SELECT kind FROM e2e_job WHERE id = ?1", [id], |row| row.get::<_, String>(0))?.and_then(|kind| E2eJobKind::parse(&kind)))
}

/// A job of this project, when it is one.
pub fn project_job(connection: &Connection, project_id: Id, id: Id) -> ApiResult<Option<E2eJob>> {
    match held(connection, id) {
        Ok(held) => Ok(Some(held.job).filter(|_| held.project_id == project_id)),
        Err(error) if error.status == axum::http::StatusCode::NOT_FOUND => Ok(None),
        Err(error) => Err(error),
    }
}

/// The list job whose runner is sending the tests it found.
pub struct ListingJob {
    pub project_id: Id,
    pub git_ref: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
}

/// Checks that `user` is the runner of list job `job_id`, which is still open.
pub fn listing_job(tx: &Tx, user: &AuthUser, job_id: Id) -> ApiResult<ListingJob> {
    let held = for_its_runner(tx, user, job_id)?;
    still_open(&held)?;

    if held.job.kind != E2eJobKind::List {
        return Err(ApiError::bad_request("That job runs the suite: its runner sends a report, not a list of tests"));
    }

    heard(tx, job_id)?;

    Ok(ListingJob { project_id: held.project_id, git_ref: held.job.git_ref, branch: held.job.branch, commit: held.job.commit })
}

/// Checks that `user` is the runner of job `job_id` and may tie a run of this project to it.
pub fn check_report_job(tx: &Tx, user: &AuthUser, job_id: Id, project_id: Id) -> ApiResult<()> {
    let held = for_its_runner(tx, user, job_id)?;

    if held.project_id != project_id {
        return Err(ApiError::bad_request("That job belongs to another project"));
    }

    still_open(&held)
}

/// Ties a stored run to the job that produced it. The run takes the job's commit and ref
/// where its report named none. A job whose runner was handed the organization's model is
/// charged what that model cost (`charge_model`).
pub fn tie_run(tx: &Tx, job_id: Id, run_id: Id, run: &ParsedRun) -> ApiResult<()> {
    let held = held(tx, job_id)?;

    if let Some(cost) = charge_model(tx, &held, run)? {
        tx.execute("UPDATE e2e_run SET cost_usd = coalesce(cost_usd, ?1) WHERE id = ?2", (cost, run_id))?;
    }

    tx.execute("UPDATE e2e_job SET run_id = ?1, heard_at = ?2 WHERE id = ?3", (run_id, &tx.now, job_id))?;
    tx.execute(
        "UPDATE e2e_run SET commit_sha = coalesce(commit_sha, ?1), branch = coalesce(branch, ?2) WHERE id = ?3",
        // An exploration without a repository has no ref: its run, no branch.
        (&held.job.commit, held.job.branch.clone().or_else(|| Some(held.job.git_ref.clone()).filter(|git_ref| !git_ref.is_empty())), run_id),
    )?;

    announce(tx, held.project_id, job_id, held.job.state)
}

/// What the organization's model cost a job its runner was handed it for: the tokens the report
/// gives for steps on that model, at the provider's prices (`App::model_prices`). e2e prices only
/// what a gateway or OpenRouter bills (`readCost` in `@e2e-dev/core`), never a direct call with a
/// key, so the report's own estimate is used only where the prices are not known. Steps on another
/// model cost the organization nothing, and so does a job whose runner said the suite's own model
/// ran (`Patch::suite_model`, which clears `model_provider`). The cost, when steps on that model
/// ran, for the run to show where its report gave none.
pub(crate) fn charge_model(tx: &Tx, held: &Held, run: &ParsedRun) -> ApiResult<Option<f64>> {
    let job = &held.job;
    let (Some(provider), Some(model)) = (job.model_provider.as_deref(), job.model.as_deref()) else { return Ok(None) };
    let used: Vec<&ModelUsage> = run.model_usage.iter().filter(|usage| usage.model == model).collect();
    let org_id = hub_app::services::orgs::project_org(tx, held.project_id)?;
    let cost = match tx.app().model_prices(tx, org_id, provider, model)? {
        Some(prices) => used.iter().map(|usage| usage.cost(&prices)).sum::<f64>(),
        None if used.is_empty() => 0.0,
        None => run.cost_usd.unwrap_or(0.0),
    };

    // The tests made from an exploration report once for each batch (TEAM-162): each batch adds its own.
    match job.kind {
        E2eJobKind::Scenarios => tx.execute("UPDATE e2e_job SET model_cost_usd = coalesce(model_cost_usd, 0) + ?1 WHERE id = ?2", (cost, job.id))?,
        _ => tx.execute("UPDATE e2e_job SET model_cost_usd = ?1 WHERE id = ?2", (cost, job.id))?,
    };

    Ok((!used.is_empty()).then_some(cost))
}

/// What an exploration handed the organization's model is taken to have sent and received for each
/// of its steps when it ends with no report (`charge_unreported`). `e2e explore` has no token budget,
/// only one of steps (8 unless the job names its own, TEAM-133; each of up to 40 model calls), so
/// this is an estimate of a usual step, not a bound: 8 steps make 400,000 tokens in and 20,000 out.
/// The verification of the tests made from one, and a scenario's run, have no steps of their own and
/// count as 8.
const UNREPORTED_INPUT_TOKENS_PER_STEP: i64 = 50_000;
const UNREPORTED_OUTPUT_TOKENS_PER_STEP: i64 = 2_500;

/// An exploration whose runner was handed the organization's model and that ends without a report
/// (cancelled, stopped at the project's limit, its runner gone, e2e or the browser crashed) has
/// spent the key all the same, and nothing says how much: once it got as far as exploring (or, for
/// the tests made from one, verifying), it is
/// charged `UNREPORTED_INPUT_TOKENS_PER_STEP` and `UNREPORTED_OUTPUT_TOKENS_PER_STEP` for each step
/// it may take at the model's prices, so that
/// cancelling one does not get around the monthly cap. So is a scenario's run (TEAM-84) once its
/// test is running: its steps are agent steps. A model whose prices are not known costs
/// nothing; a job that was charged for its report (`charge_model`) is not charged again. The tests
/// made from an exploration report for each batch (TEAM-162): a batch whose report did not come adds
/// the estimate to what the batches before it cost.
fn charge_unreported(tx: &Tx, job_id: Id) -> ApiResult<()> {
    let unreported: Option<(Id, String, String, Option<i64>)> = query_one(
        tx,
        "SELECT project_id, model_provider, model, max_steps FROM e2e_job j WHERE id = ?1 AND model_provider IS NOT NULL AND model IS NOT NULL
         AND (model_cost_usd IS NULL OR (kind = 'scenarios' AND EXISTS (SELECT 1 FROM e2e_scenario s WHERE s.job_id = j.id AND s.batch = coalesce(j.scenario_batch, 1) AND s.verdict = 'pending')))
         AND run_id IS NULL AND (step IN ('exploring', 'verifying', 'uploading') OR (step = 'running' AND kind = 'scenario-run'))",
        [job_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let Some((project_id, provider, model, max_steps)) = unreported else { return Ok(()) };
    let steps = max_steps.unwrap_or(DEFAULT_EXPLORE_STEPS);
    let org_id = hub_app::services::orgs::project_org(tx, project_id)?;
    let cost = tx.app().model_prices(tx, org_id, &provider, &model)?.map_or(0.0, |prices| {
        ModelUsage {
            model,
            input_tokens: UNREPORTED_INPUT_TOKENS_PER_STEP * steps,
            output_tokens: UNREPORTED_OUTPUT_TOKENS_PER_STEP * steps,
            ..Default::default()
        }
        .cost(&prices)
    });

    tx.execute("UPDATE e2e_job SET model_cost_usd = coalesce(model_cost_usd, 0) + ?1 WHERE id = ?2", (cost, job_id))?;

    Ok(())
}

/// What explorations cost organization `org_id`'s model key since `since` (`Module::model_spend`).
pub fn model_spend(connection: &Connection, org_id: Id, since: &str) -> ApiResult<f64> {
    Ok(connection.query_row(
        "SELECT coalesce(sum(j.model_cost_usd), 0) FROM e2e_job j JOIN project p ON p.id = j.project_id
         WHERE p.org_id = ?1 AND j.model_provider IS NOT NULL AND coalesce(j.started_at, j.created_at) >= ?2",
        (org_id, since),
        |row| row.get(0),
    )?)
}

/// Notes that the runner of the job behind a run is still at work: an upload can take a while.
pub fn heard_for_run(tx: &Tx, run_id: Id) -> ApiResult<()> {
    tx.execute("UPDATE e2e_job SET heard_at = ?1 WHERE run_id = ?2 AND state IN ('claimed', 'running')", (&tx.now, run_id))?;

    Ok(())
}

/// The job that produced run `run_id`, when it has ended and the file `path` may still be sent to
/// the run (TEAM-161): only by the person whose runner carried the job out, and only a recording,
/// such as one the desktop app kept on its computer and sends afterwards. None while the job is at
/// work, or for a run no job produced: then the file goes as any other.
pub fn ended_job_taking(connection: &Connection, user: &AuthUser, run_id: Id, video: bool) -> ApiResult<Option<Id>> {
    let found: Option<(Id, String, Option<String>, Option<Id>)> =
        query_one(connection, "SELECT id, state, runner_id, runner_user_id FROM e2e_job WHERE run_id = ?1 ORDER BY id DESC LIMIT 1", [run_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
    let Some((job_id, state, runner_id, runner_user_id)) = found else { return Ok(None) };

    if !E2eJobState::parse(&state).is_some_and(E2eJobState::ended) {
        return Ok(None);
    }

    if !user.holds(runner_id.as_deref(), runner_user_id) {
        return Err(ApiError::forbidden("The job has ended: only the runner that carried it out may still send files to its run"));
    }

    if !video {
        return Err(ApiError::conflict("The job has ended: only a recording may still be sent to its run"));
    }

    Ok(Some(job_id))
}

/// Refuses a runner with a credential of its own the run `run_id` unless a job it took produced the run:
/// it reaches no other run of the project. A person's right to the project was checked by then.
pub fn refuse_run_of_another(connection: &Connection, user: &AuthUser, run_id: Id) -> ApiResult<()> {
    if user.runner.is_none() {
        return Ok(());
    }

    let taken: Option<bool> = query_one(connection, "SELECT runner_id, runner_user_id FROM e2e_job WHERE run_id = ?1 ORDER BY id DESC LIMIT 1", [run_id], |row| {
        Ok(user.holds(row.get::<_, Option<String>>(0)?.as_deref(), row.get(1)?))
    })?;

    if taken != Some(true) {
        return Err(ApiError::forbidden("This run is not one this runner carried out"));
    }

    Ok(())
}

/// Notes in the log of job `job_id`, which has ended, who sent the recording `path` to its run, and
/// when.
pub fn note_late_recording(tx: &Tx, job_id: Id, user: &AuthUser, path: &str, size: u64) -> ApiResult<()> {
    let megabytes = format!("{:.1}", size as f64 / (1024.0 * 1024.0));
    add_lines(tx, job_id, &[format!("[server] {} sent the recording {path} ({megabytes} MB) after the job ended, at {}", user.name, tx.now)])?;
    announce_log(tx, job_id)?;

    Ok(())
}

/// Those notes without the name of `user_id`, whose account is being deleted.
pub fn forget_sender(tx: &Tx, user_id: Id) -> ApiResult<()> {
    tx.execute(
        "UPDATE e2e_job_log SET text = '[server] ' || ?2 || substr(text, instr(text, ' sent the recording '))
         WHERE text LIKE '[server] % sent the recording %' AND job_id IN (SELECT id FROM e2e_job WHERE runner_user_id = ?1)",
        (user_id, DELETED_NAME),
    )?;

    Ok(())
}

/// The job that produced a run, when one did.
pub fn job_of_run(connection: &Connection, run_id: Id) -> ApiResult<Option<Id>> {
    query_one(connection, "SELECT id FROM e2e_job WHERE run_id = ?1 ORDER BY id DESC LIMIT 1", [run_id], |row| row.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_line_loses_what_only_a_terminal_understands() {
        assert_eq!(plain("\u{1b}[32m✓\u{1b}[0m \u{1b}[1;90mtests/cart.e2e.ts\u{1b}[39m\r"), "✓ tests/cart.e2e.ts");
        assert_eq!(plain("\u{1b}[2K\u{1b}[1Gprogress\t50%\u{7}"), "progress\t50%");
        assert_eq!(plain(&"x".repeat(MAX_LINE_CHARS + 10)).chars().count(), MAX_LINE_CHARS);
    }

    #[test]
    fn the_session_of_an_exploration_is_a_short_name_that_cannot_pass_for_an_option() {
        for session in ["admin", "owner-2", "team.lead", "Q_A", &"a".repeat(MAX_SESSION_CHARS)] {
            assert_eq!(checked_session(session).unwrap(), session);
        }

        for session in ["-admin", "--config=x", ".hidden", "two words", "admin;rm", "ąę", "", &"a".repeat(MAX_SESSION_CHARS + 1)] {
            assert!(checked_session(session).is_err(), "{session}");
        }
    }

    #[test]
    fn the_goal_of_an_exploration_is_some_text_that_cannot_pass_for_an_option() {
        assert_eq!(checked_goal("  Explore the checkout\nlike a first-time buyer\u{7} ").unwrap(), "Explore the checkout\nlike a first-time buyer");
        assert!(checked_goal(" ").is_err());
        assert!(checked_goal("--max-steps 100").is_err());
        assert!(checked_goal(&"x".repeat(MAX_GOAL_CHARS + 1)).is_err());
        assert_eq!(checked_goal(&"x".repeat(MAX_GOAL_CHARS)).unwrap().chars().count(), MAX_GOAL_CHARS);
    }

    #[test]
    fn an_exploration_on_a_codex_sign_in_names_a_codex_model_id_or_takes_the_default() {
        assert_eq!(checked_codex_model(None).unwrap(), DEFAULT_CODEX_MODEL);
        assert_eq!(checked_codex_model(Some("  ")).unwrap(), "gpt-6.3-astra");

        for fits in ["gpt-6.3-astra", " gpt-6.2-sol ", "gpt-6-luna", "o9", &format!("g{}", "1".repeat(63))] {
            assert_eq!(checked_codex_model(Some(fits)).unwrap(), fits.trim(), "{fits}");
        }

        // Nothing an option, a path or another provider's id could pass for.
        for wrong in ["-gpt", "6.3-astra", "GPT-6.3", "openai/gpt-6.3", "gpt 6", "gpt_6", "gpt-6\nrm", "żółw", &format!("g{}", "1".repeat(64))] {
            let refused = checked_codex_model(Some(wrong)).unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.message.as_str()), (400, BAD_CODEX_MODEL), "{wrong}");
        }

        assert_eq!(checked_model_source(None).unwrap(), ModelSource::Org);
        assert_eq!(checked_model_source(Some("org")).unwrap(), ModelSource::Org);
        assert_eq!(checked_model_source(Some(" ")).unwrap(), ModelSource::Org);
        assert_eq!(checked_model_source(Some("codex-login")).unwrap(), ModelSource::CodexLogin);
        assert_eq!(checked_model_source(Some("chatgpt")).unwrap_err().message, BAD_MODEL_SOURCE);
    }

    #[test]
    fn an_exploration_on_a_claude_subscription_names_a_claude_model_id_or_takes_the_default() {
        assert_eq!(checked_claude_model(None).unwrap(), DEFAULT_CLAUDE_MODEL);
        assert_eq!(checked_claude_model(Some("  ")).unwrap(), "claude-sonnet-5-5");

        for fits in ["claude-sonnet-5-5", " claude-opus-5-5 ", "claude-haiku-5-5", "claude-3.7-sonnet", &format!("c{}", "1".repeat(63))] {
            assert_eq!(checked_claude_model(Some(fits)).unwrap(), fits.trim(), "{fits}");
        }

        // Nothing an option, a path or another provider's id could pass for.
        for wrong in ["-claude", "5-5-sonnet", "Claude-Sonnet", "anthropic/claude-sonnet-5-5", "claude sonnet", "claude_sonnet", "claude\nrm", "żółw", &format!("c{}", "1".repeat(64))] {
            let refused = checked_claude_model(Some(wrong)).unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.message.as_str()), (400, BAD_CLAUDE_MODEL), "{wrong}");
        }

        assert_eq!(checked_model_source(Some("claude-login")).unwrap(), ModelSource::ClaudeLogin);
        assert_eq!(checked_model_source(Some(" claude-login ")).unwrap(), ModelSource::ClaudeLogin);
        assert_eq!(checked_model_source(Some("claude")).unwrap_err().message, BAD_MODEL_SOURCE);
        assert_eq!(checked_model_source(Some("anthropic")).unwrap_err().message, BAD_MODEL_SOURCE);
        assert_eq!((ModelSource::Org.stored(), ModelSource::CodexLogin.stored(), ModelSource::ClaudeLogin.stored()), (None, Some("codex-login"), Some("claude-login")));
    }

    #[test]
    fn the_budgets_of_an_exploration_are_what_e2e_explore_takes() {
        for steps in [1, 8, 100] {
            assert_eq!(checked_max_steps(steps).unwrap(), steps);
        }

        for steps in [0, -1, 101, i64::MAX] {
            let refused = checked_max_steps(steps).unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.message.as_str()), (400, BAD_STEPS), "{steps}");
        }

        for ms in [180_000, 600_000, 7_200_000] {
            assert_eq!(checked_timeout_ms(ms).unwrap(), ms);
        }

        for ms in [0, -180_000, 179_999, 7_200_001] {
            let refused = checked_timeout_ms(ms).unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.message.as_str()), (400, BAD_TIMEOUT), "{ms}");
        }
    }
}
