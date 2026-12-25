use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::HeaderMap;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use hub_app::access::{not_archived, project_access, project_access_by_id, visible_projects};
use hub_app::auth::RunnerOrMember;
use hub_app::db::{query_all, query_one};
use hub_app::services::issues::issue_access;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{Id, IssueRow};
use rusqlite::types::Value as SqlValue;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

use crate::ingest::{delete_run, delete_test, project_keys, refresh_run_tests, set_manual_link, store_run, RunMeta};
use crate::model::{bug_type_id, count_tests, latest_suite_run, project_explorations, project_runs, project_tests, run_by_id, run_results, state_of, tests_of_issues, IS_ASIDE, IS_EXPLORATION, IS_EXPLORATION_TEST, IS_SCENARIO_RUN};
use crate::types::{
    E2eDashboard, E2eDashboardIssue, E2eExplorationTrend, E2eExplorations, E2eFileFindings, E2eFindingIssues, E2eIngestResult, E2eIssuePanel, E2eProjectTests, E2eRunDetail, E2eSession,
};
use crate::{artifacts, branches, catalog, findings, jobs, library, library_scenarios, limits, report, scenarios, session, settings, storage_nodes, test_files};

type Reply<T> = ApiResult<Json<T>>;

/// A report with every step of a long suite is large; screenshots and videos are not in it.
const MAX_REPORT_BYTES: usize = 64 * 1024 * 1024;
const RUNS_SHOWN: i64 = 40;
/// Explorations a page of them holds unless asked for fewer, and the most it holds.
const EXPLORATIONS_SHOWN: i64 = 40;
const MAX_EXPLORATIONS_SHOWN: i64 = 100;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}", get(project_page))
        .route("/projects/{key}/runs", post(post_run).layer(DefaultBodyLimit::max(MAX_REPORT_BYTES)))
        .route("/projects/{key}/explorations", get(explorations))
        .route("/projects/{key}/explorations/trend", get(exploration_trend))
        .route("/runs/{id}", get(run_detail).delete(remove_run))
        .route("/runs/{id}/finding-issues", post(file_findings))
        .route("/results/{id}", get(result_session))
        .route("/tests/{id}", delete(remove_test))
        .route("/tests/{id}/issues/{issue_key}", put(link_issue).delete(unlink_issue))
        .merge(settings::routes())
        .merge(jobs::routes())
        .merge(catalog::routes())
        .merge(branches::routes())
        .merge(artifacts::routes())
        .merge(scenarios::routes())
        .merge(library::routes())
        .merge(library_scenarios::routes())
        .merge(test_files::routes())
        .merge(storage_nodes::routes())
        .merge(limits::routes())
}

fn base_url(app: &App) -> &str {
    app.config.base_url.trim_end_matches('/')
}

pub fn ingest_url(app: &App, project_key: &str) -> String {
    format!("{}/api/m/e2e/projects/{project_key}/runs", base_url(app))
}

/// The run's page, naming the organization of its project: project keys are unique only within
/// an organization, and the link is printed by a CI job for whoever opens it (TEAM-62).
pub(crate) fn run_url(app: &App, project_key: &str, run_id: Id, org_id: Id) -> String {
    format!("{}/p/{project_key}/tests?run={run_id}&org={org_id}", base_url(app))
}

fn load_project(app: &App, user: &AuthUser, key: &str) -> ApiResult<E2eProjectTests> {
    let access = app.read(|connection| project_access(connection, user, key))?;
    // Two independent reads, each on its own connection.
    let (runs, tests) = rayon::join(
        || app.read(|connection| project_runs(connection, access.id, RUNS_SHOWN)),
        || app.read(|connection| project_tests(connection, user, access.id)),
    );
    let (runs, tests) = (runs?, tests?);
    // The latest run is the suite's: the runs list also holds explorations, which are no run of its tests.
    let (bug_type_id, latest_run) = app.read(|connection| Ok((bug_type_id(connection, access.id)?, latest_suite_run(connection, access.id)?)))?;

    Ok(E2eProjectTests {
        latest_run,
        counts: count_tests(&tests),
        runs,
        tests,
        can_edit: access.can_edit(),
        can_admin: access.require_admin().is_ok(),
        ingest_url: ingest_url(app, &access.key),
        base_url: base_url(app).to_string(),
        org_id: user.org,
        bug_type_id,
        project_key: access.key,
    })
}

