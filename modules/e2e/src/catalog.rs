//! The tests found on a branch before anything runs (`docs/e2e-jobs.md` → "Listing a branch's
//! tests"). Somebody picks a branch; a runner checks out the commit it points at and runs
//! `e2e list --reporter json`; what it found is kept per commit, so the next person who picks
//! that commit sees the list at once. Run reports never touch it.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use hub_app::access::project_access;
use hub_app::auth::RunnerOrMember;
use hub_app::db::{query_all, query_one};
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::jobs::{self, NewJob};
use crate::model::ANY_SUITE_RESULT;
use crate::report::TITLE_SEPARATOR;
use crate::types::{E2eCatalog, E2eCatalogState, E2eCatalogTest, E2eJobKind, E2eStatus, E2eSuiteFolder, E2eSuiteFolders};
use crate::{runners, settings};

type Reply<T> = ApiResult<Json<T>>;

/// What a runner may send: `e2e list` prints a few hundred bytes per test.
const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;
/// Tests kept from one listing; a suite with more is cut here.
pub const MAX_TESTS: usize = 20_000;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/catalog", get(catalog_state).post(ask_for_catalog))
        .route("/projects/{key}/suites", get(suite_folders))
        .route("/jobs/{id}/catalog", post(take_list).layer(DefaultBodyLimit::max(MAX_LIST_BYTES)))
}

/// One test, target and agent as `e2e list --reporter json` prints it (e2e ≥ 0.23). Only what
/// the catalog keeps is read.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedPair {
    /// The folder of the suite the runner listed it in (`docs/e2e-jobs.md` → "Finding the
    /// suites"); none from a runner that took the settings' folder.
    #[serde(default)]
    pub suite: Option<String>,
    pub file: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_path: Vec<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source: Option<ListedSource>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub disposition: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListedSource {
    pub line: i64,
}

/// What a runner sends: the pairs `e2e list --reporter json` printed, each marked with its
/// suite, and the suites it found. A runner that took the settings' folder sends the listing as
/// `e2e list` printed it, without either.
#[derive(Debug, Deserialize)]
pub struct Listing {
    pub pairs: Vec<ListedPair>,
    #[serde(default)]
    pub suites: Vec<ListedSuite>,
}

#[derive(Debug, Deserialize)]
pub struct ListedSuite {
    pub directory: String,
}

/// A test's title as a report gives it, so a listed test and a reported one are the same row.
fn joined_title(pair: &ListedPair) -> String {
    let parts: Vec<&str> = pair.title_path.iter().map(|part| part.trim()).filter(|part| !part.is_empty()).collect();

    match parts.is_empty() {
        true => pair.title.trim().to_string(),
        false => parts.join(TITLE_SEPARATOR),
    }
}

/// Folds the pairs of a listing into one test each, whatever targets and agents it runs on: a
/// test is its suite, file and title. Pairs a test filter left out are not tests of the suite
/// as it runs; a test skipped on every target keeps the reason.
pub fn fold(listing: Listing) -> Vec<E2eCatalogTest> {
    let mut tests: Vec<E2eCatalogTest> = Vec::new();
    let mut index: HashMap<(Option<String>, String, String), usize> = HashMap::new();

    for pair in listing.pairs {
        if pair.disposition.as_deref() == Some("filtered") || pair.file.trim().is_empty() {
            continue;
        }

        let title = joined_title(&pair);

        if title.is_empty() {
            continue;
        }

        let skipped = match pair.disposition.as_deref() {
            Some("skip") => Some(pair.reason.clone().unwrap_or_else(|| "skipped".to_string())),
            _ => None,
        };
        let suite = pair.suite.as_deref().map(|suite| suite.trim().trim_matches('/').to_string());
        let key = (suite.clone(), pair.file.clone(), title.clone());

        match index.get(&key) {
            Some(&at) => {
                let test = &mut tests[at];

                if let Some(target) = pair.target.filter(|target| !test.targets.contains(target)) {
                    test.targets.push(target);
                }

                // Skipped only when it is skipped everywhere.
                if skipped.is_none() {
                    test.skipped = None;
                }
            }
            None if tests.len() < MAX_TESTS => {
                index.insert(key, tests.len());
                tests.push(E2eCatalogTest {
                    suite,
                    file: pair.file,
                    title,
                    line: pair.source.map(|source| source.line).filter(|line| *line > 0),
                    tags: pair.tags,
                    setup: pair.kind.as_deref() == Some("setup"),
                    targets: pair.target.into_iter().collect(),
                    skipped,
                    status: None,
                });
            }
            None => {}
        }
    }

    tests
}

