//! Tests (e2e): runs of the e2e testing framework arrive as reports, each test is linked to
//! the issues it verifies, and the issue, the board and a project page show whether the
//! behaviour an issue describes actually works.

pub mod artifacts;
pub mod branches;
pub mod brief;
pub mod catalog;
pub mod compare;
pub mod compare_process;
pub mod explorations;
pub mod file_chooser;
pub mod findings;
pub mod ingest;
pub mod jobs;
pub mod library;
pub mod library_scenarios;
pub mod library_test;
pub mod limits;
pub mod metrics;
pub mod model;
pub mod node_transfer;
pub mod report;
pub mod result_check;
pub mod routes;
pub mod runners;
pub mod scaffold;
pub mod scenarios;
pub mod scheduled;
mod schema;
mod seed;
pub mod session;
pub mod settings;
pub mod sftp;
pub mod stale;
pub mod storage_nodes;
pub mod test_files;
pub mod types;

use std::time::{Duration, Instant};

use axum::Router;
use hub_app::access::project_access;
use hub_app::app::{get_setting, set_setting};
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::{issue_access, row_by_id};
use hub_app::services::org_deletion;
use hub_app::services::retention::{self, Removed};
use hub_app::{AfterDeletion, ApiError, ApiResult, App, AuthUser, Event, FieldSql, Module, ModuleMeta, QueryScope, ToolSpec, Tx};
use hub_app::services::exports::{OrgTable, ORG_PROJECTS};
use hub_core::query::{Clause, ClauseOp, QueryFieldInfo, QueryValue};
use hub_core::{DemoLanguage, Id, IssueRow, User};
use rusqlite::types::Value as SqlValue;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::model::{badges, issue_state_sql, latest_suite_run, project_tests};
use crate::types::{E2eIssuePanel, E2eIssueState, E2eStatus, E2eTest};

pub struct E2eModule;

/// How often the background thread looks for jobs whose runner went quiet.
const CHECK_JOBS_EVERY: Duration = Duration::from_secs(30);
const SWEEP_EVERY: Duration = Duration::from_secs(3600);
/// How long one turn of the storage nodes thread goes on moving recordings while there are more.
const MOVING_FOR: Duration = Duration::from_secs(300);

/// `tests = failing`, `tests in (failing, flaky)`, `tests != passing`, `tests is empty`.
/// The value is what the issue's tests say together; `none` is an issue without tests.
fn tests_condition(clause: &Clause) -> ApiResult<FieldSql> {
    let state = issue_state_sql();

    match clause.op {
        ClauseOp::IsEmpty => Ok(FieldSql { sql: format!("{state} = 'none'"), params: Vec::new() }),
        ClauseOp::IsNotEmpty => Ok(FieldSql { sql: format!("{state} != 'none'"), params: Vec::new() }),
        ClauseOp::Eq | ClauseOp::NotEq | ClauseOp::In | ClauseOp::NotIn => {
            let allowed: Vec<&str> = E2eIssueState::ALL.iter().map(|state| state.as_str()).chain(["none"]).collect();
            let words = clause
                .values
                .iter()
                .map(|value| match value {
                    QueryValue::Text(text) => match text.to_lowercase().as_str() {
                        "passed" | "pass" => Ok("passing".to_string()),
                        "failed" | "fail" => Ok("failing".to_string()),
                        word if allowed.contains(&word) => Ok(word.to_string()),
                        word => Err(ApiError::bad_request(format!("\"{word}\" is not one of: {}", allowed.join(", ")))),
                    },
                    _ => Err(ApiError::bad_request(format!("\"{}\" takes a word such as failing or passing", clause.field))),
                })
                .collect::<ApiResult<Vec<String>>>()?;
            let negation = if clause.op.is_negative() { "NOT " } else { "" };
            let list = vec!["?"; words.len().max(1)].join(", ");

            Ok(FieldSql { sql: format!("{state} {negation}IN ({list})"), params: words.into_iter().map(SqlValue::Text).collect() })
        }
        _ => Err(ApiError::bad_request(format!("That operator cannot be used with \"{}\"", clause.field))),
    }
}