async fn project_page(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<E2eProjectTests> {
    app.run(move |app| load_project(app, &user, &key)).await.map(Json)
}

/// A page of explorations: `?before=<run id>` for those before it, `?limit=` how many.
#[derive(Deserialize)]
struct Page {
    before: Option<Id>,
    limit: Option<i64>,
}

/// The project's past explorations, newest first, a page at a time, for anyone who sees the project.
async fn explorations(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Query(page): Query<Page>) -> Reply<E2eExplorations> {
    let limit = page.limit.unwrap_or(EXPLORATIONS_SHOWN).clamp(1, MAX_EXPLORATIONS_SHOWN);

    app.run(move |app| {
        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;
            let (mut explorations, more) = project_explorations(connection, access.id, page.before, limit)?;
            crate::metrics::fill(app, connection, access.id, &mut explorations)?;

            Ok(E2eExplorations { explorations, more })
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct TrendQuery {
    limit: Option<i64>,
}

/// The project's newest explorations, oldest first (`?limit=` how many, `metrics::TREND_SHOWN`
/// unless given), for the trend on its Tests page: for anyone who sees the project.
async fn exploration_trend(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Query(query): Query<TrendQuery>) -> Reply<E2eExplorationTrend> {
    let limit = crate::metrics::trend_limit(query.limit);

    app.run(move |app| {
        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;
            let (mut explorations, _) = project_explorations(connection, access.id, None, limit)?;
            crate::metrics::fill(app, connection, access.id, &mut explorations)?;
            explorations.reverse();

            Ok(E2eExplorationTrend { explorations })
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct WithMeta {
    meta: Option<Value>,
}

/// The job a posted report belongs to, when a runner posts it: `?job=<id>`.
#[derive(Deserialize)]
struct OfJob {
    job: Option<Id>,
}

/// Takes a run report: the framework's JSON document as it is (optionally with a `meta`
/// object beside `run`), or JUnit XML. Branch, commit, pull request, CI address, run name
/// and, for a report without one, a run id can also come as query parameters. A runner
/// names its job with `job`, and the stored run is tied to it.
async fn post_run(
    State(app): State<App>,
    RunnerOrMember(user): RunnerOrMember,
    Path(key): Path<String>,
    Query(query): Query<RunMeta>,
    Query(of_job): Query<OfJob>,
    headers: HeaderMap,
    body: Bytes,
) -> Reply<E2eIngestResult> {
    let content_type = headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(String::from);

    app.run(move |app| {
        // Whether the caller may post is settled before the report is read.
        let projects = app.read(|connection| {
            project_access(connection, &user, &key)?.require_edit()?;
            project_keys(connection, user.org)
        })?;

        if user.runner.is_some() && of_job.job.is_none() {
            return Err(ApiError::forbidden("A runner sends the report of a job it holds: name the job with ?job="));
        }

        let mut run = report::parse(&body, content_type.as_deref())?;
        run.find_issue_keys(&projects);

        // The report of a scenario's run (TEAM-84): its test is no test of the suite, so a key in the
        // scenario's name links it to no issue. Known by its job alone, which is tied after the run
        // is stored, so asked here.
        let scenario_run = match of_job.job {
            Some(job_id) => app.read(|connection| jobs::kind_of(connection, job_id))? == Some(crate::types::E2eJobKind::ScenarioRun),
            None => false,
        };

        if scenario_run {
            run.results.iter_mut().for_each(|result| result.issue_keys.clear());
        }

        // Each step of a scenario's run takes its result from the report as it is: `ParsedRun` keeps
        // no step of an attempt.
        let document: Option<Value> = match (scenario_run, run.format) {
            (true, "json") => serde_json::from_slice(&body).ok(),
            _ => None,
        };

        let in_body = match run.format {
            "json" => serde_json::from_slice::<WithMeta>(&body).ok().and_then(|document| document.meta),
            _ => None,
        };
        let in_body: RunMeta = match in_body {
            Some(meta) => serde_json::from_value(meta).map_err(|error| ApiError::bad_request(format!("\"meta\" is not understood: {error}")))?,
            None => RunMeta::default(),
        };
        let stored = app.write(user.actor(), |tx| {
            let access = project_access(tx, &user, &key)?;
            access.require_edit()?;

            if let Some(job_id) = of_job.job {
                jobs::check_report_job(tx, &user, job_id, access.id)?;
            }

            let stored = store_run(tx, Some(&user), access.id, &run, query.or(in_body))?;

            // A report whose run id is known is the run stored before: for a runner with a credential of
            // its own that must be its own job's, or the report would tie another run to the job.
            if !stored.created {
                jobs::refuse_run_of_another(tx, &user, stored.run_id)?;
            }

            if let Some(job_id) = of_job.job {
                jobs::tie_run(tx, job_id, stored.run_id, &run)?;

                // Tied to an `explore` job, the run is an exploration, which `store_run` may not have
                // known: its sign-in gives way to what the suite's runs said of it.
                if stored.created && run.explore.is_some() && is_exploration_run(tx, stored.run_id)? {
                    refresh_run_tests(tx, stored.run_id)?;
                }

                // So does a scenario's run: its results give way to the suite's.
                if stored.created && scenario_run {
                    refresh_run_tests(tx, stored.run_id)?;
                }

                if scenario_run {
                    library_scenarios::record_step_results(tx, job_id, document.as_ref().unwrap_or(&Value::Null))?;
                }
            }

            // An exploration's steps that name a path of the library are uses of it (`stale.rs`).
            if run.explore.is_some() && is_exploration_run(tx, stored.run_id)? {
                crate::stale::note_exploration(tx, access.id, stored.run_id)?;
            }

            Ok(stored)
        })?;

        app.read(|connection| {
            let (run, _) = run_by_id(connection, stored.run_id)?.ok_or_else(|| ApiError::not_found("Run"))?;
            let linked_issues = match stored.issues.is_empty() {
                true => Vec::new(),
                false => {
                    let ids = stored.issues.iter().map(Id::to_string).collect::<Vec<_>>().join(", ");

                    query_all(connection, &format!("SELECT key FROM issue WHERE id IN ({ids}) ORDER BY project_id, number"), [], |row| row.get(0))?
                }
            };

            Ok(E2eIngestResult { url: run_url(app, &run.project_key, run.id, user.org), run, created: stored.created, linked_issues })
        })
    })
    .await
    .map(Json)
}

async fn run_detail(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eRunDetail> {
    app.run(move |app| {
        app.read(|connection| {
            let (run, project_id) = run_by_id(connection, id)?.ok_or_else(|| ApiError::not_found("Run"))?;
            project_access_by_id(connection, &user, project_id).map_err(|_| ApiError::not_found("Run"))?;

            let explore: Option<String> = connection.query_row("SELECT explore FROM e2e_run WHERE id = ?1", [id], |row| row.get(0))?;
            let explore = explore.and_then(|text| serde_json::from_str(&text).ok());

            let job_id = jobs::job_of_run(connection, id)?;
            let brief: Option<String> = match job_id {
                Some(job_id) => connection.query_row("SELECT brief FROM e2e_job WHERE id = ?1", [job_id], |row| row.get(0))?,
                None => None,
            };

            Ok(E2eRunDetail {
                results: run_results(connection, &user, id)?,
                job_id,
                brief,
                finding_issues: findings::finding_issues(connection, &user, id)?,
                run,
                explore,
            })
        })
    })
    .await
    .map(Json)
}

/// Files findings of the run's exploration as issues, each linked to its finding; for those who
/// may edit the project. One finding or all of them at once.
async fn file_findings(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<E2eFileFindings>) -> Reply<E2eFindingIssues> {
    app.run_blocking(move |app| findings::file_findings(app, &user, id, &request)).await.map(Json)
}

/// One result of a run with what its report said happened: the session view's data.
async fn result_session(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eSession> {
    app.run(move |app| app.read(|connection| session::load(connection, &user, id, base_url(app)))).await.map(Json)
}

async fn remove_run(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let (_, project_id) = run_by_id(tx, id)?.ok_or_else(|| ApiError::not_found("Run"))?;
            project_access_by_id(tx, &user, project_id).map_err(|_| ApiError::not_found("Run"))?.require_admin()?;

            delete_run(tx, id, project_id)
        })?;
        // The rows went with the run; its recordings and screenshots are files.
        artifacts::remove_run_files(app, id);

        Ok(())
    })
    .await?;

    Ok(Json(Value::Null))
}

/// The project a test belongs to, for a caller who may edit it.
fn editable_test(connection: &Connection, user: &AuthUser, test_id: Id) -> ApiResult<Id> {
    let project_id: Id = query_one(connection, "SELECT project_id FROM e2e_test WHERE id = ?1", [test_id], |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Test"))?;
    project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Test"))?.require_edit()?;

    Ok(project_id)
}

async fn remove_test(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let project_id = editable_test(tx, &user, id)?;
            delete_test(tx, id)?;

            tx.emit("e2e.run", Some(project_id), None, serde_json::json!({ "testId": id, "deleted": true }))
        })
    })
    .await?;

    Ok(Json(Value::Null))
}

/// Whether the run was an exploration of the app (`IS_EXPLORATION`).
fn is_exploration_run(connection: &Connection, run_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, &format!("SELECT {IS_EXPLORATION} FROM e2e_run r WHERE r.id = ?1"), [run_id], |row| row.get::<_, bool>(0))?.unwrap_or(false))
}

