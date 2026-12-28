//! Scenarios from an exploration (TEAM-30, `docs/e2e-jobs.md` → "Scenarios from an exploration"):
//! the steps of an exploration that worked become regression tests, its findings repro tests
//! tagged `bugbash`. team-hub writes the files from the record the run keeps (`e2e_run.explore`),
//! a runner verifies them once (a `scenarios` job: a regression test must pass, a repro test must
//! fail by an assertion), and the verified ones go to the project's repository as a pull request in
//! the requester's name. Tests that do not verify are left out, and the job says why.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::access::{project_access_by_id, ProjectAccess};
use hub_app::auth::RunnerOrMember;
use hub_app::db::{query_all, query_one};
use hub_app::services::org_deletion::WORKING_ORGS;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, FilesPullRequest, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::jobs::{self, announce, job_by_id};
use crate::model::{run_by_id, IS_SCENARIO_RUN};
use crate::report::{self, ParsedResult, ParsedRun};
use crate::types::{
    E2eAccount, E2eJob, E2eJobKind, E2eJobState, E2eRunScenarios, E2eScenarioFile, E2eScenarioJob, E2eScenarioKind, E2eScenarioPreview, E2eScenarioRequest,
    E2eScenarioTest, E2eScenarioVerdict, E2eStatus,
};
use crate::{runners, settings};

type Reply<T> = ApiResult<Json<T>>;

/// The tag of every test made from an exploration, and the one of a repro test (`docs/explore.mdx`
/// of the e2e package → "Repro tests": kept out of gating runs with `e2e run --exclude-tag bugbash`).
pub const EXPLORATION_TAG: &str = "exploration";
pub const REPRO_TAG: &str = "bugbash";
/// The most tests one job verifies, and what their files may hold together: the claim carries them.
pub const MAX_TESTS: usize = 100;
pub const MAX_FILES_BYTES: usize = 1024 * 1024;
/// Where the files go when the project has no tests yet: the folder `e2e init` writes its example to.
const DEFAULT_FOLDER: &str = "tests";
const MAX_FOLDER_CHARS: usize = 200;
/// The longest text an `agent.act` of a generated test takes (an exploration's instruction, a step
/// of a reproduction, an expectation: the record holds at most 2000 characters of each, `e2e`'s
/// `schema/report-v1.schema.json`).
const MAX_STEP_CHARS: usize = 2000;
/// The longest title: the record's 200 characters, and at most 480 UTF-8 bytes, so that the " (N)"
/// `unique_title` may add keeps it within the 512 bytes after NFC e2e takes (`docs/reference/test.mdx`).
const MAX_TITLE_CHARS: usize = 200;
const MAX_TITLE_BYTES: usize = 480;
/// The steps of a reproduction a repro test replays, at most.
const MAX_REPRODUCTION_STEPS: usize = 20;
/// A report of the verification is a report of a few tests.
const MAX_REPORT_BYTES: usize = 64 * 1024 * 1024;
/// e2e's code for an assertion that judged false (`docs/reference/errors.mdx`): the one way a repro
/// test fails on the defect rather than on something else.
const ASSERTION_FAILED: &str = "ASSERTION_FAILED";
/// e2e's codes for a test that found itself signed out (`docs/reference/errors.mdx`): its agent was
/// asked to sign in and had no credentials for it, or the session it starts with had expired. The
/// run lost the session (TEAM-162), which says nothing of the test.
const SESSION_LOST: [&str; 2] = ["AUTH_CREDENTIAL_UNAVAILABLE", "SESSION_EXPIRED"];

const NOT_AN_EXPLORATION: &str = "This run is no exploration: tests are made from the steps and findings of an exploration";
const NOTHING_CHOSEN: &str = "Pick at least one step or finding to make a test of";
const NOT_INCLUDED: &str = "The run did not include it: its folder may be outside the suite's test files, or a setup test it needs failed";
const PASSED_REPRO: &str = "It passed, so it does not reproduce the finding";
const SKIPPED: &str = "It was skipped";
const FLAKY: &str = "It passed only on a retry";
const FAILED_UNSAID: &str = "It did not pass, and no reason was given";
const SESSION_LOST_UNSAID: &str = "The run lost its signed-in session, a problem of the run and not of the test: verify it again";
const NOTHING_LEFT: &str = "Every test of this job has its verdict: there is nothing left to verify";
const BATCH_REPORTED: &str = "The report of this batch of tests has arrived already";
const OTHER_SUITE: &str = "A batch of tests is verified in the suite the batches before it were verified in, and the runner named another";
const REPRO_FAILED_UNSAID: &str = "It failed, but not by an assertion, so not on the finding, and no reason was given";
const NONE_VERIFIED: &str = "No test was verified, so no pull request was opened";
const NO_COMMIT: &str = "The runner did not say which commit it verified the tests on, so no pull request was opened";
const NOT_A_COMMIT: &str = "The runner named no commit's full id as the one it verified the tests on, so no pull request was opened";
const NO_SUITE: &str = "The runner did not say which suite it verified the tests in, so no pull request was opened";
const CUT_SHORT: &str = "The server stopped while it was opening the pull request: look for its branch in the repository before you start again";
const NOT_FAILED: &str = "Only a pull request that failed to open can be opened again";
const MAY_EXIST: &str = "The pull request may have been opened already: look for its branch in the repository, and make the scenarios again if it is not there";
/// How the GitHub module (`modules/github/src/client.rs`, `UNCONFIRMED`) says that GitHub did not
/// answer a call it may have carried out: the branch, or the pull request itself, may exist.
const UNCONFIRMED_BY_GITHUB: &str = "GitHub did not confirm it took this, but it may have";
/// How it says that GitHub took the pull request but did not say which (`files.rs`, `OPENED_UNSAID`):
/// it is open.
const OPENED_UNSAID: &str = "GitHub did not say which pull request it opened";
const NO_REPOSITORY: &str = "Tests made from an exploration go to the project's repository as a pull request, and this project has none: a project administrator sets it in Project settings → Tests, or connects one in Project settings → Code";
/// How long after its job ended a pull request may still be `opening`: `deliver` asks GitHub a few
/// times, each within the client's 20 seconds. One left `opening` longer was cut short.
const OPENING_MINUTES: i64 = 15;
/// How long after its job ended `recover_deliveries` takes a pull request nobody claimed as left
/// behind. Since TEAM-63 the write that ends a job claims it, so only a job that ended before then
/// can have none.
const UNDELIVERED_MINUTES: i64 = 1;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/runs/{id}/scenarios", get(run_scenarios).post(start))
        .route("/runs/{id}/scenarios/preview", post(preview))
        .route("/jobs/{id}/scenarios", get(job_scenarios))
        .route("/jobs/{id}/scenarios/pull-request", post(open_again))
        .route("/jobs/{id}/scenarios-report", post(post_report).layer(DefaultBodyLimit::max(MAX_REPORT_BYTES)))
}

// ---------- the generator ----------

/// One test made from an exploration: what it was made from, its file (relative to the suite's
/// folder), its title, and its block of that file.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedTest {
    pub kind: E2eScenarioKind,
    pub step: Option<i64>,
    pub finding: Option<String>,
    pub file: String,
    pub title: String,
    pub code: String,
}

/// What the head of a generated file says: where its tests come from.
#[derive(Debug, Clone, PartialEq)]
pub struct Header<'a> {
    pub run_id: Id,
    pub project_key: &'a str,
    /// The day the tests were made, `YYYY-MM-DD`.
    pub date: &'a str,
    pub goal: &'a str,
}

/// The file the tests of one kind made from run `run_id` go into, in `folder` (relative to the
/// suite's, "" for the suite's own): regression tests and repro tests apart, so that the repro tests
/// can go once their defects are fixed, and the regression tests stay. `series` counts the scenarios
/// jobs of the run, this one included: the files of a later one are named apart (`exploration-15-2`),
/// so that its pull request adds tests next to those an earlier one may have merged, rather than
/// replacing them.
pub fn file_of(folder: &str, run_id: Id, series: i64, kind: E2eScenarioKind) -> String {
    let stem = match series {
        ..=1 => format!("exploration-{run_id}"),
        series => format!("exploration-{run_id}-{series}"),
    };
    let name = match kind {
        E2eScenarioKind::Regression => format!("{stem}.e2e.ts"),
        E2eScenarioKind::Repro => format!("{stem}.bugbash.e2e.ts"),
    };

    match folder {
        "" => name,
        folder => format!("{folder}/{name}"),
    }
}

/// A TypeScript string literal holding `text` as it is: JSON's escaping, which TypeScript reads the
/// same way, with the two line separators JSON leaves alone escaped too. Whatever a model or a
/// person wrote stays a string: it can end no literal and start no code.
pub fn ts_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()).replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

/// `text` on one line, fit for a `//` comment: every line terminator TypeScript knows (`\n`, `\r`,
/// U+2028, U+2029) and every other control character becomes a space, so nothing after it can
/// leave the comment. At most `max` characters.
pub fn comment_text(text: &str, max: usize) -> String {
    let flat: String = text.chars().map(|character| if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') { ' ' } else { character }).collect();
    let words: Vec<&str> = flat.split_whitespace().collect();
    let joined = words.join(" ");

    match joined.chars().count() > max {
        true => format!("{}…", joined.chars().take(max.saturating_sub(1)).collect::<String>()),
        false => joined,
    }
}

/// Text from the record for an agent step: trimmed, without control characters but line breaks.
/// None when nothing is left.
fn record_text(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?;
    let kept: String = text.chars().filter(|character| !character.is_control() || *character == '\n').collect();
    let kept = kept.trim();

    (!kept.is_empty()).then(|| kept.to_string())
}

/// Text an `agent.act` takes, from the record: `record_text`, at most `MAX_STEP_CHARS`.
fn step_text(value: Option<&Value>) -> Option<String> {
    record_text(value).map(|text| text.chars().take(MAX_STEP_CHARS).collect())
}

/// A test's title, from the record: one line in NFC, the form e2e registers and reports it in (so
/// that the verdicts match it, and two titles that differ only in it are told apart here), at most
/// `MAX_TITLE_CHARS` and `MAX_TITLE_BYTES`; `fallback` when blank.
fn title_text(value: Option<&Value>, fallback: String) -> String {
    let title: String = comment_text(value.and_then(Value::as_str).unwrap_or(""), MAX_TITLE_CHARS).nfc().collect();

    match title.is_empty() {
        true => fallback,
        false => cut_bytes(title, MAX_TITLE_BYTES),
    }
}

/// `text`, cut to at most `max` UTF-8 bytes on a character's boundary and ended with "…" when cut.
pub(crate) fn cut_bytes(text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }

    let mut end = max - '…'.len_utf8();

    while !text.is_char_boundary(end) {
        end -= 1;
    }

    format!("{}…", &text[..end])
}

/// `title`, or `title (2)`, `(3)`, … when the file has a test of that title already: e2e tells a
/// file's tests apart by their titles, and so does matching the verdicts to them.
fn unique_title(taken: &mut HashSet<(String, String)>, file: &str, title: String) -> String {
    let mut candidate = title.clone();
    let mut number = 2;

    while !taken.insert((file.to_string(), candidate.clone())) {
        candidate = format!("{title} ({number})");
        number += 1;
    }

    candidate
}