/// A test as an agent reads it: what failed, where, and which issues it verifies.
fn brief(test: &E2eTest) -> Value {
    json!({
        "id": test.id,
        "title": test.title,
        "file": test.file,
        "line": test.line,
        "status": test.status,
        "message": test.message,
        "errorCode": test.error_code,
        "lastRunId": test.last_run_id,
        "lastAt": test.last_at,
        "branch": test.branch,
        "commit": test.commit,
        "attempts": test.attempts,
        "recent": test.history.iter().map(|point| point.status).collect::<Vec<_>>(),
        "issues": test.issues.iter().map(|issue| json!({ "key": issue.key, "summary": issue.summary, "status": issue.status, "done": issue.done })).collect::<Vec<_>>(),
    })
}

/// The thread that moves recordings to storage nodes and removes from them the files whose rows
/// went (`node_transfer`), every `CHECK_JOBS_EVERY`. A thread of its own, not the jobs thread's
/// turn: copying a large recording to a slow node must not hold up failing the jobs of runners
/// gone quiet. SSH runs on a small runtime of its own, which keeps the nodes' connections alive
/// between turns; the server's requests use those connections too.
fn start_storage_nodes(app: &App) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("e2e-storage-nodes".to_string()).spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("e2e-storage-io").enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::error!("could not start the runtime of storage nodes: {error}");
                return;
            }
        };

        loop {
            if app.module_enabled("e2e") {
                let now = chrono::Utc::now();

                if let Err(error) = runtime.block_on(node_transfer::remove_pending(&app, now)) {
                    tracing::warn!("could not remove files from storage nodes: {}", error.message);
                }

                // Batch after batch while recordings move, for a few minutes at most in one turn.
                let started = Instant::now();

                loop {
                    match runtime.block_on(node_transfer::move_recordings(&app, chrono::Utc::now())) {
                        Ok(moved) if moved > 0 && started.elapsed() < MOVING_FOR => continue,
                        Ok(_) => break,
                        Err(error) => {
                            tracing::warn!("could not move recordings to storage nodes: {}", error.message);
                            break;
                        }
                    }
                }
            }

            std::thread::sleep(CHECK_JOBS_EVERY);
        }
    });

    if let Err(error) = spawned {
        tracing::error!("could not start the storage nodes thread: {error}");
    }
}