/// Whether the test was seen in scenarios' runs alone (TEAM-84): its last run is one, which it is
/// only when no run of the suite has it (`ingest::refresh_tests`). It verifies no issue either.
fn is_scenario_result(connection: &Connection, test_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, &format!("SELECT 1 FROM e2e_test t JOIN e2e_run r ON r.id = t.last_run_id WHERE t.id = ?1 AND {IS_SCENARIO_RUN}"), [test_id], |row| row.get::<_, i64>(0))?.is_some())
}

/// Whether the test is the result of an exploration (`project_tests` leaves it out): it verifies
/// no issue, so linking it would count an exploration among an issue's tests. Each of its results
/// says so (`E2eRunResult.exploration`), for "Create bug" not to make an issue it cannot link.
fn is_exploration_result(connection: &Connection, test_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, &format!("SELECT 1 FROM e2e_test t WHERE t.id = ?1 AND {IS_EXPLORATION_TEST}"), [test_id], |row| row.get::<_, i64>(0))?.is_some())
}

async fn set_link(app: App, user: AuthUser, test_id: Id, issue_key: String, linked: bool) -> Reply<Value> {
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            editable_test(tx, &user, test_id)?;

            if linked && is_exploration_result(tx, test_id)? {
                return Err(ApiError::bad_request("The result of an exploration is no test and verifies no issue"));
            }

            if linked && is_scenario_result(tx, test_id)? {
                return Err(ApiError::bad_request("The test of a scenario run in team-hub is no test of the suite and verifies no issue"));
            }

            let (issue_id, _) = issue_access(tx, &user, &issue_key)?;

            set_manual_link(tx, test_id, issue_id, linked)
        })
    })
    .await?;

    Ok(Json(Value::Null))
}