/// The options of a generated test: the session it starts signed in as (the one the exploration
/// started with, which a setup test of the suite saves) and its tags.
fn options(session: Option<&str>, tags: &[&str]) -> String {
    let tags: Vec<String> = tags.iter().map(|tag| ts_string(tag)).collect();

    match session {
        Some(session) => format!("{{ session: {}, tags: [{}] }}", ts_string(session), tags.join(", ")),
        None => format!("{{ tags: [{}] }}", tags.join(", ")),
    }
}

/// The page a repro test opens: the finding's `path` when it is a path of the app (`/…`, one line),
/// else the app's own address. No backslash: a URL parser reads `/\host` as `//host`, another origin.
fn open_call(path: Option<&str>) -> String {
    match path
        .map(str::trim)
        .filter(|path| path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') && path.chars().count() <= 2048 && !path.chars().any(char::is_control))
    {
        Some(path) => format!("await app.open({});", ts_string(path)),
        None => "await app.open();".to_string(),
    }
}

/// The steps of `explore` (the record of an exploration) by their `index`.
fn steps_by_index(explore: &Value) -> HashMap<i64, &Value> {
    explore.get("steps").and_then(Value::as_array).into_iter().flatten().filter_map(|step| Some((step.get("index")?.as_i64()?, step))).collect()
}

/// The findings of `explore` by their key (`findings::finding_key`).
fn findings_by_key(explore: &Value) -> HashMap<String, &Value> {
    explore
        .get("findings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(position, finding)| Some((crate::findings::finding_key(finding, position)?, finding)))
        .collect()
}

/// The tests a choice of steps and findings of the exploration `explore` (run `run_id`) becomes,
/// regression tests first in the order of the steps, then repro tests in the order of the record's
/// findings. Each starts at the app's address (`app.open()`: a test opens no page by itself),
/// signed in as `session` when the exploration was:
///
/// - a step that passed: `agent.act(<its instruction>)`, and nothing more. The instruction is what
///   the step set out to do and what its verdict judged: `agent.act` fails (`ACTION_FAILED`) when
///   the agent does not get it done. The step's summary is not asserted: it is the agent's account
///   of everything it did and saw (the record of a step has no expected outcome of its own,
///   `exploreStep` of e2e's `schema/report-v1.schema.json`), so it holds details the step never
///   checked and claims a finding of the same exploration contradicts, which are the repro tests'
///   job (TEAM-63, AT run 15: 0 of 7 regression tests verified, most on such an assertion). A step
///   is replayed on its own, not after the steps before it: the agent works toward its instruction
///   from the start page, and a step that cannot stand alone does not verify.
/// - a finding: `app.open(<its path>)`, its steps to reproduce as `agent.act` calls, and its
///   expected behaviour as the closing `agent.assert`, tagged `bugbash`.
///
/// Every text from the record is a string literal (`ts_string`) or a comment of one line
/// (`comment_text`). Refused: nothing chosen, more than `MAX_TESTS`, a step the record does not
/// have or that did not pass, a finding it does not have.
pub fn generate(explore: &Value, run_id: Id, series: i64, folder: &str, session: Option<&str>, steps: &[i64], findings: &[String]) -> Result<Vec<GeneratedTest>, String> {
    let chosen_steps: Vec<i64> = {
        let mut seen = HashSet::new();
        steps.iter().copied().filter(|index| seen.insert(*index)).collect()
    };
    let chosen_findings: HashSet<&str> = findings.iter().map(String::as_str).collect();

    if chosen_steps.is_empty() && chosen_findings.is_empty() {
        return Err(NOTHING_CHOSEN.to_string());
    }

    if chosen_steps.len() + chosen_findings.len() > MAX_TESTS {
        return Err(format!("At most {MAX_TESTS} tests can be made at once"));
    }

    let by_index = steps_by_index(explore);
    let by_key = findings_by_key(explore);
    let mut taken = HashSet::new();
    let mut tests = Vec::new();
    let regression_file = file_of(folder, run_id, series, E2eScenarioKind::Regression);
    let repro_file = file_of(folder, run_id, series, E2eScenarioKind::Repro);
    let mut ordered_steps = chosen_steps.clone();
    ordered_steps.sort_unstable();

    for index in ordered_steps {
        let step = by_index.get(&index).ok_or_else(|| format!("The exploration has no step {index}"))?;

        if step.get("status").and_then(Value::as_str) != Some("passed") {
            return Err(format!("Step {index} of the exploration did not pass, so it cannot become a regression test"));
        }

        let instruction = step_text(step.get("instruction")).ok_or_else(|| format!("Step {index} of the exploration has no instruction to replay"))?;
        let title = unique_title(&mut taken, &regression_file, title_text(step.get("title"), format!("Step {index} of exploration {run_id}")));
        let code = format!(
            "test({}, {}, async ({{ app, agent }}) => {{\n  // Step {index} of the exploration: it fails when the agent does not get the step done.\n  await app.open();\n  await agent.act({});\n}});\n",
            ts_string(&title),
            options(session, &[EXPLORATION_TAG]),
            ts_string(&instruction),
        );

        tests.push(GeneratedTest { kind: E2eScenarioKind::Regression, step: Some(index), finding: None, file: regression_file.clone(), title, code });
    }

    for key in &chosen_findings {
        if !by_key.contains_key(*key) {
            return Err(format!("The exploration has no finding {key}"));
        }
    }

    let record_order: Vec<(String, &Value)> = explore
        .get("findings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(position, finding)| Some((crate::findings::finding_key(finding, position)?, finding)))
        .filter(|(key, _)| chosen_findings.contains(key.as_str()))
        .collect();

    for (key, finding) in record_order {
        let title = unique_title(&mut taken, &repro_file, title_text(finding.get("title"), format!("Finding {key} of exploration {run_id}")));
        let reproduction: Vec<String> = finding
            .get("reproduction")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|step| step_text(Some(step)))
            .take(MAX_REPRODUCTION_STEPS)
            .collect();
        let expected = match (step_text(finding.get("expected")), step_text(finding.get("actual"))) {
            (Some(expected), _) => expected,
            (None, Some(actual)) => format!("It does not happen that: {actual}").chars().take(MAX_STEP_CHARS).collect(),
            (None, None) => return Err(format!("Finding {key} of the exploration says neither what was expected nor what happened")),
        };
        let mut code = format!(
            "test({}, {}, async ({{ app, agent }}) => {{\n  // Finding {} of the exploration: fails until it is fixed.\n  {}\n",
            ts_string(&title),
            options(session, &[REPRO_TAG, EXPLORATION_TAG]),
            comment_text(&key, 100),
            open_call(finding.get("path").and_then(Value::as_str)),
        );

        for step in &reproduction {
            code.push_str(&format!("  await agent.act({});\n", ts_string(step)));
        }

        code.push_str(&format!("  await agent.assert({});\n}});\n", ts_string(&expected)));

        tests.push(GeneratedTest { kind: E2eScenarioKind::Repro, step: None, finding: Some(key), file: repro_file.clone(), title, code });
    }

    Ok(tests)
}

/// The files `tests` make: one per file they name, in the order they first name it, each with its
/// header and the tests' blocks in their order. Only the tests given: the pull request is assembled
/// from the verified ones alone, and a file none of them is in is not there.
pub fn assemble(header: &Header, tests: &[&GeneratedTest]) -> Vec<E2eScenarioFile> {
    let mut files: Vec<(String, E2eScenarioKind, Vec<&str>)> = Vec::new();

    for test in tests {
        match files.iter_mut().find(|(file, _, _)| *file == test.file) {
            Some((_, _, blocks)) => blocks.push(&test.code),
            None => files.push((test.file.clone(), test.kind, vec![&test.code])),
        }
    }

    files
        .into_iter()
        .map(|(path, kind, blocks)| {
            let about = match kind {
                E2eScenarioKind::Regression => "// Regression tests: each replays a step of the exploration that worked.".to_string(),
                E2eScenarioKind::Repro => format!(
                    "// Repro tests: each fails until its finding is fixed. They are tagged {REPRO_TAG}: keep them out of\n// the runs that gate merges with `e2e run --exclude-tag {REPRO_TAG}`."
                ),
            };
            let content = format!(
                "// Generated by team-hub from exploration run {} of project {} on {}.\n// Goal: {}\n{about}\n// Each test was verified on a runner before it was proposed.\n\nimport {{ test }} from 'e2e';\n\n{}",
                header.run_id,
                comment_text(header.project_key, 40),
                comment_text(header.date, 10),
                comment_text(header.goal, 300),
                blocks.join("\n"),
            );

            E2eScenarioFile { path, content }
        })
        .collect()
}

// ---------- verdicts ----------

/// How the verification went for one test, from its results in the report (one per target and
/// agent it ran on): a regression test is verified when every one passed, a repro test when every
/// one failed with `ASSERTION_FAILED`, the defect it reproduces. One that failed signed out
/// (`SESSION_LOST`) is inconclusive: the run lost its session, and the test is to be verified again.
/// Anything else (an infrastructure error, a step blocked, an assertion that could not judge, a skip)
/// leaves it out.
pub fn verdict(kind: E2eScenarioKind, results: &[&ParsedResult], run_error: Option<&str>) -> (E2eScenarioVerdict, Option<String>) {
    if results.is_empty() {
        return match run_error.map(str::trim).filter(|error| !error.is_empty()) {
            Some(error) => (E2eScenarioVerdict::Rejected, Some(format!("The run did not include it: {error}"))),
            None => (E2eScenarioVerdict::Rejected, Some(NOT_INCLUDED.to_string())),
        };
    }

    // The reason as the agent or e2e gave it, free text the interface shows as it is; none when
    // it gave none, which each rejection says in words of its own.
    let why = |result: &ParsedResult| {
        let code = result.error_code.as_deref().unwrap_or("");
        let message = result.message.as_deref().map(|message| comment_text(message, 300)).unwrap_or_default();

        match (code.is_empty(), message.is_empty()) {
            (false, false) => Some(format!("{code}: {message}")),
            (false, true) => Some(code.to_string()),
            (true, false) => Some(message),
            (true, true) => None,
        }
    };

    if let Some(lost) = results.iter().find(|result| result.status == E2eStatus::Failed && result.error_code.as_deref().is_some_and(|code| SESSION_LOST.contains(&code))) {
        let reason = why(lost).map_or_else(|| SESSION_LOST_UNSAID.to_string(), |why| format!("The run lost its signed-in session, a problem of the run and not of the test: verify it again. {why}"));

        return (E2eScenarioVerdict::Inconclusive, Some(reason));
    }

    for result in results {
        let rejected = match (kind, result.status) {
            (_, E2eStatus::Skipped) => Some(SKIPPED.to_string()),
            (E2eScenarioKind::Regression, E2eStatus::Passed) => None,
            (E2eScenarioKind::Regression, E2eStatus::Flaky) => Some(FLAKY.to_string()),
            (E2eScenarioKind::Regression, E2eStatus::Failed) => Some(why(result).map_or_else(|| FAILED_UNSAID.to_string(), |why| format!("It did not pass: {why}"))),
            (E2eScenarioKind::Repro, E2eStatus::Passed | E2eStatus::Flaky) => Some(PASSED_REPRO.to_string()),
            (E2eScenarioKind::Repro, E2eStatus::Failed) if result.error_code.as_deref() == Some(ASSERTION_FAILED) => None,
            (E2eScenarioKind::Repro, E2eStatus::Failed) => {
                Some(why(result).map_or_else(|| REPRO_FAILED_UNSAID.to_string(), |why| format!("It failed, but not by an assertion, so not on the finding: {why}")))
            }
        };

        if let Some(reason) = rejected {
            return (E2eScenarioVerdict::Rejected, Some(reason));
        }
    }

    (E2eScenarioVerdict::Verified, None)
}

// ---------- folders ----------

/// The folder the tests go into as typed: inside the suite's folder, written from it ("" for the
/// suite's own folder), never out of it or into the output e2e writes.
pub fn checked_folder(text: &str) -> ApiResult<String> {
    let folder = settings::checked_directory(text).map_err(|_| ApiError::bad_request("The folder is a folder inside the suite, such as tests or modules/clients"))?;

    if folder.split('/').any(|part| part.starts_with('.')) {
        return Err(ApiError::bad_request("The folder of the tests cannot be a hidden one, such as .e2e"));
    }

    // Its files are arguments of `e2e run`: none may pass for an option.
    if folder.split('/').any(|part| part.starts_with('-')) {
        return Err(ApiError::bad_request("No folder of the tests can start with -"));
    }

    // A report names a file in at most 300 characters (`report::MAX_FILE_CHARS`): the file's name fits after it.
    if folder.chars().count() > MAX_FOLDER_CHARS {
        return Err(ApiError::bad_request(format!("The folder of the tests can be at most {MAX_FOLDER_CHARS} characters")));
    }

    Ok(folder)
}

/// The folder of the suite that holds most of the project's known test files (their files are
/// written from the suite's folder), the first by name when several hold as many; `tests` when the
/// project has none. Setups and explorations' virtual file do not count, nor the test of a scenario
/// composed in team-hub (TEAM-84) that only scenarios' runs had: it is team-hub's own suite's.
pub fn default_folder(connection: &Connection, project_id: Id) -> ApiResult<String> {
    let files: Vec<String> = query_all(
        connection,
        &format!(
            "SELECT t.file FROM e2e_test t WHERE t.project_id = ?1 AND t.file <> 'explore'
               AND NOT (EXISTS (SELECT 1 FROM e2e_result se JOIN e2e_run r ON r.id = se.run_id WHERE se.test_id = t.id AND {IS_SCENARIO_RUN})
                        AND NOT EXISTS (SELECT 1 FROM e2e_result se JOIN e2e_run r ON r.id = se.run_id WHERE se.test_id = t.id AND NOT {IS_SCENARIO_RUN}))"
        ),
        [project_id],
        |row| row.get(0),
    )?;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    for file in files.iter().filter(|file| !report::is_setup_file(file)) {
        let folder = file.rsplit_once('/').map(|(folder, _)| folder).unwrap_or("");

        if checked_folder(folder).is_ok() {
            *counts.entry(folder.to_string()).or_default() += 1;
        }
    }

    let most = counts.values().copied().max().unwrap_or(0);

    Ok(counts.into_iter().find(|(_, count)| *count == most && most > 0).map(|(folder, _)| folder).unwrap_or_else(|| DEFAULT_FOLDER.to_string()))
}

// ---------- the exploration a choice is made from ----------

/// An exploration as tests are made from it: its run, project, record, and the job that explored.
struct Exploration {
    run_id: Id,
    project_id: Id,
    project_key: String,
    explore: Value,
    commit: Option<String>,
    branch: Option<String>,
    job: Option<E2eJob>,
}

impl Exploration {
    fn goal(&self) -> String {
        self.explore.get("goal").and_then(Value::as_str).unwrap_or("").to_string()
    }

    /// The session the exploration started signed in as: the tests start signed in as it too.
    fn session(&self) -> Option<&str> {
        self.job.as_ref().filter(|job| job.kind == E2eJobKind::Explore).and_then(|job| job.session.as_deref())
    }
}

/// The exploration of run `run_id` for `user`, who must see its project (and edit it, with
/// `edit`): a run of another project they cannot see is not found, and a run that is no
/// exploration (by the rule the runs list uses, `model::IS_EXPLORATION`) is refused.
fn exploration(connection: &Connection, user: &AuthUser, run_id: Id, edit: bool) -> ApiResult<(Exploration, ProjectAccess)> {
    let (run, project_id) = run_by_id(connection, run_id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    let access = project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Run"))?;

    if edit {
        access.require_edit()?;
    }

    let explore: Option<String> = query_one(connection, "SELECT explore FROM e2e_run WHERE id = ?1", [run_id], |row| row.get(0))?.flatten();
    let explore = explore.and_then(|text| serde_json::from_str::<Value>(&text).ok()).filter(|_| run.explored).ok_or_else(|| ApiError::bad_request(NOT_AN_EXPLORATION))?;
    let job = jobs::job_of_run(connection, run_id)?.map(|id| job_by_id(connection, id)).transpose()?;

    Ok((
        Exploration { run_id, project_id, project_key: access.key.clone(), explore, commit: run.commit.clone(), branch: run.branch.clone(), job },
        access,
    ))
}

/// What a commit's id looks like: a ref that is one names no branch to propose into.
fn looks_like_commit(text: &str) -> bool {
    (7..=40).contains(&text.len()) && text.chars().all(|character| character.is_ascii_hexdigit())
}

/// The folder a request names, checked, or the project's default one.
fn folder_of(connection: &Connection, project_id: Id, request: &E2eScenarioRequest) -> ApiResult<String> {
    match request.folder.as_deref() {
        Some(folder) => checked_folder(folder),
        None => default_folder(connection, project_id),
    }
}

/// Which scenarios job of run `run_id` the next one is, counting from 1 (`file_of`).
fn series_of(connection: &Connection, run_id: Id) -> ApiResult<i64> {
    Ok(1 + connection.query_row("SELECT count(*) FROM e2e_job WHERE source_run_id = ?1 AND kind = 'scenarios'", [run_id], |row| row.get::<_, i64>(0))?)
}

fn generated(connection: &Connection, exploration: &Exploration, folder: &str, request: &E2eScenarioRequest) -> ApiResult<Vec<GeneratedTest>> {
    let series = series_of(connection, exploration.run_id)?;
    let tests = generate(&exploration.explore, exploration.run_id, series, folder, exploration.session(), &request.steps, &request.findings).map_err(ApiError::bad_request)?;
    let header = Header { run_id: exploration.run_id, project_key: &exploration.project_key, date: "0000-00-00", goal: &exploration.goal() };
    let size: usize = assemble(&header, &tests.iter().collect::<Vec<_>>()).iter().map(|file| file.content.len()).sum();

    if size > MAX_FILES_BYTES {
        return Err(ApiError::bad_request(format!("The tests would take more than {} KB: pick fewer steps and findings", MAX_FILES_BYTES / 1024)));
    }

    Ok(tests)
}

fn as_test(test: &GeneratedTest, verdict: E2eScenarioVerdict, reason: Option<String>) -> E2eScenarioTest {
    E2eScenarioTest { kind: test.kind, step: test.step, finding: test.finding.clone(), file: test.file.clone(), title: test.title.clone(), verdict, reason }
}

/// The files and tests a choice would become, for the dialog to show before anything starts.
pub fn preview_of(app: &App, user: &AuthUser, run_id: Id, request: &E2eScenarioRequest) -> ApiResult<E2eScenarioPreview> {
    app.read(|connection| {
        let (exploration, _) = exploration(connection, user, run_id, true)?;
        let folder = folder_of(connection, exploration.project_id, request)?;
        let tests = generated(connection, &exploration, &folder, request)?;
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let header = Header { run_id, project_key: &exploration.project_key, date: &today, goal: &exploration.goal() };
        let files = assemble(&header, &tests.iter().collect::<Vec<_>>());

        Ok(E2eScenarioPreview { folder, files, tests: tests.iter().map(|test| as_test(test, E2eScenarioVerdict::Pending, None)).collect() })
    })
}

/// Whether the tests are verified on the requester's own Claude subscription ("claude-login", TEAM-163)
/// rather than on the organization's key ("org", or nothing). Not on a Codex sign-in: e2e verifies them
/// with an executor that only the Claude helper of the desktop app runs.
fn checked_model_source(source: Option<&str>) -> ApiResult<bool> {
    match source.map(str::trim).filter(|source| !source.is_empty()) {
        None | Some("org") => Ok(false),
        Some(jobs::CLAUDE_LOGIN) => Ok(true),
        Some(_) => Err(ApiError::bad_request(BAD_MODEL_SOURCE)),
    }
}

const BAD_MODEL_SOURCE: &str = "Tests made from an exploration are verified on the organization's key (\"org\") or on your own Claude subscription (\"claude-login\")";

/// Queues the `scenarios` job that verifies the tests a choice becomes, on behalf of `user`, who
/// must be able to edit the project. It checks out the commit the exploration ran on, in the
/// repository the project tests, and its pull request goes to the branch the exploration was asked
/// for (the repository's default one when that is not known).
pub fn start_job(tx: &Tx, user: &AuthUser, run_id: Id, request: &E2eScenarioRequest) -> ApiResult<E2eScenarioJob> {
    let (exploration, access) = exploration(tx, user, run_id, true)?;
    let folder = folder_of(tx, exploration.project_id, request)?;
    let tests = generated(tx, &exploration, &folder, request)?;
    let settings = settings::load_with_project_repo(tx.app(), tx, access.id)?;
    let repo = settings.repo_to_test().map(str::to_string).ok_or_else(|| ApiError::conflict(NO_REPOSITORY))?;
    let explored = exploration.job.as_ref();
    let commit = explored.and_then(|job| job.commit.clone()).or_else(|| exploration.commit.clone());
    // An exploration of a project that had no repository then has no ref: the settings' one now.
    let explored_ref = explored.map(|job| job.git_ref.clone()).filter(|git_ref| !git_ref.trim().is_empty());
    let git_ref = match commit.or_else(|| explored_ref.clone()) {
        Some(git_ref) => settings::checked_ref(&git_ref)?,
        None => settings.git_ref.clone(),
    };
    // The branch the pull request goes to: the one the exploration was asked for, else the ref of
    // the project's test settings (the repository's default branch when that is a commit too).
    let branch = explored
        .and_then(|job| job.branch.clone().or_else(|| explored_ref.clone().filter(|git_ref| !looks_like_commit(git_ref))))
        .or_else(|| exploration.branch.clone().filter(|branch| !looks_like_commit(branch)))
        .or_else(|| Some(settings.git_ref.clone()).filter(|git_ref| !git_ref.trim().is_empty() && !looks_like_commit(git_ref)))
        .map(|branch| settings::checked_ref(&branch))
        .transpose()?;
    let on_runner = jobs::tidy(request.on_runner.as_deref(), 200);
    // The tests take agent steps: the organization's model, unless its budget for the month is spent; or
    // the requester's own Claude subscription (TEAM-163), on their desktop app, which asks nothing of the
    // organization's key or its cap.
    let (model, model_source) = match checked_model_source(request.model_source.as_deref())? {
        false => {
            jobs::checked_model(tx, user.org, None)?;
            (None, None)
        }
        true => {
            hub_app::services::limits::refuse_if_ai_off(tx, user.org)?;
            let model = jobs::checked_claude_model(request.model.as_deref())?;
            let runner_id = on_runner.as_deref().ok_or_else(|| ApiError::bad_request(runners::NOT_YOUR_DESKTOP_TO_VERIFY))?;

            if let Some(why) = runners::claude_login_verifier(tx, user, runner_id)? {
                return Err(ApiError::bad_request(why));
            }

            (Some(model), Some(jobs::CLAUDE_LOGIN))
        }
    };

    let on_runner_name = on_runner.as_deref().map(|runner_id| runners::pinnable(tx, user, &access, runner_id)).transpose()?;

    // Without a suite in the repository the runner verifies the tests in team-hub's own, which opens
    // the app at the address the exploration explored (TEAM-24).
    let own_suite = settings.may_need_own_suite;
    let app_url = explored.and_then(|job| job.app_url.clone()).or_else(|| settings.app_url.clone());

    if let Some(runner_id) = on_runner.as_deref() {
        if !runners::runner_verifies_scenarios(tx, user.org, runner_id)? {
            return Err(ApiError::bad_request(
                "That runner is from an older desktop app or runner: it cannot verify tests made from an exploration. Update it, or leave the job to any runner that fits",
            ));
        }

        if own_suite {
            jobs::refuse_without_own_suite(tx, user.org, runner_id)?;
        }
    }

    // Nothing of the verification is uploaded, so nothing is recorded.
    tx.execute(
        "INSERT INTO e2e_job (project_id, state, repo, git_ref, branch, video, trace, requested_by, on_runner, on_runner_name, created_at, kind, goal, source_run_id, scenario_folder,
                             app_url, own_suite, model, model_source, confined)
         VALUES (?1, 'queued', ?2, ?3, ?4, 'off', 'off', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        rusqlite::params![
            access.id,
            repo,
            git_ref,
            branch,
            user.id,
            on_runner,
            on_runner_name,
            &tx.now,
            E2eJobKind::Scenarios.as_str(),
            Some(exploration.goal()).filter(|goal| !goal.trim().is_empty()),
            run_id,
            folder,
            app_url,
            own_suite,
            model,
            model_source,
            user.confined
        ],
    )?;
    let job_id = tx.last_insert_rowid();
    let mut insert = tx.prepare("INSERT INTO e2e_scenario (job_id, position, kind, step, finding_key, file, title, code, batch) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")?;
    // Each batch a claim and a run of its own, which signs in anew (TEAM-162): in the order of the tests.
    let batch_size = settings.scenario_batch_size.max(1);

    for (position, test) in tests.iter().enumerate() {
        let batch = position as i64 / batch_size + 1;
        insert.execute(rusqlite::params![job_id, position as i64, test.kind.as_str(), test.step, test.finding, test.file, test.title, test.code, batch])?;
    }

    drop(insert);
    announce(tx, access.id, job_id, E2eJobState::Queued)?;

    scenario_job(tx, job_id)
}

// ---------- a job's tests ----------

struct StoredTest {
    position: i64,
    batch: i64,
    test: GeneratedTest,
    verdict: E2eScenarioVerdict,
    reason: Option<String>,
}

fn stored_tests(connection: &Connection, job_id: Id) -> ApiResult<Vec<StoredTest>> {
    query_all(
        connection,
        "SELECT kind, step, finding_key, file, title, code, verdict, reason, position, batch FROM e2e_scenario WHERE job_id = ?1 ORDER BY position",
        [job_id],
        |row| {
            let (kind, verdict): (String, String) = (row.get(0)?, row.get(6)?);

            Ok(StoredTest {
                position: row.get(8)?,
                batch: row.get(9)?,
                test: GeneratedTest {
                    kind: E2eScenarioKind::parse(&kind).unwrap_or(E2eScenarioKind::Regression),
                    step: row.get(1)?,
                    finding: row.get(2)?,
                    file: row.get(3)?,
                    title: row.get(4)?,
                    code: row.get(5)?,
                },
                verdict: E2eScenarioVerdict::parse(&verdict).unwrap_or(E2eScenarioVerdict::Pending),
                reason: row.get(7)?,
            })
        },
    )
}

/// The head of the files of job `job`, from the exploration it was made from.
fn header_of(connection: &Connection, job: &E2eJob) -> ApiResult<(Id, String)> {
    let run_id = job.source_run_id.ok_or_else(|| ApiError::conflict("This job was made from an exploration that has since been deleted"))?;
    let explore: Option<String> = query_one(connection, "SELECT explore FROM e2e_run WHERE id = ?1", [run_id], |row| row.get(0))?.flatten();
    let goal = explore.and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|record| record.get("goal").and_then(Value::as_str).map(str::to_string));

    Ok((run_id, goal.or_else(|| job.goal.clone()).unwrap_or_default()))
}

fn files_of(connection: &Connection, job: &E2eJob, tests: &[&GeneratedTest]) -> ApiResult<Vec<E2eScenarioFile>> {
    let (run_id, goal) = header_of(connection, job)?;
    let date: String = job.created_at.chars().take(10).collect();

    Ok(assemble(&Header { run_id, project_key: &job.project_key, date: &date, goal: &goal }, tests))
}

/// A `scenarios` job with its tests and the state of its pull request.
pub fn scenario_job(connection: &Connection, job_id: Id) -> ApiResult<E2eScenarioJob> {
    let job = job_by_id(connection, job_id)?;
    let (folder, state, url, number, error, branch): (Option<String>, Option<String>, Option<String>, Option<i64>, Option<String>, Option<String>) = connection.query_row(
        "SELECT scenario_folder, pull_request_state, pull_request_url, pull_request_number, pull_request_error, pull_request_branch FROM e2e_job WHERE id = ?1",
        [job_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
    )?;
    let tests = stored_tests(connection, job_id)?.into_iter().map(|stored| as_test(&stored.test, stored.verdict, stored.reason)).collect();
    let retry = can_open_again(state.as_deref(), error.as_deref());

    Ok(E2eScenarioJob {
        job,
        folder: folder.unwrap_or_default(),
        tests,
        pull_request_state: state,
        pull_request_url: url,
        pull_request_number: number,
        pull_request_retry: retry,
        pull_request_error: error,
        pull_request_branch: branch,
    })
}

/// What the runner of a `scenarios` job is handed with it: the files to write into the suite's
/// folder, each path relative to it, and the folder they are in.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimedScenarios {
    pub folder: String,
    pub files: Vec<E2eScenarioFile>,
}

/// The files of job `job` as its runner writes them: the tests of its first batch with a test not
/// verified yet (TEAM-162), which the job keeps as the one handed (`scenario_batch`): its report
/// is that batch's. With more than one batch, the log says which this is.
pub fn claimed(tx: &Tx, job: &E2eJob) -> ApiResult<ClaimedScenarios> {
    let stored = stored_tests(tx, job.id)?;
    let batch = stored.iter().filter(|stored| stored.verdict == E2eScenarioVerdict::Pending).map(|stored| stored.batch).min().ok_or_else(|| ApiError::conflict(NOTHING_LEFT))?;
    let tests: Vec<&GeneratedTest> = stored.iter().filter(|stored| stored.batch == batch).map(|stored| &stored.test).collect();
    let batches = stored.iter().map(|stored| stored.batch).max().unwrap_or(1);

    tx.execute("UPDATE e2e_job SET scenario_batch = ?1 WHERE id = ?2", (batch, job.id))?;

    if batches > 1 {
        jobs::add_lines(
            tx,
            job.id,
            &[format!("[server] Batch {batch} of {batches}: {} of the {} tests, verified in a run of their own that signs in anew", tests.len(), stored.len())],
        )?;
        jobs::announce_log(tx, job.id)?;
    }

    Ok(ClaimedScenarios { folder: tests_folder(tx, job.id)?, files: files_of(tx, job, &tests)? })
}

/// The batch the last claim of job `job_id` handed: 1 for a claim from before batches, which handed
/// every test (all of them in batch 1).
fn handed_batch(connection: &Connection, job_id: Id) -> ApiResult<i64> {
    Ok(connection.query_row("SELECT coalesce(scenario_batch, 1) FROM e2e_job WHERE id = ?1", [job_id], |row| row.get(0))?)
}

/// The next batch of job `job_id` with a test not verified yet, and how many batches it has, once
/// the batch its last claim handed has its verdicts: the job goes on with it (`jobs::finish_job`).
pub fn next_batch(connection: &Connection, job_id: Id) -> ApiResult<Option<(i64, i64)>> {
    Ok(connection.query_row(
        "SELECT (SELECT min(batch) FROM e2e_scenario WHERE job_id = ?1 AND verdict = 'pending'), (SELECT max(batch) FROM e2e_scenario WHERE job_id = ?1)",
        [job_id],
        |row| Ok(row.get::<_, Option<i64>>(0)?.zip(row.get::<_, Option<i64>>(1)?)),
    )?)
}

/// The folder the tests of `scenarios` job `job_id` go into, relative to the suite's.
pub fn tests_folder(connection: &Connection, job_id: Id) -> ApiResult<String> {
    let folder: Option<String> = connection.query_row("SELECT scenario_folder FROM e2e_job WHERE id = ?1", [job_id], |row| row.get(0))?;

    Ok(folder.unwrap_or_default())
}

/// Whether the runner of job `job_id` sent the report of the tests its last claim handed.
pub fn reported(connection: &Connection, job_id: Id) -> ApiResult<bool> {
    Ok(connection.query_row(
        "SELECT j.scenario_suite IS NOT NULL AND NOT EXISTS (SELECT 1 FROM e2e_scenario s WHERE s.job_id = j.id AND s.batch = coalesce(j.scenario_batch, 1) AND s.verdict = 'pending')
         FROM e2e_job j WHERE j.id = ?1",
        [job_id],
        |row| row.get(0),
    )?)
}

// ---------- the report of the verification ----------

#[derive(Deserialize)]
struct ReportOf {
    /// The folder of the suite the runner verified the tests in, relative to the repository's root.
    suite: Option<String>,
    /// "1": the repository had no suite, and the runner verified the tests in team-hub's own, made
    /// in that folder from the scaffold it was handed (TEAM-24).
    scaffold: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Verified {
    verified: usize,
    rejected: usize,
}

/// The folder and the test accounts of team-hub's own suite as the last claim of job `job_id` handed
/// them (`e2e_job.scaffold_folder`, `scaffold_accounts`); for a job claimed before the job kept them,
/// as the settings of project `project_id` make them now (`scaffold::folder_of`).
pub(crate) fn handed_scaffold(connection: &Connection, job_id: Id, project_id: Id) -> ApiResult<(String, Vec<E2eAccount>)> {
    let (folder, accounts): (Option<String>, Option<String>) =
        connection.query_row("SELECT scaffold_folder, scaffold_accounts FROM e2e_job WHERE id = ?1", [job_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    match (folder, accounts) {
        // In either shape: a job claimed before TEAM-89 kept the names of the accounts' secrets.
        // Only the names matter here; the suite reads each account's values from the environment.
        (Some(folder), Some(accounts)) => Ok((
            folder,
            settings::stored_accounts(&accounts, project_id)
                .into_iter()
                .map(|account| E2eAccount { name: account.name, login: account.login, has_password: false })
                .collect(),
        )),
        _ => {
            let settings = settings::load(connection, project_id)?;

            Ok((crate::scaffold::folder_of(&settings), settings.accounts))
        }
    }
}

/// Records the verdict of each test of the job from the report of `e2e run`: by its file and title
/// (the generated tests are in no describe block, so a result's title is the test's own). The model's
/// cost is charged as for an exploration (`jobs::charge_model`). With `scaffold`, the suite was made
/// from team-hub's scaffold, and the pull request adds it.
pub fn record_report(tx: &Tx, user: &AuthUser, job_id: Id, suite: &str, scaffold: bool, run: &ParsedRun) -> ApiResult<(usize, usize)> {
    let held = jobs::for_its_runner(tx, user, job_id)?;
    jobs::still_open(&held)?;

    if held.job.kind != E2eJobKind::Scenarios {
        return Err(ApiError::bad_request("Only a job that verifies tests made from an exploration sends their report here"));
    }

    jobs::heard(tx, job_id)?;

    let suite = settings::checked_directory(suite)?;

    // The files go there in the pull request: never into a hidden folder, such as .github.
    if suite.split('/').any(|part| part.starts_with('.')) {
        return Err(ApiError::bad_request("The suite of the tests is a folder of the repository that is not hidden"));
    }

    // team-hub's own suite goes only into the folder its claim named (`handed_scaffold`): its
    // package.json, README.md and .gitignore must replace nothing of the repository's elsewhere.
    if scaffold && suite != handed_scaffold(tx, job_id, held.project_id)?.0 {
        return Err(ApiError::bad_request("team-hub's own suite goes into the folder its job was handed, and the runner named another"));
    }

    // Only the batch the claim handed (TEAM-162): the others are not in this run. Its report comes once.
    let batch = handed_batch(tx, job_id)?;
    let stored: Vec<StoredTest> = stored_tests(tx, job_id)?.into_iter().filter(|stored| stored.batch == batch).collect();

    if stored.iter().all(|stored| stored.verdict != E2eScenarioVerdict::Pending) {
        return Err(ApiError::conflict(BATCH_REPORTED));
    }

    // Every batch in the suite the first one named: the pull request puts them all there.
    let (earlier_suite, earlier_scaffold): (Option<String>, bool) =
        tx.query_row("SELECT scenario_suite, scenario_scaffold FROM e2e_job WHERE id = ?1", [job_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    if earlier_suite.is_some_and(|earlier| earlier != suite || earlier_scaffold != scaffold) {
        return Err(ApiError::conflict(OTHER_SUITE));
    }

    let (mut verified, mut rejected) = (0, 0);

    for stored in &stored {
        let results: Vec<&ParsedResult> = run.results.iter().filter(|result| result.file == stored.test.file && result.title == stored.test.title).collect();
        let (verdict, reason) = verdict(stored.test.kind, &results, run.error.as_deref());

        match verdict {
            E2eScenarioVerdict::Verified => verified += 1,
            _ => rejected += 1,
        }

        tx.execute("UPDATE e2e_scenario SET verdict = ?1, reason = ?2 WHERE job_id = ?3 AND position = ?4", (verdict.as_str(), reason, job_id, stored.position))?;
    }

    jobs::charge_model(tx, &held, run)?;
    // Verified in the repository's own suite: that suite is known now (`jobs::known_suite`).
    tx.execute(
        "UPDATE e2e_job SET scenario_suite = ?1, scenario_scaffold = ?2, repo_suite = (repo_suite OR ?2 = 0) WHERE id = ?3",
        (suite, scaffold, job_id),
    )?;
    announce(tx, held.project_id, job_id, held.job.state)?;

    Ok((verified, rejected))
}

async fn post_report(State(app): State<App>, RunnerOrMember(user): RunnerOrMember, Path(id): Path<Id>, Query(of): Query<ReportOf>, body: Bytes) -> Reply<Verified> {
    app.run(move |app| {
        let run = report::parse_json(&body)?;
        let suite = of.suite.unwrap_or_default();
        let scaffold = matches!(of.scaffold.as_deref(), Some("1" | "true"));
        let (verified, rejected) = app.write(user.actor(), |tx| record_report(tx, &user, id, &suite, scaffold, &run))?;

        Ok(Verified { verified, rejected })
    })
    .await
    .map(Json)
}

// ---------- the pull request ----------

/// A repository path: the suite's folder, then the file's path in it.
fn in_suite(suite: &str, file: &str) -> String {
    match suite {
        "" => file.to_string(),
        suite => format!("{suite}/{file}"),
    }
}

/// Text from an exploration or a model, for a pull request's description: GitHub would notify
/// whoever an `@name` in it names, and link a `#<n>` to an issue or pull request of the repository
/// that has nothing to do with it (`unlinked`).
fn quiet(text: &str) -> String {
    unlinked(&comment_text(text, 300))
}

/// `text` with no `@` that starts a mention and no `#` that starts a reference to an issue or a
/// pull request (`#12`, `acme/shop#12`): each is followed by a zero-width space.
fn unlinked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();

    while let Some(character) = characters.next() {
        out.push(character);

        if character == '@' || (character == '#' && characters.peek().is_some_and(char::is_ascii_digit)) {
            out.push('\u{200b}');
        }
    }

    out
}

/// What the pull request of job `job` is: its files (the verified tests alone), branch, title and
/// description. None when no test was verified; an error when what it needs is missing.
fn pull_request_of(connection: &Connection, app: &App, job: &E2eJob, project_id: Id) -> ApiResult<Option<FilesPullRequest>> {
    let stored = stored_tests(connection, job.id)?;
    let verified: Vec<&GeneratedTest> = stored.iter().filter(|stored| stored.verdict == E2eScenarioVerdict::Verified).map(|stored| &stored.test).collect();

    if verified.is_empty() {
        return Ok(None);
    }

    let (suite, scaffolded, confined): (Option<String>, bool, bool) =
        connection.query_row("SELECT scenario_suite, scenario_scaffold, confined FROM e2e_job WHERE id = ?1", [job.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let suite = suite.ok_or_else(|| ApiError::conflict(NO_SUITE))?;
    let parent = job.commit.clone().ok_or_else(|| ApiError::conflict(NO_COMMIT))?;

    // The runner said it: only a commit's full id goes to GitHub as the parent.
    if parent.len() != 40 || !looks_like_commit(&parent) {
        return Err(ApiError::conflict(NOT_A_COMMIT));
    }

    let (run_id, goal) = header_of(connection, job)?;
    let mut files: Vec<(String, String)> = files_of(connection, job, &verified)?.into_iter().map(|file| (in_suite(&suite, &file.path), file.content)).collect();

    // The repository had no suite: the one the tests were verified in comes with them, made as the
    // runner was handed it (`handed_scaffold`), beside them in its folder.
    if scaffolded {
        let (_, accounts) = handed_scaffold(connection, job.id, project_id)?;
        let scaffold = crate::scaffold::files(&job.project_key, &accounts, &tests_folder(connection, job.id)?);

        files.splice(0..0, scaffold.into_iter().map(|file| (in_suite(&suite, &file.path), file.content)));
    }

    let org_id = hub_app::services::orgs::project_org(connection, project_id)?;
    let issues: HashMap<String, String> = query_all(
        connection,
        "SELECT f.finding_key, i.key FROM e2e_finding_issue f JOIN issue i ON i.id = f.issue_id WHERE f.run_id = ?1",
        [run_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?
    .into_iter()
    .collect();
    let short_goal = comment_text(&goal, 60);
    // No `#<n>` (GitHub links it to an issue or pull request of the repository) and no `@name`.
    let title = match short_goal.is_empty() {
        true => format!("e2e scenarios from exploration run {run_id}"),
        false => format!("e2e scenarios from exploration run {run_id} ({})", unlinked(&short_goal)),
    };
    let mut body = format!(
        "Tests team-hub made from [exploration {run_id}]({}) of project {}, verified on a runner (test job {}) before this pull request was opened.\n\n",
        crate::routes::run_url(app, &job.project_key, run_id, org_id),
        job.project_key,
        job.id
    );

    if !goal.trim().is_empty() {
        body.push_str(&format!("**Goal:** {}\n\n", quiet(&goal)));
    }

    if scaffolded {
        body.push_str(&format!(
            "### A new e2e suite (`{}`)\n\nThe repository had no e2e suite, so these tests come with the one team-hub verified them in: it tests the app by its address and needs nothing of the app's own code. Its `README.md` says how to run it; team-hub's runners find it as the repository's suite from now on. Add `APP_URL`, the address of the app under test, under Variables in the project's test settings in team-hub.\n\n",
            if suite.is_empty() { "." } else { &suite }
        ));
    }

    let section = |kind: E2eScenarioKind| -> Vec<&StoredTest> { stored.iter().filter(|stored| stored.test.kind == kind && stored.verdict == E2eScenarioVerdict::Verified).collect() };
    let regression = section(E2eScenarioKind::Regression);
    let repro = section(E2eScenarioKind::Repro);

    if let Some(first) = regression.first() {
        body.push_str(&format!(
            "### Regression tests (`{}`)\n\nEach replays a step of the exploration that worked, and passed when it was verified.\n\n",
            in_suite(&suite, &first.test.file)
        ));

        for stored in &regression {
            body.push_str(&format!("- {} (step {})\n", quiet(&stored.test.title), stored.test.step.unwrap_or_default()));
        }

        body.push('\n');
    }

    if let Some(first) = repro.first() {
        body.push_str(&format!(
            "### Repro tests (`{}`)\n\nEach reproduces a finding of the exploration and failed on an assertion when it was verified: it fails until the finding is fixed. They are tagged `{REPRO_TAG}`; keep them out of the runs that gate merges.\n\n",
            in_suite(&suite, &first.test.file)
        ));

        for stored in &repro {
            let finding = stored.test.finding.as_deref().unwrap_or_default();
            let issue = issues.get(finding).map(|key| format!(", issue {key}")).unwrap_or_default();

            body.push_str(&format!("- {} (finding {}{issue})\n", quiet(&stored.test.title), quiet(finding)));
        }

        body.push('\n');
    }

    let left_out = |verdict: E2eScenarioVerdict| -> Vec<&StoredTest> { stored.iter().filter(|stored| stored.verdict == verdict).collect() };

    for (verdict, heading) in [
        (E2eScenarioVerdict::Rejected, "### Left out\n\nThese did not verify, so they are not in this pull request:\n\n"),
        (E2eScenarioVerdict::Inconclusive, "### To verify again\n\nThe run lost its signed-in session in these, so they are not in this pull request either:\n\n"),
    ] {
        let tests = left_out(verdict);

        if tests.is_empty() {
            continue;
        }

        body.push_str(heading);

        for stored in &tests {
            body.push_str(&format!("- {}: {}\n", quiet(&stored.test.title), quiet(stored.reason.as_deref().unwrap_or(""))));
        }

        body.push('\n');
    }

    let mut shown: Vec<String> = verified.iter().map(|test| test.file.clone()).collect::<HashSet<_>>().into_iter().collect();
    shown.sort();
    body.push_str(&format!(
        "### Running them\n\nIn the suite's folder (`{}`):\n\n```\n{}npx e2e run {}\nnpx e2e run --exclude-tag {REPRO_TAG}\n```\n\nThe second is a run that gates merges: it leaves the repro tests out.\n",
        if suite.is_empty() { "." } else { &suite },
        if scaffolded { "npm install\nnpx e2e-web install chromium\n" } else { "" },
        shown.join(" ")
    ));

    Ok(Some(FilesPullRequest {
        repo: job.repo.clone(),
        parent,
        base: job.branch.clone(),
        branch: format!("team-hub/exploration-{run_id}-scenarios"),
        fallback_branch: format!("team-hub/exploration-{run_id}-scenarios-{}", job.id),
        message: format!("Add the e2e tests made from exploration {run_id} of {}", job.project_key),
        title: title.chars().take(250).collect(),
        body: body.chars().take(60_000).collect(),
        files,
        as_user: Some(job.requested_by),
        confined,
    }))
}

/// The pull requests this server process is opening now: by its `App` (its address; tests run
/// several at once) and job, with how many callers hold each. `recover_deliveries` takes one left
/// `opening` for cut short only when it is not among them: a pull request opened again long after
/// its job ended is still being opened.
static OPENING: std::sync::LazyLock<std::sync::Mutex<HashMap<(usize, Id), usize>>> = std::sync::LazyLock::new(Default::default);

fn opening() -> std::sync::MutexGuard<'static, HashMap<(usize, Id), usize>> {
    OPENING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn app_key(app: &App) -> usize {
    std::ptr::from_ref(&**app).addr()
}

/// A pull request being opened (`OPENING`), until it is dropped.
pub struct Opening {
    key: (usize, Id),
}

impl Opening {
    fn start(app: &App, job_id: Id) -> Self {
        let key = (app_key(app), job_id);
        *opening().entry(key).or_default() += 1;

        Self { key }
    }

    fn is_open(app: &App, job_id: Id) -> bool {
        opening().contains_key(&(app_key(app), job_id))
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        let mut held = opening();

        if let Some(count) = held.get_mut(&self.key) {
            *count -= 1;

            if *count == 0 {
                held.remove(&self.key);
            }
        }
    }
}

/// A pull request claimed (`claim`) and planned, for `open` to ask GitHub for.
pub struct Delivery {
    _opening: Opening,
    job_id: Id,
    project_id: Id,
    state: E2eJobState,
    request: FilesPullRequest,
}

/// Which pull request `claim` takes: the first of a job that has just succeeded, or one that
/// failed, opened again (`open_again`).
#[derive(Clone, Copy, PartialEq)]
enum Claim {
    First,
    Again,
}

/// Claims the pull request of the verified tests of `scenarios` job `job_id` in `tx`, and plans it:
/// marked `opening` in the same write that finds it unclaimed (`Claim::First`: none yet; or
/// `Claim::Again`: failed), so two callers never both open it. Without anything to open, what
/// came of it is kept at once: `none` when no test was verified, `failed` when what it needs is
/// missing. Only the database: `open` asks GitHub, never inside a write. The pull request is confined
/// (`FilesPullRequest::confined`) when the job is, or whoever opens it again (`confined`), for that
/// attempt alone.
fn claim(tx: &Tx, job_id: Id, which: Claim, confined: bool) -> ApiResult<Option<Delivery>> {
    // Marked before the claim is written: `recover_deliveries` never sees it `opening` and unmarked.
    let marked = Opening::start(tx.app(), job_id);
    let unclaimed = match which {
        Claim::First => "pull_request_state IS NULL",
        Claim::Again => "pull_request_state = 'failed'",
    };
    let changed = tx.execute(
        &format!("UPDATE e2e_job SET pull_request_state = 'opening', pull_request_error = NULL WHERE id = ?1 AND state = 'succeeded' AND {unclaimed}"),
        [job_id],
    )?;

    if changed == 0 {
        return Ok(None);
    }

    let held = jobs::held(tx, job_id)?;
    let planned = match pull_request_of(tx, tx.app(), &held.job, held.project_id) {
        Ok(Some(request)) => Some(FilesPullRequest { confined: request.confined || confined, ..request }),
        Ok(None) => {
            tx.execute("UPDATE e2e_job SET pull_request_state = 'none', pull_request_error = ?1 WHERE id = ?2", (NONE_VERIFIED, job_id))?;
            None
        }
        Err(error) => {
            tx.execute("UPDATE e2e_job SET pull_request_state = 'failed', pull_request_error = ?1 WHERE id = ?2", (&error.message, job_id))?;
            None
        }
    };

    announce(tx, held.project_id, job_id, held.job.state)?;

    Ok(planned.map(|request| Delivery { _opening: marked, job_id, project_id: held.project_id, state: held.job.state, request }))
}

/// The pull request of `scenarios` job `job_id` claimed, in the write that ends the job, as it
/// succeeds (`jobs::finish_job`): the caller hands it to `open_in_background` once the write is
/// done, and the job is answered `opening` without waiting for GitHub.
pub fn claim_first(tx: &Tx, job_id: Id) -> ApiResult<Option<Delivery>> {
    claim(tx, job_id, Claim::First, false)
}

/// Asks GitHub for the pull request `delivery` planned: in the name of whoever asked for it when
/// their GitHub account is linked, else as the GitHub App (`App::open_files_pull_request`). What
/// came of it (the pull request, or why there is none) is kept with the job, and its pages hear
/// of it. Takes a while (a few calls to GitHub, each within its client's 20 seconds): run it
/// in the background of a request.
pub fn open(app: &App, delivery: Delivery) {
    let Delivery { job_id, project_id, state, request, .. } = &delivery;
    let job_id = *job_id;
    let outcome = app.open_files_pull_request(*project_id, request);
    let recorded = app.write(Actor::system("Tests"), |tx| {
        match &outcome {
            Ok(Some(opened)) => tx.execute(
                "UPDATE e2e_job SET pull_request_state = 'opened', pull_request_url = ?1, pull_request_number = ?2, pull_request_branch = ?3, pull_request_error = NULL WHERE id = ?4",
                (&opened.url, opened.number, &opened.branch, job_id),
            )?,
            Ok(None) => tx.execute(
                "UPDATE e2e_job SET pull_request_state = 'failed', pull_request_error = ?1 WHERE id = ?2",
                (
                    format!("No GitHub App connection reaches {} in this project, so the verified tests could not be proposed as a pull request", request.repo),
                    job_id,
                ),
            )?,
            Err(error) => tx.execute("UPDATE e2e_job SET pull_request_state = 'failed', pull_request_error = ?1 WHERE id = ?2", (&error.message, job_id))?,
        };

        announce(tx, *project_id, job_id, *state)
    });

    if let Err(error) = recorded {
        tracing::warn!("what came of the pull request of test job {job_id} could not be kept: {}", error.message);
    }
    // Only now is it no longer being opened (`delivery` is dropped).
}

/// `open` on a thread of its own, for a request that claimed the pull request: called in the
/// request's blocking work right after the write that claimed it, never after its `.await`. A
/// request dropped meanwhile (a runner past its timeout, a closed tab) still runs its blocking work
/// to the end, so the claim it commits always has someone opening it; else it would stay `opening`
/// and be taken for cut short, with no retry.
pub fn open_in_background(app: &App, delivery: Delivery) {
    let app = app.clone();
    std::thread::spawn(move || open(&app, delivery));
}

/// Opens the pull request of the verified tests of `scenarios` job `job_id`, once it has succeeded
/// and nobody claimed it (`claim`, then `open`), for `recover_deliveries`: only once, since it is
/// claimed first, so a second call does nothing.
pub fn deliver(app: &App, job_id: Id) {
    match app.write(Actor::system("Tests"), |tx| claim(tx, job_id, Claim::First, false)) {
        Ok(Some(delivery)) => open(app, delivery),
        Ok(None) => {}
        Err(error) => tracing::warn!("the pull request of test job {job_id} could not be planned: {}", error.message),
    }
}

/// Whether the pull request of a job, failed with `error`, can be opened again (`open_again`): not
/// when the attempt may have opened it after all (the server stopped in the middle, GitHub did not
/// confirm a call it may have carried out, or took the pull request without saying which), since a
/// second attempt would take the other branch and open it twice.
fn can_open_again(state: Option<&str>, error: Option<&str>) -> bool {
    state == Some("failed") && !error.is_some_and(|error| error == CUT_SHORT || error == OPENED_UNSAID || error.starts_with(UNCONFIRMED_BY_GITHUB))
}

/// The pull requests the server did not get to, for the module's background thread: one of a job
/// that succeeded without `deliver` starting (the server stopped between the two) is opened now;
/// one the server stopped in the middle of opening is marked failed rather than opened again, since
/// it may exist already. One this process is still opening (`OPENING`), such as one opened again
/// long after its job ended, is left alone; and one of an organization that can only be read now (to
/// be deleted, or suspended) is opened once the organization works again.
pub fn recover_deliveries(app: &App) -> ApiResult<()> {
    let (opening_since, undelivered_since) = (jobs::minutes_ago(OPENING_MINUTES), jobs::minutes_ago(UNDELIVERED_MINUTES));
    let ended = "kind = 'scenarios' AND state = 'succeeded' AND coalesce(finished_at, created_at) < ?1";
    let (cut_short, undelivered) = app.read(|connection| {
        let cut_short: Vec<(Id, Id)> =
            query_all(connection, &format!("SELECT id, project_id FROM e2e_job WHERE {ended} AND pull_request_state = 'opening'"), [&opening_since], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let working = format!("project_id IN (SELECT id FROM project WHERE org_id IN {WORKING_ORGS})");
        let undelivered: Vec<Id> =
            query_all(connection, &format!("SELECT id FROM e2e_job WHERE {ended} AND pull_request_state IS NULL AND {working}"), [&undelivered_since], |row| row.get(0))?;

        Ok((cut_short, undelivered))
    })?;

    if !cut_short.is_empty() {
        app.write(Actor::system("Tests"), |tx| {
            for (job_id, project_id) in &cut_short {
                // Looked at in the write: a pull request opened again is marked before it is claimed.
                if Opening::is_open(tx.app(), *job_id) {
                    continue;
                }

                if tx.execute("UPDATE e2e_job SET pull_request_state = 'failed', pull_request_error = ?1 WHERE id = ?2 AND pull_request_state = 'opening'", (CUT_SHORT, job_id))? > 0 {
                    announce(tx, *project_id, *job_id, E2eJobState::Succeeded)?;
                }
            }

            Ok(())
        })?;
    }

    for job_id in undelivered {
        deliver(app, job_id);
    }

    Ok(())
}

/// Opens the pull request of a `scenarios` job again, after it failed (`Claim::Again`): for those
/// who edit its project. Refused unless it failed, and when the failed attempt may have opened it
/// (`can_open_again`). The job is answered `opening`; GitHub is asked in the background.
fn claim_again(tx: &Tx, user: &AuthUser, job_id: Id) -> ApiResult<(E2eScenarioJob, Option<Delivery>)> {
    let held = jobs::held(tx, job_id)?;
    let access = project_access_by_id(tx, user, held.project_id).map_err(|_| ApiError::not_found("Job"))?;

    if held.job.kind != E2eJobKind::Scenarios {
        return Err(ApiError::not_found("Job"));
    }

    access.require_edit()?;
    let (state, error): (Option<String>, Option<String>) =
        tx.query_row("SELECT pull_request_state, pull_request_error FROM e2e_job WHERE id = ?1", [job_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    if state.as_deref() != Some("failed") || held.job.state != E2eJobState::Succeeded {
        return Err(ApiError::conflict(NOT_FAILED));
    }

    if !can_open_again(state.as_deref(), error.as_deref()) {
        return Err(ApiError::conflict(MAY_EXIST));
    }

    let delivery = claim(tx, job_id, Claim::Again, user.confined)?;

    Ok((scenario_job(tx, job_id)?, delivery))
}

// ---------- routes ----------

/// The scenarios jobs of an exploration, newest first, and the folder their files go into by default.
pub fn of_run(app: &App, connection: &Connection, user: &AuthUser, run_id: Id) -> ApiResult<E2eRunScenarios> {
    let (exploration, _) = exploration(connection, user, run_id, false)?;
    let ids: Vec<Id> = query_all(connection, "SELECT id FROM e2e_job WHERE source_run_id = ?1 AND kind = 'scenarios' ORDER BY id DESC", [run_id], |row| row.get(0))?;
    let jobs = ids.into_iter().map(|id| scenario_job(connection, id)).collect::<ApiResult<Vec<_>>>()?;

    let has_repository = settings::load_with_project_repo(app, connection, exploration.project_id)?.repo_to_test().is_some();

    Ok(E2eRunScenarios { default_folder: default_folder(connection, exploration.project_id)?, has_repository, jobs })
}

async fn run_scenarios(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eRunScenarios> {
    app.run(move |app| {
        jobs::fail_stale(app)?;

        app.read(|connection| of_run(app, connection, &user, id))
    })
    .await
    .map(Json)
}

async fn preview(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<E2eScenarioRequest>) -> Reply<E2eScenarioPreview> {
    app.run(move |app| preview_of(app, &user, id, &request)).await.map(Json)
}

async fn start(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<E2eScenarioRequest>) -> Reply<E2eScenarioJob> {
    app.run(move |app| app.write(user.actor(), |tx| start_job(tx, &user, id, &request))).await.map(Json)
}

/// A `scenarios` job for whoever sees its project; another kind of job is not one.
async fn job_scenarios(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eScenarioJob> {
    app.run(move |app| {
        app.read(|connection| {
            let held = jobs::held(connection, id)?;
            project_access_by_id(connection, &user, held.project_id).map_err(|_| ApiError::not_found("Job"))?;

            if held.job.kind != E2eJobKind::Scenarios {
                return Err(ApiError::not_found("Job"));
            }

            scenario_job(connection, id)
        })
    })
    .await
    .map(Json)
}

/// `POST /jobs/{id}/scenarios/pull-request`: the pull request of a scenarios job opened again
/// (`claim_again`), answered at once while GitHub is asked in the background.
async fn open_again(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eScenarioJob> {
    app.run(move |app| {
        let (scenarios, delivery) = app.write(user.actor(), |tx| claim_again(tx, &user, id))?;

        if let Some(delivery) = delivery {
            open_in_background(app, delivery);
        }

        Ok(scenarios)
    })
    .await
    .map(Json)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn record() -> Value {
        json!({
            "goal": "Explore the cart\nlike a first-time buyer",
            "steps": [
                { "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed", "summary": "The total follows the quantities." },
                { "index": 2, "title": "Discount code", "instruction": "Apply the code WELCOME10", "status": "failed", "summary": "Refused." },
                { "index": 3, "title": "Cart quantities", "instruction": "Empty the cart", "status": "passed" },
                { "index": 4, "title": "", "instruction": "  ", "status": "passed" },
            ],
            "findings": [
                { "id": "finding-1", "index": 0, "kind": "issue", "title": "Cart total does not update", "expected": "The total follows the quantity",
                  "actual": "The total stays", "reproduction": ["Open /cart", "Raise the quantity of the first line to 3"], "path": "/cart" },
                { "index": 1, "kind": "warning", "title": "Badge overlaps the logo", "expected": "", "actual": "The badge covers the logo", "reproduction": [], "path": "https://elsewhere.example.com/x" },
                { "id": "note", "kind": "note", "title": "Not a finding" },
            ],
        })
    }

    #[test]
    fn a_step_that_worked_becomes_a_regression_test_that_opens_the_app_and_acts() {
        let tests = generate(&record(), 15, 1, "tests", None, &[1], &[]).unwrap();

        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0].file, "tests/exploration-15.e2e.ts");
        assert_eq!(tests[0].kind, E2eScenarioKind::Regression);
        assert_eq!(
            tests[0].code,
            "test(\"Cart quantities\", { tags: [\"exploration\"] }, async ({ app, agent }) => {\n  // Step 1 of the exploration: it fails when the agent does not get the step done.\n  await app.open();\n  await agent.act(\"Change the quantities in the cart\");\n});\n"
        );
    }

    #[test]
    fn a_finding_becomes_a_repro_test_tagged_bugbash_that_replays_its_steps_and_asserts_what_was_expected() {
        let tests = generate(&record(), 15, 1, "", Some("owner"), &[], &["finding-1".to_string(), "#1".to_string()]).unwrap();

        assert_eq!(tests[0].file, "exploration-15.bugbash.e2e.ts");
        assert_eq!(
            tests[0].code,
            "test(\"Cart total does not update\", { session: \"owner\", tags: [\"bugbash\", \"exploration\"] }, async ({ app, agent }) => {\n  // Finding finding-1 of the exploration: fails until it is fixed.\n  await app.open(\"/cart\");\n  await agent.act(\"Open /cart\");\n  await agent.act(\"Raise the quantity of the first line to 3\");\n  await agent.assert(\"The total follows the quantity\");\n});\n"
        );
        // A replay of what the exploration did gets no hint about the file chooser (TEAM-88): only the
        // run of a scenario composed in team-hub does, in its suite's config (`scaffold::for_scenario_run`).
        assert!(tests.iter().all(|test| !test.code.contains(crate::file_chooser::FILE_CHOOSER_HINT)));
        // No expectation: the opposite of what happened. A page elsewhere is not opened.
        assert!(tests[1].code.contains("await app.open();\n"), "{}", tests[1].code);
        assert!(tests[1].code.contains("agent.assert(\"It does not happen that: The badge covers the logo\")"), "{}", tests[1].code);
        assert_eq!(tests[1].finding.as_deref(), Some("#1"));
    }

    #[test]
    fn text_from_the_record_cannot_leave_its_string_or_its_comment() {
        let hostile = json!({
            "goal": "g",
            "steps": [{ "index": 1, "title": "x\"); process.exit(1); (\"", "instruction": "a`${process.env.KEY}`\\\u{2028}b", "status": "passed", "summary": "end\u{2029}require('fs')" }],
            "findings": [{ "id": "f\u{2028}process.exit(1)\n//", "index": 0, "kind": "issue", "title": "t", "expected": "e", "actual": "a", "reproduction": [] }],
        });
        let tests = generate(&hostile, 1, 1, "", None, &[1], &["f\u{2028}process.exit(1)\n//".to_string()]).unwrap();
        let code: String = tests.iter().map(|test| test.code.as_str()).collect();

        assert!(code.contains(r#"test("x\"); process.exit(1); (\"","#), "{code}");
        assert!(code.contains(r#"agent.act("a`${process.env.KEY}`\\\u2028b")"#), "{code}");
        assert!(!code.contains("require('fs')"), "a step's summary is not in its test: {code}");
        assert!(code.contains("// Finding f process.exit(1) // of the exploration"), "{code}");
        assert!(!code.contains('\u{2028}') && !code.contains('\u{2029}'));
        // Every line of code is a statement of the template or a comment: nothing the record wrote starts a line.
        for line in code.lines() {
            let line = line.trim_start();
            assert!(
                ["test(", "//", "await ", "});"].iter().any(|start| line.starts_with(start)),
                "a line nobody wrote on purpose: {line}"
            );
        }
    }

    #[test]
    fn a_choice_is_refused_when_empty_too_large_or_naming_what_the_record_lacks() {
        let record = record();

        assert_eq!(generate(&record, 1, 1, "", None, &[], &[]).unwrap_err(), NOTHING_CHOSEN);
        assert!(generate(&record, 1, 1, "", None, &[9], &[]).unwrap_err().contains("no step 9"));
        assert!(generate(&record, 1, 1, "", None, &[2], &[]).unwrap_err().contains("did not pass"));
        assert!(generate(&record, 1, 1, "", None, &[4], &[]).unwrap_err().contains("no instruction"));
        assert!(generate(&record, 1, 1, "", None, &[], &["note".to_string()]).unwrap_err().contains("no finding note"));
        let many: Vec<i64> = (0..=MAX_TESTS as i64).collect();
        assert!(generate(&record, 1, 1, "", None, &many, &[]).unwrap_err().contains("At most"));
    }

    #[test]
    fn titles_are_unique_in_their_file_and_tests_keep_the_record_order() {
        let tests = generate(&record(), 7, 1, "e2e", None, &[3, 1, 1], &[]).unwrap();
        let titles: Vec<&str> = tests.iter().map(|test| test.title.as_str()).collect();

        assert_eq!(titles, ["Cart quantities", "Cart quantities (2)"]);
        assert_eq!(tests.iter().map(|test| test.step).collect::<Vec<_>>(), [Some(1), Some(3)]);
    }

    #[test]
    fn the_files_hold_only_the_tests_given_each_under_a_header_that_says_where_they_come_from() {
        let tests = generate(&record(), 15, 1, "tests", None, &[1, 3], &["finding-1".to_string()]).unwrap();
        let header = Header { run_id: 15, project_key: "AT", date: "2026-12-09", goal: "Explore the cart\nlike a\u{2028}first-time buyer" };
        let all = assemble(&header, &tests.iter().collect::<Vec<_>>());

        assert_eq!(all.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["tests/exploration-15.e2e.ts", "tests/exploration-15.bugbash.e2e.ts"]);
        assert!(all[0].content.starts_with(
            "// Generated by team-hub from exploration run 15 of project AT on 2026-12-09.\n// Goal: Explore the cart like a first-time buyer\n// Regression tests"
        ));
        assert!(all[0].content.contains("import { test } from 'e2e';\n\ntest(\"Cart quantities\""));
        assert!(all[1].content.contains("--exclude-tag bugbash"));

        // Only the repro test verified: the regression file is not there at all.
        let verified = assemble(&header, &[&tests[2]]);
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].path, "tests/exploration-15.bugbash.e2e.ts");
        assert_eq!(verified[0].content.matches("test(").count(), 1);
    }

    fn result(file: &str, status: E2eStatus, code: Option<&str>) -> ParsedResult {
        ParsedResult {
            file: file.to_string(),
            title: "t".to_string(),
            variant: String::new(),
            tags: Vec::new(),
            declared_line: None,
            line: None,
            status,
            duration_ms: 0,
            attempts: 1,
            message: code.map(|code| format!("{code} happened")),
            error_code: code.map(str::to_string),
            agent_steps: 0,
            model_calls: 0,
            model_tokens: 0,
            cost_usd: None,
            model_usage: Vec::new(),
            notes: Vec::new(),
            issue_keys: Vec::new(),
            session: None,
            setup: false,
        }
    }

    #[test]
    fn a_regression_test_verifies_when_it_passes_and_a_repro_test_when_an_assertion_fails() {
        let passed = result("a", E2eStatus::Passed, None);
        let asserted = result("a", E2eStatus::Failed, Some("ASSERTION_FAILED"));
        let inconclusive = result("a", E2eStatus::Failed, Some("ASSERTION_INCONCLUSIVE"));
        let down = result("a", E2eStatus::Failed, Some("ENVIRONMENT_UNAVAILABLE"));
        let skipped = result("a", E2eStatus::Skipped, None);

        assert_eq!(verdict(E2eScenarioKind::Regression, &[&passed], None), (E2eScenarioVerdict::Verified, None));
        assert_eq!(verdict(E2eScenarioKind::Repro, &[&asserted], None), (E2eScenarioVerdict::Verified, None));

        let rejected = |kind, results: &[&ParsedResult]| verdict(kind, results, None).1.unwrap();
        assert_eq!(rejected(E2eScenarioKind::Regression, &[&asserted]), "It did not pass: ASSERTION_FAILED: ASSERTION_FAILED happened");
        assert_eq!(rejected(E2eScenarioKind::Repro, &[&passed]), PASSED_REPRO);
        assert!(rejected(E2eScenarioKind::Repro, &[&inconclusive]).starts_with("It failed, but not by an assertion"));
        assert!(rejected(E2eScenarioKind::Repro, &[&down]).contains("ENVIRONMENT_UNAVAILABLE"));
        assert_eq!(rejected(E2eScenarioKind::Regression, &[&skipped]), SKIPPED);
        // Neither a code nor a message: said in words of its own, not as a reason.
        let unsaid = result("a", E2eStatus::Failed, None);
        assert_eq!(rejected(E2eScenarioKind::Regression, &[&unsaid]), FAILED_UNSAID);
        assert_eq!(rejected(E2eScenarioKind::Repro, &[&unsaid]), REPRO_FAILED_UNSAID);
        // On every target it ran on.
        assert_eq!(rejected(E2eScenarioKind::Repro, &[&asserted, &passed]), PASSED_REPRO);
        assert_eq!(rejected(E2eScenarioKind::Regression, &[]), NOT_INCLUDED);
        assert_eq!(verdict(E2eScenarioKind::Regression, &[], Some("NO_TESTS: nothing matched")).1.unwrap(), "The run did not include it: NO_TESTS: nothing matched");
    }

    /// TEAM-162, from AT's run 42 (job 183): 37 tests found the app on its sign-in page once the run's
    /// session was gone, and failed with AUTH_CREDENTIAL_UNAVAILABLE. That is the run's problem, not the
    /// test's: neither verified nor left out, but to be verified again, on any target it ran on.
    #[test]
    fn a_test_that_found_itself_signed_out_is_to_be_verified_again() {
        let passed = result("a", E2eStatus::Passed, None);
        let asserted = result("a", E2eStatus::Failed, Some("ASSERTION_FAILED"));

        for code in SESSION_LOST {
            let lost = result("a", E2eStatus::Failed, Some(code));

            for kind in [E2eScenarioKind::Regression, E2eScenarioKind::Repro] {
                let (verdict_of, reason) = verdict(kind, &[&lost], None);
                assert_eq!(verdict_of, E2eScenarioVerdict::Inconclusive);
                assert_eq!(reason.unwrap(), format!("The run lost its signed-in session, a problem of the run and not of the test: verify it again. {code}: {code} happened"));
            }

            assert_eq!(verdict(E2eScenarioKind::Regression, &[&passed, &lost], None).0, E2eScenarioVerdict::Inconclusive);
            assert_eq!(verdict(E2eScenarioKind::Repro, &[&asserted, &lost], None).0, E2eScenarioVerdict::Inconclusive);
        }

        let mut unsaid = result("a", E2eStatus::Failed, None);
        unsaid.error_code = Some("SESSION_EXPIRED".to_string());
        unsaid.message = None;
        assert_eq!(verdict(E2eScenarioKind::Regression, &[&unsaid], None).1.unwrap(), "The run lost its signed-in session, a problem of the run and not of the test: verify it again. SESSION_EXPIRED");
        assert_eq!(E2eScenarioVerdict::parse("inconclusive"), Some(E2eScenarioVerdict::Inconclusive));
    }

    #[test]
    fn the_folder_is_inside_the_suite_and_not_hidden() {
        assert_eq!(checked_folder("./tests/").unwrap(), "tests");
        assert_eq!(checked_folder("").unwrap(), "");
        assert_eq!(checked_folder("modules/clients").unwrap(), "modules/clients");

        for wrong in ["../x", "/abs", "a\\b", ".e2e", "tests/.hidden", "a//b", "--config=x", "tests/-x"] {
            assert!(checked_folder(wrong).is_err(), "{wrong}");
        }
    }

    /// TEAM-63: GitHub links `#12` (and `acme/shop#12`) to an issue or pull request of the repository,
    /// and notifies `@name`: neither reaches a pull request's title or description as it was written.
    #[test]
    fn text_for_a_pull_request_links_no_issue_and_mentions_nobody() {
        assert_eq!(unlinked("Check #12, acme/shop#7 and @everyone"), "Check #\u{200b}12, acme/shop#\u{200b}7 and @\u{200b}everyone");
        // A `#` before anything but a digit links nothing.
        assert_eq!(unlinked("C# and #heading"), "C# and #heading");
        assert_eq!(quiet("Fix #3"), "Fix #\u{200b}3");
        assert!(can_open_again(Some("failed"), Some("GitHub answered 403 to POST /repos/acme/shop/pulls: nope")));
        assert!(!can_open_again(Some("failed"), Some(CUT_SHORT)));
        assert!(!can_open_again(Some("failed"), Some("GitHub did not confirm it took this, but it may have; look at the conversation before sending it again")));
        assert!(!can_open_again(Some("failed"), Some("GitHub did not say which pull request it opened")));
        assert!(!can_open_again(Some("opened"), None));
        assert!(!can_open_again(None, None));
    }

    #[test]
    fn a_step_without_a_summary_acts_as_one_with_a_summary_does() {
        let tests = generate(&record(), 15, 1, "", None, &[3], &[]).unwrap();
        assert_eq!(
            tests[0].code,
            "test(\"Cart quantities\", { tags: [\"exploration\"] }, async ({ app, agent }) => {\n  // Step 3 of the exploration: it fails when the agent does not get the step done.\n  await app.open();\n  await agent.act(\"Empty the cart\");\n});\n"
        );
    }

    /// TEAM-63, from AT run 15 (job #23): 0 of 7 regression tests verified, most on ASSERTION_FAILED,
    /// because each asserted its step's whole summary. That summary claimed what a finding of the same
    /// exploration contradicts (the note is saved; a finding of that step: the note is garbled) and
    /// details the step never checked (REGON, the contact person, the bank account). A regression
    /// test asserts none of it: it replays the instruction, which `agent.act` fails on by itself.
    #[test]
    fn a_regression_test_asserts_no_part_of_its_steps_summary_neither_what_a_finding_contradicts_nor_what_the_step_never_checked() {
        let record = json!({
            "goal": "Przetestuj zarządzanie klientami",
            "steps": [
                { "index": 1, "title": "Dodawanie klienta", "instruction": "Dodaj nowego klienta z NIP 5250001009 i zapisz go", "status": "passed",
                  "summary": "Klient został dodany. Wypełniono NIP, REGON 012345678, osobę kontaktową Jan Kowalski i rachunek bankowy; klient jest na liście." },
                { "index": 2, "title": "Edycja klienta i trwałość", "instruction": "Edytuj klienta, dodaj notatkę i sprawdź, czy zmiany zostają po odświeżeniu", "status": "passed",
                  "summary": "Notatka „Stały klient” została zapisana i jest widoczna po odświeżeniu strony." },
            ],
            "findings": [
                { "id": "garbled-note", "index": 0, "step": 2, "kind": "issue", "severity": 3, "title": "Notatka klienta jest zniekształcona po zapisie",
                  "expected": "Notatka „Stały klient” po zapisie", "actual": "Notatka „St?y klient”", "reproduction": ["Edytuj klienta", "Dodaj notatkę „Stały klient”", "Zapisz"] },
            ],
        });
        let tests = generate(&record, 15, 1, "tests", Some("owner"), &[1, 2], &["garbled-note".to_string()]).unwrap();
        let (regression, repro): (Vec<&GeneratedTest>, Vec<&GeneratedTest>) = tests.iter().partition(|test| test.kind == E2eScenarioKind::Regression);

        assert_eq!(regression.len(), 2);
        for test in &regression {
            assert!(!test.code.contains("agent.assert"), "a regression test asserts nothing of the summary: {}", test.code);
            assert_eq!(test.code.matches("await agent.act(").count(), 1, "{}", test.code);
        }
        assert!(regression[0].code.contains(&format!("await agent.act({});", ts_string("Dodaj nowego klienta z NIP 5250001009 i zapisz go"))), "{}", regression[0].code);
        assert!(!regression[0].code.contains("REGON") && !regression[0].code.contains("Kowalski") && !regression[0].code.contains("rachunek"), "{}", regression[0].code);
        assert!(!regression[1].code.contains("została zapisana"), "the note the finding says is garbled is not asserted saved: {}", regression[1].code);
        // The finding is its repro test's to assert.
        assert_eq!(repro.len(), 1);
        assert!(repro[0].code.contains(&format!("await agent.assert({});", ts_string("Notatka „Stały klient” po zapisie"))), "{}", repro[0].code);
    }

    #[test]
    fn titles_are_in_nfc_and_fit_the_bytes_e2e_takes_even_with_a_number_added() {
        let finding = |id: &str, title: &str| json!({ "id": id, "kind": "issue", "title": title, "expected": "e", "reproduction": [] });
        let record = json!({ "steps": [
            { "index": 1, "title": "界".repeat(200), "instruction": "i", "status": "passed" },
            { "index": 2, "title": "界".repeat(200), "instruction": "i", "status": "passed" },
            { "index": 3, "title": "😀".repeat(200), "instruction": "i", "status": "passed" },
        ], "findings": [finding("nfd", "Cafe\u{301} menu"), finding("nfc", "Caf\u{e9} menu ")] });
        let keys: Vec<String> = ["nfd", "nfc"].map(String::from).to_vec();
        let tests = generate(&record, 1, 1, "", None, &[1, 2, 3], &keys).unwrap();

        for test in &tests {
            assert!(test.title.len() <= 512, "{} bytes: {}", test.title.len(), test.title);
        }
        assert!(tests[0].title.ends_with('…') && tests[0].title.len() <= MAX_TITLE_BYTES, "{}", tests[0].title);
        assert_eq!(tests[1].title, format!("{} (2)", tests[0].title));
        assert!(tests[2].title.len() <= MAX_TITLE_BYTES && tests[2].title.ends_with('…'));
        // Decomposed, the title is registered and reported composed; two that differ only so are one title.
        assert_eq!(tests[3].title, "Caf\u{e9} menu");
        assert_eq!(tests[4].title, "Caf\u{e9} menu (2)");
    }

    #[test]
    fn a_later_job_of_the_same_exploration_names_its_files_apart() {
        assert_eq!(file_of("tests", 15, 1, E2eScenarioKind::Regression), "tests/exploration-15.e2e.ts");
        assert_eq!(file_of("tests", 15, 2, E2eScenarioKind::Regression), "tests/exploration-15-2.e2e.ts");
        assert_eq!(file_of("", 15, 3, E2eScenarioKind::Repro), "exploration-15-3.bugbash.e2e.ts");
    }

    #[test]
    fn a_finding_opens_only_a_page_of_the_app() {
        assert_eq!(open_call(Some(" /cart?x=1 ")), "await app.open(\"/cart?x=1\");");

        for elsewhere in ["//elsewhere.example/x", "/\\elsewhere.example/x", "/a\\b", "https://elsewhere.example/x", "cart", "/a\nb"] {
            assert_eq!(open_call(Some(elsewhere)), "await app.open();", "{elsewhere:?}");
        }
    }

    #[test]
    fn a_comment_is_one_line_and_cut() {
        assert_eq!(comment_text("a\nb\rc\u{2028}d\u{2029}e\u{85}f", 100), "a b c d e f");
        assert_eq!(comment_text("abcdef", 4), "abc…");
    }
}