/// Fills in how each test ended the last time a run of the suite named it: a sign-in only
/// explorations ran has not ended in any (`model::ANY_SUITE_RESULT`).
fn with_status(connection: &Connection, project_id: Id, mut tests: Vec<E2eCatalogTest>) -> ApiResult<Vec<E2eCatalogTest>> {
    let known: BTreeMap<(String, String), E2eStatus> = query_all(
        connection,
        &format!(
            "SELECT t.file, t.title, t.last_status FROM e2e_test t LEFT JOIN e2e_run r ON r.id = t.last_run_id
             WHERE t.project_id = ?1 AND t.last_status IS NOT NULL AND {ANY_SUITE_RESULT}"
        ),
        [project_id],
        |row| Ok(((row.get::<_, String>(0)?, row.get::<_, String>(1)?), row.get::<_, String>(2)?)),
    )?
    .into_iter()
    .filter_map(|(key, status)| E2eStatus::parse(&status).map(|status| (key, status)))
    .collect();

    for test in &mut tests {
        test.status = known.get(&(test.file.clone(), test.title.clone())).copied();
    }

    Ok(tests)
}

fn catalog_where(connection: &Connection, condition: &str, params: impl rusqlite::Params) -> ApiResult<Option<E2eCatalog>> {
    let found = query_one(
        connection,
        &format!("SELECT project_id, git_ref, commit_sha, listed_at, tests FROM e2e_catalog WHERE {condition} ORDER BY id DESC LIMIT 1"),
        params,
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?)),
    )?;
    let Some((project_id, git_ref, commit, listed_at, tests)) = found else { return Ok(None) };
    let tests: Vec<E2eCatalogTest> = serde_json::from_str(&tests).unwrap_or_default();
    let suites = suites_of(&tests);

    Ok(Some(E2eCatalog { git_ref, commit, listed_at, suites, tests: with_status(connection, project_id, tests)? }))
}

/// The suites the tests are in, in order.
fn suites_of(tests: &[E2eCatalogTest]) -> Vec<String> {
    let mut suites: Vec<String> = tests.iter().filter_map(|test| test.suite.clone()).collect();

    suites.sort();
    suites.dedup();
    suites
}

/// Lists read for the folders of their suites, newest first.
const FOLDER_LISTS: i64 = 50;

/// The folders the project's latest lists found suites in, each with the newest list it was in.
/// Every list counts, not only the newest: a list made while the settings name a folder has
/// only that folder's suites. The root suite is left out, since no folder is the whole repository.
pub fn suite_folders_of(connection: &Connection, project_id: Id) -> ApiResult<Vec<E2eSuiteFolder>> {
    query_all(
        connection,
        "SELECT dir, git_ref, listed_at FROM (
             SELECT json_extract(test.value, '$.suite') AS dir, list.git_ref, list.listed_at,
                    ROW_NUMBER() OVER (PARTITION BY json_extract(test.value, '$.suite') ORDER BY list.listed_at DESC, list.id DESC) AS newest
             FROM (SELECT id, git_ref, listed_at, tests FROM e2e_catalog WHERE project_id = ?1 ORDER BY listed_at DESC, id DESC LIMIT ?2) AS list,
                  json_each(list.tests) AS test
             WHERE json_extract(test.value, '$.suite') != ''
         )
         WHERE newest = 1 ORDER BY dir",
        (project_id, FOLDER_LISTS),
        |row| Ok(E2eSuiteFolder { dir: row.get(0)?, git_ref: row.get(1)?, listed_at: row.get(2)? }),
    )
}