/// Links a test to an issue by hand; the link survives later runs.
async fn link_issue(State(app): State<App>, user: AuthUser, Path((id, issue_key)): Path<(Id, String)>) -> Reply<Value> {
    set_link(app, user, id, issue_key, true).await
}

/// Removes a link, whether a run or a person made it; later runs do not bring it back.
async fn unlink_issue(State(app): State<App>, user: AuthUser, Path((id, issue_key)): Path<(Id, String)>) -> Reply<Value> {
    set_link(app, user, id, issue_key, false).await
}

/// The issue's tests. None when it has none and its project has never received a run of its
/// suite (an exploration is none), so the panel only shows up where tests are in use.
pub fn issue_panel(connection: &Connection, issue: &IssueRow, viewer: &AuthUser) -> ApiResult<Option<E2eIssuePanel>> {
    let tests: Vec<_> =
        tests_of_issues(connection, viewer, "i.id = ?", vec![SqlValue::Integer(issue.id)])?.into_iter().map(|(_, test)| test).collect();

    if tests.is_empty() {
        let in_use: Option<Id> = query_one(
            connection,
            &format!("SELECT r.id FROM e2e_run r WHERE r.project_id = ?1 AND NOT {IS_ASIDE} LIMIT 1"),
            [issue.project_id],
            |row| row.get(0),
        )?;

        if in_use.is_none() {
            return Ok(None);
        }
    }

    Ok(Some(E2eIssuePanel { state: state_of(&tests), tests }))
}

/// The viewer's issues that have a failing test, finished ones first: an issue that is done
/// while its test fails is the one to look at.
pub fn dashboard(connection: &Connection, viewer: &AuthUser) -> ApiResult<Option<E2eDashboard>> {
    let (visible, mut params) = visible_projects(viewer, "i.project_id");
    params.insert(0, SqlValue::Integer(viewer.id));

    // Archived projects, and those that have this module switched off, stay out of the section.
    let on = format!("{} AND {}", hub_app::services::project_modules::on_in_project("e2e", "i.project_id"), not_archived("i.project_id"));
    let failing = tests_of_issues(connection, viewer, &format!("i.assignee_id = ? AND t.last_status = 'failed' AND {visible} AND {on}"), params)?;

    if failing.is_empty() {
        return Ok(None);
    }

    let ids = failing.iter().map(|(issue_id, _)| issue_id.to_string()).collect::<Vec<_>>().join(", ");
    let mut issues = query_all(
        connection,
        &format!(
            "SELECT i.id, i.key, i.summary, s.name, s.category = 'done' FROM issue i JOIN status s ON s.id = i.status_id
             WHERE i.id IN ({ids}) ORDER BY s.category = 'done' DESC, i.updated_at DESC LIMIT 20"
        ),
        [],
        |row| {
            Ok((
                row.get::<_, Id>(0)?,
                E2eDashboardIssue { key: row.get(1)?, summary: row.get(2)?, status: row.get(3)?, done: row.get(4)?, tests: Vec::new() },
            ))
        },
    )?;

    for (issue_id, test) in failing {
        if let Some((_, issue)) = issues.iter_mut().find(|(id, _)| *id == issue_id) {
            issue.tests.push(test);
        }
    }

    Ok(Some(E2eDashboard { issues: issues.into_iter().map(|(_, issue)| issue).collect() }))
}