impl Module for E2eModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: "e2e",
            name: "Tests (e2e)",
            description:
                "Runs of the e2e testing framework, each test linked to the issues it verifies: results on issues, cards and a project page.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        schema::MIGRATIONS
    }

    /// What explorations spent of the organization's model key: it counts toward its monthly cap (TEAM-27).
    fn model_spend(&self, connection: &Connection, org_id: Id, since: &str) -> ApiResult<f64> {
        jobs::model_spend(connection, org_id, since)
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        let runs = format!("SELECT id FROM e2e_run WHERE project_id IN ({ORG_PROJECTS})");

        vec![
            OrgTable::of_projects("e2e_run"),
            OrgTable::of_projects("e2e_test"),
            OrgTable::rows("e2e_result", format!("SELECT * FROM e2e_result WHERE run_id IN ({runs})")),
            OrgTable::rows("e2e_unlinked", format!("SELECT * FROM e2e_unlinked WHERE test_id IN (SELECT id FROM e2e_test WHERE project_id IN ({ORG_PROJECTS}))")),
            OrgTable::of_projects("e2e_settings"),
            OrgTable::of_projects("e2e_former_account_secret"),
            OrgTable::of_projects("e2e_job"),
            OrgTable::rows("e2e_job_log", format!("SELECT * FROM e2e_job_log WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))")),
            OrgTable::rows("e2e_scenario", format!("SELECT * FROM e2e_scenario WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))")),
            OrgTable::rows("e2e_job_file", format!("SELECT * FROM e2e_job_file WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))")),
            // The files of test runs stay out of the archive; what they were does not.
            OrgTable::rows("e2e_artifact", format!("SELECT id, run_id, path, kind, size, created_at, org_id, project_id FROM e2e_artifact WHERE run_id IN ({runs})")),
            OrgTable::rows("e2e_artifact_removed", format!("SELECT * FROM e2e_artifact_removed WHERE run_id IN ({runs})")),
            OrgTable::rows("e2e_finding_issue", format!("SELECT * FROM e2e_finding_issue WHERE run_id IN ({runs})")),
            OrgTable::of_projects("e2e_catalog"),
            OrgTable::of_projects("e2e_library_step"),
            OrgTable::rows(
                "e2e_library_step_revision",
                format!("SELECT * FROM e2e_library_step_revision WHERE step_id IN (SELECT id FROM e2e_library_step WHERE project_id IN ({ORG_PROJECTS}))"),
            ),
            OrgTable::of_projects("e2e_library_scenario"),
            OrgTable::rows(
                "e2e_library_scenario_step",
                format!("SELECT * FROM e2e_library_scenario_step WHERE scenario_id IN (SELECT id FROM e2e_library_scenario WHERE project_id IN ({ORG_PROJECTS}))"),
            ),
            OrgTable::rows("e2e_library_scenario_run", format!("SELECT * FROM e2e_library_scenario_run WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))")),
            OrgTable::rows("e2e_library_run_step", format!("SELECT * FROM e2e_library_run_step WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))")),
            // Test files go with their bytes (`org_files`), where `archive_path` says; where the
            // server keeps them does not.
            OrgTable::rows(
                "e2e_test_file",
                format!(
                    "SELECT id, project_id, org_id, name, mime, size, sha256, uploaded_by, created_at, 'files/e2e-test-files/' || id || '/' || name AS archive_path
                     FROM e2e_test_file WHERE project_id IN ({ORG_PROJECTS})"
                ),
            ),
            OrgTable::rows("e2e_job_test_file", format!("SELECT * FROM e2e_job_test_file WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))")),
            // The checks of scenario runs against their expected files (TEAM-89); where the server
            // keeps the expected file's bytes does not go.
            OrgTable::rows(
                "e2e_scenario_run_check",
                format!(
                    "SELECT job_id, expected_file_id, expected_name, expected_sha256, download_position, download_path, download_redaction, outcome, differences, download_artifact_id, checked_at
                     FROM e2e_scenario_run_check WHERE job_id IN (SELECT id FROM e2e_job WHERE project_id IN ({ORG_PROJECTS}))"
                ),
            ),
            OrgTable::of_org("e2e_runner"),
            OrgTable::of_org("e2e_storage"),
            // Storage nodes are the instance operator's: where an organization's recordings are
            // kept is no data of its own, and a node's address and keys never leave the server.
            OrgTable::left("e2e_storage_node", "the instance operator's storage nodes"),
            OrgTable::left("e2e_org_storage_node", "which storage node the instance's operator chose for the organization's recordings"),
            OrgTable::left("e2e_storage_node_removal", "files on storage nodes whose rows are gone, waiting to be removed there"),
            OrgTable::of_projects("e2e_project_storage"),
            OrgTable::of_projects("e2e_project_limit"),
        ]
    }

    /// The bytes of the organization's test files (TEAM-89), which its archive holds.
    fn org_files(&self, app: &App, connection: &Connection, org_id: Id) -> ApiResult<Vec<(String, std::path::PathBuf)>> {
        test_files::archive_files(app, connection, org_id)
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::routes())
    }

    /// The secrets of a project's test runs are kept under its id.
    /// Their runners in that organization: a runner works with its person's token, which went with
    /// the membership, and one called by its id there must not be theirs any more.
    fn member_removed(&self, tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
        tx.execute("DELETE FROM e2e_runner WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;

        Ok(())
    }

    /// The jobs they asked for that are not over yet: no runner would take one. The log of a job
    /// whose recording they sent later does not name them any more; the name of a runner they had
    /// stays on what it did, as after they leave.
    fn account_deleting(&self, tx: &Tx, person: &User) -> ApiResult<Option<AfterDeletion>> {
        jobs::call_off_all(tx, person.id)?;
        jobs::forget_sender(tx, person.id)?;

        Ok(None)
    }

    /// Its secrets and the passwords of its test accounts go with it (deleting an organization
    /// deletes each of its projects this way too, `projects::remove_project`).
    fn project_deleting(&self, tx: &Tx, project_id: Id) -> ApiResult<()> {
        settings::forget_secrets(tx, project_id)
    }

    /// The test runs and jobs of an organization that is being deleted (TEAM-63): their results,
    /// files and job logs first, a batch of rows at a time, then the runs a few at a time, each
    /// run's folder of artifacts going from disk once its batch has committed (a new run never gets
    /// the id of one of them: `ingest::LAST_DELETED`), then the jobs. The steps of its scenarios go
    /// before its test files, which they name, and each test file is noted to go from disk with its
    /// batch. Its runners go with the rest of its rows, and the step library and its scenarios with
    /// their projects.
    fn org_deleting(&self, app: &App, org_id: Id) -> ApiResult<Vec<Removed>> {
        let runs_of = "SELECT r.id FROM e2e_run r JOIN project p ON p.id = r.project_id WHERE p.org_id = ?1";
        let jobs_of = "SELECT j.id FROM e2e_job j JOIN project p ON p.id = j.project_id WHERE p.org_id = ?1";
        let scenarios_of = "SELECT s.id FROM e2e_library_scenario s JOIN project p ON p.id = s.project_id WHERE p.org_id = ?1";
        let mut removed = Vec::new();

        // `e2e_job_log` has no row ids: its rows are known by job and line.
        for (what, table, key, parent, owners) in [
            ("test results", "e2e_result", "rowid", "run_id", runs_of),
            ("test run files", "e2e_artifact", "rowid", "run_id", runs_of),
            ("test job log lines", "e2e_job_log", "(job_id, seq)", "job_id", jobs_of),
            ("tests made from explorations", "e2e_scenario", "(job_id, position)", "job_id", jobs_of),
            ("tests of scenario runs", "e2e_job_file", "(job_id, path)", "job_id", jobs_of),
            ("test files of scenario runs", "e2e_job_test_file", "(job_id, file_id)", "job_id", jobs_of),
            ("steps of scenarios", "e2e_library_scenario_step", "(scenario_id, position)", "scenario_id", scenarios_of),
            ("steps of scenario runs", "e2e_library_run_step", "(job_id, position)", "job_id", jobs_of),
            ("scenario runs", "e2e_library_scenario_run", "rowid", "job_id", jobs_of),
            ("checks of scenario runs", "e2e_scenario_run_check", "rowid", "job_id", jobs_of),
        ] {
            let columns = key.trim_matches(|c| c == '(' || c == ')');
            let rows = org_deletion::in_batches(app, |tx| {
                Ok(tx.execute(
                    &format!("DELETE FROM {table} WHERE {key} IN (SELECT {columns} FROM {table} WHERE {parent} IN ({owners}) LIMIT ?2)"),
                    (org_id, retention::BATCH as i64),
                )?)
            })?;
            removed.push(Removed::rows(what, rows));
        }

        removed.push(test_files::delete_of_org(app, org_id)?);

        let runs = org_deletion::in_batches(app, |tx| {
            let runs: Vec<Id> = query_all(tx, &format!("{runs_of} ORDER BY r.id LIMIT ?2"), (org_id, org_deletion::SMALL_BATCH as i64), |row| row.get(0))?;

            for run_id in &runs {
                org_deletion::remove_file_later(tx, org_id, &artifacts::run_folder(*run_id))?;
                tx.execute("DELETE FROM e2e_run WHERE id = ?1", [run_id])?;
            }

            if let Some(highest) = runs.iter().max() {
                let last: Id = get_setting(tx, ingest::LAST_DELETED)?.unwrap_or(0);
                set_setting(tx, ingest::LAST_DELETED, &last.max(*highest))?;
            }

            Ok(runs.len())
        })?;
        removed.push(Removed::rows("test runs", runs));

        let jobs = org_deletion::in_batches(app, |tx| {
            Ok(tx.execute(&format!("DELETE FROM e2e_job WHERE id IN ({jobs_of} ORDER BY j.id LIMIT ?2)"), (org_id, org_deletion::SMALL_BATCH as i64))?)
        })?;
        removed.push(Removed::rows("test jobs", jobs));

        Ok(removed)
    }

    /// The recordings of the organization's runs, once uploaded longer ago than `RECORDING_DAYS`,
    /// from disk too. The runs, their results and their other files stay.
    fn clean_up(&self, app: &App, org_id: Option<Id>, now: chrono::DateTime<chrono::Utc>) -> ApiResult<Vec<Removed>> {
        let Some(org_id) = org_id else { return Ok(Vec::new()) };
        let (rows, files) = artifacts::expire(app, org_id, now)?;

        Ok(vec![Removed { what: "test recordings", rows, files }])
    }

    /// What the files of the organization's runs and its test files take (TEAM-63, TEAM-89,
    /// `services::storage`): the running total the triggers on `e2e_artifact` and `e2e_test_file` keep.
    fn stored_bytes(&self, connection: &Connection, org_id: Id) -> ApiResult<i64> {
        Ok(query_one(connection, "SELECT used_bytes FROM e2e_storage WHERE org_id = ?1", [org_id], |row| row.get(0))?.unwrap_or(0))
    }

    /// Counts that total again from the rows of `e2e_artifact` and `e2e_test_file`, and each
    /// project's (`limits::recount_projects`).
    fn recount_stored_bytes(&self, connection: &Connection) -> ApiResult<Vec<Id>> {
        let total = "((SELECT coalesce(sum(size), 0) FROM e2e_artifact a WHERE a.org_id = o.id) + (SELECT coalesce(sum(size), 0) FROM e2e_test_file f WHERE f.org_id = o.id))";
        let mut wrong: Vec<Id> = query_all(
            connection,
            &format!("SELECT o.id FROM organization o LEFT JOIN e2e_storage s ON s.org_id = o.id WHERE coalesce(s.used_bytes, 0) != {total} ORDER BY o.id"),
            [],
            |row| row.get(0),
        )?;

        connection.execute(
            &format!("INSERT INTO e2e_storage (org_id, used_bytes) SELECT o.id, {total} FROM organization o WHERE true ON CONFLICT (org_id) DO UPDATE SET used_bytes = excluded.used_bytes"),
            [],
        )?;

        wrong.extend(limits::recount_projects(connection)?);
        wrong.sort_unstable();
        wrong.dedup();

        Ok(wrong)
    }

    /// A deleted issue takes its test links with it, and a deleted project the files of its runs
    /// and its test files.
    fn on_event(&self, app: &App, event: &Event) {
        if event.kind == "project.deleted" {
            if let Err(error) = artifacts::sweep(app) {
                tracing::warn!("could not remove the test artifacts of a deleted project: {}", error.message);
            }

            if let Err(error) = test_files::sweep(app) {
                tracing::warn!("could not remove the test files of a deleted project: {}", error.message);
            }
        } else if event.kind != "issue.deleted" {
            return;
        }

        if let Err(error) = app.db.write(|tx| ingest::forget_orphans(tx)) {
            tracing::warn!("could not drop test links of a deleted issue: {}", error.message);
        }
    }

    /// My issues with failing tests.
    fn dashboard(&self, connection: &Connection, viewer: &AuthUser) -> ApiResult<Option<Value>> {
        Ok(routes::dashboard(connection, viewer)?.map(serde_json::to_value).transpose()?)
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "get_issue_tests",
                description: "The end-to-end tests that verify an issue: each test's last result (passed, failed, flaky, skipped), when it ran, on which branch and commit, the failure message, and its recent history. Use it to check whether the behaviour an issue describes actually works.",
                input_schema: json!({ "type": "object", "properties": { "key": { "type": "string", "description": "Issue key, e.g. WEB-12" } }, "required": ["key"] }),
                read_only: true,
            },
            ToolSpec {
                name: "list_failing_tests",
                description: "The end-to-end tests of a project that fail or are flaky in their latest run, with file and line, failure message, branch and commit, and the issues each one verifies; plus the project's latest run of its suite (an exploration of the app is none).",
                input_schema: json!({ "type": "object", "properties": { "projectKey": { "type": "string", "description": "Project key, e.g. WEB" } }, "required": ["projectKey"] }),
                read_only: true,
            },
            ToolSpec {
                name: "list_explorations",
                description: "Page with beforeRunId until nextBeforeRunId is null. Filter by runIds for a batch. Past explorations of a project's app by an AI agent, newest first: each one's run id, job id, when it started and finished, its status and goal, the test account it signed in as (name only), how many steps it ran, how long it took (durationMs) and what its model cost (costUsd, US dollars), how many findings it made, how many of those were new and how many an earlier exploration of the project had already reported (newFindings, repeatedFindings, matched by title and path), and how many were already filed as issues. Use it to learn what earlier explorations covered before starting another; read one in full with get_exploration.",
                input_schema: explorations::list_tool_schema(),
                read_only: true,
            },
            ToolSpec {
                name: "get_exploration",
                description: "One past exploration of a project's app: its goal, the test account it signed in as, how it ended and the agent's summary, every step with how it went, how long it took and what its model cost, every finding (title, kind, severity, what was expected and what happened, the steps to reproduce it, the issue it was filed as, and whether an earlier exploration of the project had already reported it: repeated) with the counts of new and repeated findings, and the library steps saved from it. Secret values and test-account passwords of 6 characters or more are shown as their names; a shorter one, and one that is a test account's login, are not hidden.",
                input_schema: explorations::get_tool_schema(),
                read_only: true,
            },
            ToolSpec {
                name: "list_findings",
                description: "Findings for one exploration, including severity, reproduction steps, repeat flags and visible issue keys.",
                input_schema: explorations::get_tool_schema(),
                read_only: true,
            },
            ToolSpec {
                name: "list_scenarios",
                description: "Scenario verification jobs for one exploration, newest first, with test verdicts, omission reasons and pull request numbers.",
                input_schema: explorations::get_tool_schema(),
                read_only: true,
            },
            ToolSpec {
                name: "get_exploration_artifacts",
                description: "Stored artifacts for one exploration, with sizes and authenticated relative download URLs. No file contents.",
                input_schema: explorations::get_tool_schema(),
                read_only: true,
            },
        ]
    }

    fn call_tool(&self, app: &App, user: &AuthUser, name: &str, arguments: &Value) -> Option<ApiResult<Value>> {
        match name {
            "get_issue_tests" => Some(app.read(|connection| {
                let key = arguments["key"].as_str().ok_or_else(|| ApiError::bad_request("\"key\" is required"))?;
                let (issue_id, _) = issue_access(connection, user, key)?;
                let issue = row_by_id(app, connection, issue_id)?;
                let panel = routes::issue_panel(connection, &issue, user)?.unwrap_or(E2eIssuePanel { state: None, tests: Vec::new() });

                Ok(json!({ "key": issue.key, "summary": issue.summary, "state": panel.state, "tests": panel.tests }))
            })),
            "list_failing_tests" => Some(app.read(|connection| {
                let key = arguments["projectKey"].as_str().ok_or_else(|| ApiError::bad_request("\"projectKey\" is required"))?;
                let access = project_access(connection, user, key)?;
                let tests = project_tests(connection, user, access.id)?;
                let with = |status: E2eStatus| tests.iter().filter(|test| test.status == Some(status)).map(brief).collect::<Vec<_>>();

                Ok(json!({
                    "projectKey": access.key,
                    "latestRun": latest_suite_run(connection, access.id)?,
                    "tests": tests.len(),
                    "failing": with(E2eStatus::Failed),
                    "flaky": with(E2eStatus::Flaky),
                }))
            })),
            "list_explorations" => Some(app.read(|connection| explorations::list(app, connection, user, arguments))),
            "get_exploration" => Some(app.read(|connection| explorations::get(app, connection, user, arguments))),
            "list_findings" => Some(app.read(|connection| explorations::findings(app, connection, user, arguments))),
            "list_scenarios" => Some(app.read(|connection| explorations::scenarios(app, connection, user, arguments))),
            "get_exploration_artifacts" => Some(app.read(|connection| explorations::artifacts(app, connection, user, arguments))),
            _ => None,
        }
    }

    fn runners(&self, connection: &Connection, viewer: &AuthUser, now: chrono::DateTime<chrono::Utc>) -> ApiResult<Vec<hub_core::runners::Runner>> {
        runners::known(connection, viewer, now)
    }

    /// Jobs whose runner went quiet are failed here when nobody is looking at them, and
    /// files no run names any more are removed.
    fn start(&self, app: &App) {
        start_storage_nodes(app);
        let app = app.clone();

        // Before any comparison of this server's: checks a comparison started and never decided
        // were being compared when the server stopped (TEAM-89).
        if let Err(error) = result_check::abandon_unfinished(&app) {
            tracing::warn!("could not decide the comparisons the server stopped in: {}", error.message);
        }

        let spawned = std::thread::Builder::new().name("e2e-jobs".to_string()).spawn(move || {
            let mut swept: Option<Instant> = None;

            // Once: tests whose last result an exploration gave before the suite's runs had the say.
            if let Err(error) = ingest::refresh_explored_tests(&app) {
                tracing::warn!("could not refresh the tests explorations last ran: {}", error.message);
            }

            // Once: test accounts that still name two of the project's secrets get a login and a
            // password of their own (TEAM-89). A project missed here is done at its next save or claim.
            if let Err(error) = settings::migrate_all_accounts(&app) {
                tracing::warn!("could not give the test accounts a login and password of their own: {}", error.message);
            }

            loop {
                if app.module_enabled("e2e") {
                    if let Err(error) = jobs::fail_stale(&app) {
                        tracing::warn!("could not check for jobs without a runner: {}", error.message);
                    }

                    if let Err(error) = scenarios::recover_deliveries(&app) {
                        tracing::warn!("could not open the pull requests of verified tests left behind: {}", error.message);
                    }

                    // Scenario runs that ended and whose result was not compared with the expected
                    // file yet (TEAM-89): after a restart, or a job ended for a runner gone quiet.
                    // Started on threads of their own, as many as there are free slots (TEAM-97):
                    // this thread never waits for a comparison.
                    if let Err(error) = result_check::compare_pending(&app) {
                        tracing::warn!("could not compare the results of scenario runs: {}", error.message);
                    }

                    if swept.is_none_or(|at| at.elapsed() > SWEEP_EVERY) {
                        swept = Some(Instant::now());

                        if let Err(error) = artifacts::sweep(&app) {
                            tracing::warn!("could not sweep test artifacts: {}", error.message);
                        }

                        if let Err(error) = test_files::sweep(&app) {
                            tracing::warn!("could not sweep test files: {}", error.message);
                        }
                    }
                }

                std::thread::sleep(CHECK_JOBS_EVERY);
            }
        });

        if let Err(error) = spawned {
            tracing::error!("could not start the test jobs thread: {error}");
        }
    }

    fn seed_demo(&self, app: &App, language: DemoLanguage) -> ApiResult<()> {
        seed::seed_demo(app, language)
    }

    fn search_fields(&self) -> &dyn hub_app::module::SearchFields {
        self
    }

    fn issue_presentation(&self) -> &dyn hub_app::module::IssuePresentation {
        self
    }

    fn scheduled_tasks(&self) -> &dyn hub_app::module::ScheduledTasks {
        self
    }
}