async fn suite_folders(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> Reply<E2eSuiteFolders> {
    app.run(move |app| {
        app.read(|connection| {
            let access = project_access(connection, &user, &key)?;

            Ok(E2eSuiteFolders { folders: suite_folders_of(connection, access.id)? })
        })
    })
    .await
    .map(Json)
}

/// Whether the list job has delivered its tests.
pub fn of_job(connection: &Connection, job_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT 1 FROM e2e_catalog WHERE job_id = ?1", [job_id], |row| row.get::<_, i64>(0))?.is_some())
}

/// A list job of this project that has not ended, for this ref.
fn open_list_job(connection: &Connection, project_id: Id, git_ref: &str, on_runner: Option<&str>) -> ApiResult<Option<Id>> {
    // A job sent to one runner is waited for only by who asked for that runner: anybody else
    // could wait for a runner that never takes it.
    query_one(
        connection,
        "SELECT id FROM e2e_job WHERE project_id = ?1 AND kind = 'list' AND git_ref = ?2 AND on_runner IS ?3
           AND state IN ('queued', 'claimed', 'running')
         ORDER BY id DESC LIMIT 1",
        (project_id, git_ref, on_runner),
        |row| row.get(0),
    )
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Ask {
    /// The branch picked, or a ref somebody typed.
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    /// The commit the branch points at, when it was picked from the list.
    sha: Option<String>,
    on_runner: Option<String>,
    /// List the tests again even when the commit's list is kept.
    fresh: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Look {
    sha: Option<String>,
    job: Option<Id>,
    #[serde(rename = "onRunner")]
    on_runner: Option<String>,
}

fn tidy(text: Option<&str>) -> Option<String> {
    text.map(str::trim).filter(|text| !text.is_empty()).map(String::from)
}

fn checked_sha(text: &str) -> ApiResult<String> {
    match (7..=64).contains(&text.len()) && text.chars().all(|character| character.is_ascii_hexdigit()) {
        true => Ok(text.to_ascii_lowercase()),
        false => Err(ApiError::bad_request("A commit is its hexadecimal id")),
    }
}

/// The catalog of a commit, or of the job listing one, as it stands.
fn state(connection: &Connection, user: &AuthUser, key: &str, look: &Look) -> ApiResult<E2eCatalogState> {
    let access = project_access(connection, user, key)?;
    // The suite's folder is part of the key: a list of another folder is not this suite's.
    let directory = settings::load(connection, access.id)?.directory;
    let catalog = match (look.sha.as_deref(), look.job) {
        (Some(sha), _) => catalog_where(
            connection,
            "project_id = ?1 AND commit_sha = ?2 AND directory = ?3",
            rusqlite::params![access.id, checked_sha(sha)?, directory],
        )?,
        (None, Some(job)) => catalog_where(connection, "project_id = ?1 AND job_id = ?2", rusqlite::params![access.id, job])?,
        (None, None) => None,
    };
    let job = match look.job {
        Some(id) => jobs::project_job(connection, access.id, id)?,
        None => None,
    };

    Ok(E2eCatalogState { catalog, job, runner_ready: runners::can_list(connection, &access, look.on_runner.as_deref(), Utc::now())? })
}

async fn catalog_state(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Query(look): Query<Look>) -> Reply<E2eCatalogState> {
    app.run(move |app| {
        jobs::fail_stale(app)?;

        app.read(|connection| state(connection, &user, &key, &look))
    })
    .await
    .map(Json)
}

/// The tests of a branch: the catalog of its commit when one is kept, otherwise a list job,
/// the one already open for it when there is one.
fn ask(tx: &Tx, user: &AuthUser, key: &str, ask: &Ask) -> ApiResult<E2eCatalogState> {
    let access = project_access(tx, user, key)?;
    let sha = ask.sha.as_deref().and_then(|sha| tidy(Some(sha))).map(|sha| checked_sha(&sha)).transpose()?;
    let typed = tidy(ask.git_ref.as_deref()).map(|git_ref| settings::checked_ref(&git_ref)).transpose()?;
    let on_runner = tidy(ask.on_runner.as_deref());
    let look = |job: Option<Id>| Look { sha: sha.clone(), job, on_runner: on_runner.clone() };

    if sha.is_some() && !ask.fresh {
        let known = state(tx, user, key, &look(None))?;

        if known.catalog.is_some() {
            return Ok(known);
        }
    }

    // A commit is listed at that commit; a typed ref wherever it points when a runner gets to it.
    let git_ref = match (&sha, &typed) {
        (Some(sha), _) => sha.clone(),
        (None, Some(typed)) => typed.clone(),
        (None, None) => settings::load_with_project_repo(tx.app(), tx, access.id)?.git_ref,
    };

    let job = match open_list_job(tx, access.id, &git_ref, on_runner.as_deref())? {
        Some(id) => id,
        None => {
            let new = NewJob {
                kind: E2eJobKind::List,
                git_ref: Some(git_ref),
                branch: match sha {
                    Some(_) => typed,
                    None => None,
                },
                on_runner: on_runner.clone(),
                ..NewJob::default()
            };

            jobs::create(tx, user, key, &new)?.id
        }
    };

    state(tx, user, key, &look(Some(job)))
}

async fn ask_for_catalog(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(asked): Json<Ask>) -> Reply<E2eCatalogState> {
    app.run(move |app| app.write(user.actor(), |tx| ask(tx, &user, &key, &asked))).await.map(Json)
}

/// Keeps what a list job found, for the commit its runner checked out.
pub fn store(tx: &Tx, user: &AuthUser, job_id: Id, listing: Listing) -> ApiResult<usize> {
    let held = jobs::listing_job(tx, user, job_id)?;
    let commit = held
        .commit
        .clone()
        .ok_or_else(|| ApiError::conflict("Say which commit was checked out (PATCH the job with \"commit\") before sending its tests"))?;
    let directory = settings::load(tx, held.project_id)?.directory;
    let tests = fold(listing);
    let count = tests.len();

    tx.execute(
        "INSERT INTO e2e_catalog (project_id, commit_sha, directory, git_ref, job_id, tests, listed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (project_id, commit_sha, directory) DO UPDATE SET git_ref = ?4, job_id = ?5, tests = ?6, listed_at = ?7",
        rusqlite::params![
            held.project_id,
            commit.to_ascii_lowercase(),
            directory,
            held.branch.as_ref().unwrap_or(&held.git_ref),
            job_id,
            serde_json::to_string(&tests)?,
            &tx.now
        ],
    )?;
    tx.emit("e2e.catalog", Some(held.project_id), None, json!({ "jobId": job_id, "commit": commit, "tests": count }))?;

    Ok(count)
}

async fn take_list(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Json(listing): Json<Listing>) -> Reply<serde_json::Value> {
    app.run(move |app| app.write(user.actor(), |tx| store(tx, &user, id, listing))).await.map(|tests| Json(json!({ "tests": tests })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(file: &str, path: &[&str], target: &str, disposition: &str) -> ListedPair {
        ListedPair {
            suite: None,
            file: file.to_string(),
            title: path.last().unwrap().to_string(),
            title_path: path.iter().map(|part| part.to_string()).collect(),
            kind: Some("test".to_string()),
            tags: vec![],
            source: Some(ListedSource { line: 4 }),
            target: Some(target.to_string()),
            disposition: Some(disposition.to_string()),
            reason: (disposition != "run").then(|| "because".to_string()),
        }
    }

    #[test]
    fn a_test_on_several_targets_is_one_test_titled_as_a_report_titles_it() {
        let tests = fold(Listing {
            pairs: vec![
                pair("tests/a.e2e.ts", &["Cart", "empty"], "chromium", "run"),
                pair("tests/a.e2e.ts", &["Cart", "empty"], "webkit", "skip"),
                pair("tests/b.e2e.ts", &["left out"], "chromium", "filtered"),
            ],
            suites: vec![],
        });

        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0].title, "Cart > empty");
        assert_eq!(tests[0].targets, ["chromium", "webkit"]);
        assert_eq!(tests[0].line, Some(4));
        assert_eq!(tests[0].skipped, None, "it runs on one target, so it is not skipped");
    }

    #[test]
    fn a_test_skipped_everywhere_says_why() {
        let tests = fold(Listing { pairs: vec![pair("tests/a.e2e.ts", &["later"], "chromium", "skip")], suites: vec![] });

        assert_eq!(tests[0].skipped.as_deref(), Some("because"));
    }

    #[test]
    fn the_same_file_and_title_in_two_suites_are_two_tests() {
        let in_suite = |suite: &str| ListedPair { suite: Some(suite.to_string()), ..pair("setup/owner.setup.e2e.ts", &["owner"], "dev", "run") };
        let tests = fold(Listing { pairs: vec![in_suite("apps/a"), in_suite("apps/b/"), in_suite("apps/a")], suites: vec![] });

        assert_eq!(tests.iter().map(|test| test.suite.as_deref()).collect::<Vec<_>>(), [Some("apps/a"), Some("apps/b")]);
        assert_eq!(suites_of(&tests), ["apps/a", "apps/b"]);
    }
}