impl hub_app::module::SearchFields for E2eModule {
    fn query_fields(&self) -> Vec<QueryFieldInfo> {
        vec![QueryFieldInfo::new("tests", &[], "module", "tests = failing")]
    }

    fn compile_field(&self, _connection: &Connection, clause: &Clause, _scope: &QueryScope) -> Option<ApiResult<FieldSql>> {
        match clause.field.to_lowercase().as_str() {
            "tests" => Some(tests_condition(clause)),
            _ => None,
        }
    }
}

impl hub_app::module::IssuePresentation for E2eModule {
    fn decorate_issues(&self, connection: &Connection, rows: &mut [IssueRow]) -> ApiResult<()> {
        let ids: Vec<Id> = rows.iter().map(|row| row.id).collect();
        let mut marks = badges(connection, &ids)?;

        for row in rows {
            if let Some(badge) = marks.remove(&row.id) {
                row.ext.insert("e2e".to_string(), serde_json::to_value(badge)?);
            }
        }

        Ok(())
    }

    fn issue_panel(&self, _app: &App, connection: &Connection, issue: &IssueRow, viewer: &AuthUser) -> ApiResult<Option<Value>> {
        Ok(routes::issue_panel(connection, issue, viewer)?.map(serde_json::to_value).transpose()?)
    }
}

impl hub_app::module::ScheduledTasks for E2eModule {
    fn task_kinds(&self) -> Vec<hub_core::schedule::TaskKind> {
        scheduled::kinds()
    }

    fn start_task(
        &self,
        app: &App,
        task: &hub_core::schedule::ScheduledTask,
        actor: &AuthUser,
    ) -> Option<ApiResult<hub_core::schedule::TaskStarted>> {
        scheduled::start(app, task, actor)
    }

    fn task_field_options(
        &self,
        app: &App,
        connection: &Connection,
        viewer: &AuthUser,
        project: &hub_app::access::ProjectAccess,
        kind: &str,
        field: &str,
    ) -> Option<ApiResult<Vec<hub_core::schedule::TaskOption>>> {
        scheduled::field_options(app, connection, viewer, project, kind, field)
    }
}
