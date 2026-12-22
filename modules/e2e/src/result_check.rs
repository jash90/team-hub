//! The check of a scenario's run against the scenario's expected result (TEAM-89,
//! `docs/e2e-jobs.md` → "Expected result"): the file the app offered for download in the run,
//! compared by content (`compare`) with the project's test file the scenario expects.
//!
//! - When the run starts, the expected file is noted as it is then (`snapshot`): its name, SHA-256
//!   and where its bytes are. A file a run still needs is not deleted (`test_files::delete_file`).
//! - When the report arrives, the last file of kind `download` in the last attempt of the scenario's
//!   result is noted by the path the report gives it (`record_download`): the runner uploads it
//!   under that path, after the report and before it finishes the job. `e2e_artifact.kind` is told by
//!   the extension and cannot say which files were downloads.
//! - When the job ends without a report, the outcome is `missing` at once (`job_ended`); with one,
//!   the files are compared in a child process (`compare_process`) outside the write that ended it
//!   (`compare_in_background`), and again by
//!   the module's background thread for any job that ended and was not compared (`compare_pending`):
//!   after a restart, or a job the server ended for a runner that went quiet. A check is compared
//!   once: the comparison notes when it starts (`compare_started_at`), and one already started is not
//!   started again. A check started and not decided when the server starts was being compared when it
//!   stopped, perhaps taken down by the files: it is unreadable (`abandon_unfinished`).
//! - At most `limits::comparisons_at_once` comparisons run at a time (`gate`, TEAM-97): each child may
//!   take 2 GB. A comparison takes its slot before it notes that it started, so one that waits for a
//!   slot is not counted as started when the server stops. The background thread never waits, for a
//!   slot or for a comparison: it starts as many as there are free slots, each on a thread of its own,
//!   and leaves the rest to its next pass.
//!
//! The job's state stays as the runner left it: a run whose steps all passed but whose result does
//! not match counts as failed where its scenario's runs are shown.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::thread::JoinHandle;

use hub_app::db::{query_all, query_one};
use hub_app::services::org_deletion::WORKING_ORGS;
use hub_app::{Actor, ApiError, ApiResult, App, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::Value;

use crate::compare::Outcome;
use crate::compare_process::{self, Gate, Slot};
use crate::types::{E2eLibraryResultCheck, E2eResultCheckOutcome};

/// The largest downloaded file compared: an artifact may be larger (200 MB), but both files are read
/// whole to be compared.
pub const MAX_COMPARED_BYTES: u64 = 100 * 1024 * 1024;

const NO_REPORT: &str = "The run ended without a report, so there is no downloaded file to compare";
const NO_DOWNLOAD: &str = "The app downloaded no file in the run";
const NOT_UPLOADED: &str = "The file the app downloaded did not reach team-hub, so it was not compared";
const DOWNLOAD_GONE: &str = "The downloaded file is no longer kept, so it was not compared";
const EXPECTED_GONE: &str = "The expected file was deleted, so nothing was compared";
const UNFINISHED: &str = "The comparison of the files did not finish: the server stopped while it compared them";

/// Notes the expected file of the run of `job_id` as it is now: test file `expected_file_id`, and
/// the step that downloads the result, `download_position` (counted from 1).
pub fn snapshot(tx: &Tx, job_id: Id, expected_file_id: Id, download_position: i64) -> ApiResult<()> {
    let file: Option<(String, String, String)> =
        query_one(tx, "SELECT name, sha256, stored FROM e2e_test_file WHERE id = ?1", [expected_file_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let (name, sha256, stored) = file.ok_or_else(|| ApiError::bad_request("The expected file of this scenario is not among the project's test files: pick another"))?;

    tx.execute(
        "INSERT INTO e2e_scenario_run_check (job_id, expected_file_id, expected_name, expected_sha256, expected_stored, download_position) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![job_id, expected_file_id, name, sha256, stored, download_position],
    )?;

    Ok(())
}

/// The file a result of a report downloaded (an entry of `run.results`): the last artifact of kind
/// `download` of its last attempt, by its path in the report, and what e2e says of its redaction
/// (`complete` when it scanned the file for the run's secrets). e2e lists a download among the
/// artifacts of the attempt; one named only further down counts too.
pub fn downloaded(result: &Value) -> Option<(String, Option<String>)> {
    fn download_of(value: &Value) -> Option<(String, Option<String>)> {
        let fields = value.as_object()?;

        match (fields.get("kind").and_then(Value::as_str), fields.get("path").and_then(Value::as_str)) {
            (Some("download"), Some(path)) => Some((path.to_string(), fields.get("redaction").and_then(Value::as_str).map(str::to_string))),
            _ => None,
        }
    }

    fn walk(value: &Value, found: &mut Vec<(String, Option<String>)>) {
        if let Some(download) = download_of(value) {
            found.push(download);
        }

        match value {
            Value::Object(fields) => fields.values().for_each(|field| walk(field, found)),
            Value::Array(items) => items.iter().for_each(|item| walk(item, found)),
            _ => {}
        }
    }

    let attempt = result.get("attempts")?.as_array()?.last()?;
    let listed: Vec<_> = attempt.get("artifacts").and_then(Value::as_array).into_iter().flatten().filter_map(download_of).collect();

    if let Some(last) = listed.into_iter().last() {
        return Some(last);
    }

    let mut found = Vec::new();
    walk(attempt, &mut found);
    found.pop()
}

/// Notes the file the scenario's result in the report of the run of `job_id` downloaded, for its
/// check; none when it downloaded none (a report sent again replaces what an earlier one said).
pub fn record_download(tx: &Tx, job_id: Id, result: Option<&Value>) -> ApiResult<()> {
    let (path, redaction) = result.and_then(downloaded).unzip();

    tx.execute(
        "UPDATE e2e_scenario_run_check SET download_path = ?2, download_redaction = ?3 WHERE job_id = ?1 AND outcome IS NULL",
        rusqlite::params![job_id, path, redaction.flatten()],
    )?;

    Ok(())
}

/// The outcome of the check of the run of `job_id`, once: pages showing the scenario hear of it.
/// Answers whether it was written (a check already decided is left as it is).
fn decide(tx: &Tx, job_id: Id, outcome: E2eResultCheckOutcome, differences: &[String], artifact_id: Option<Id>) -> ApiResult<bool> {
    let written = tx.execute(
        "UPDATE e2e_scenario_run_check SET outcome = ?2, differences = ?3, download_artifact_id = ?4, checked_at = ?5 WHERE job_id = ?1 AND outcome IS NULL",
        rusqlite::params![job_id, outcome.as_str(), serde_json::to_string(differences)?, artifact_id, &tx.now],
    )?;

    if written == 0 {
        return Ok(false);
    }

    let scenario: Option<(Id, Id)> =
        query_one(tx, "SELECT c.project_id, c.id FROM e2e_library_scenario_run sr JOIN e2e_library_scenario c ON c.id = sr.scenario_id WHERE sr.job_id = ?1", [job_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;

    if let Some((project_id, scenario_id)) = scenario {
        crate::library_scenarios::announce(tx, project_id, scenario_id)?;
    }

    Ok(true)
}

/// The job `job_id` has ended (`jobs::end`): without a report, its check is `missing` now; with
/// one, it waits for the files to be compared.
pub fn job_ended(tx: &Tx, job_id: Id) -> ApiResult<()> {
    let pending: Option<Option<Id>> =
        query_one(tx, "SELECT j.run_id FROM e2e_scenario_run_check k JOIN e2e_job j ON j.id = k.job_id WHERE k.job_id = ?1 AND k.outcome IS NULL", [job_id], |row| row.get(0))?;

    if let Some(None) = pending {
        decide(tx, job_id, E2eResultCheckOutcome::Missing, &[NO_REPORT.to_string()], None)?;
    }

    Ok(())
}

/// What a check that waits for its files to be compared knows of them.
struct Pending {
    project_id: Id,
    run_id: Option<Id>,
    expected_file_id: Option<Id>,
    expected_stored: String,
    download_path: Option<String>,
    masked: bool,
}

/// A name a file was stored under here (`random_token`): nothing that leads out of its folder.
fn is_stored_name(stored: &str) -> bool {
    !stored.is_empty() && stored.chars().all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
}

/// How the files of check `pending` compare, and the artifact compared.
fn compared(app: &App, pending: &Pending) -> ApiResult<(E2eResultCheckOutcome, Vec<String>, Option<Id>)> {
    let missing = |why: &str| Ok((E2eResultCheckOutcome::Missing, vec![why.to_string()], None));

    let Some(run_id) = pending.run_id else { return missing(NO_REPORT) };
    let Some(path) = pending.download_path.as_deref() else { return missing(NO_DOWNLOAD) };
    let artifact: Option<(Id, String, i64)> =
        app.read(|connection| query_one(connection, "SELECT id, stored, size FROM e2e_artifact WHERE run_id = ?1 AND path = ?2", (run_id, path), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))))?;
    let Some((artifact_id, stored, size)) = artifact else { return missing(NOT_UPLOADED) };

    if pending.expected_file_id.is_none() || !is_stored_name(&pending.expected_stored) {
        return Ok((E2eResultCheckOutcome::Unreadable, vec![EXPECTED_GONE.to_string()], Some(artifact_id)));
    }

    if size as u64 > MAX_COMPARED_BYTES {
        let why = format!("The downloaded file is larger than {} MB, too large to compare", MAX_COMPARED_BYTES / (1024 * 1024));

        return Ok((E2eResultCheckOutcome::Unreadable, vec![why], Some(artifact_id)));
    }

    // The files are read by the child process that compares them, never here.
    let expected_file: PathBuf = crate::test_files::project_dir(app, pending.project_id).join(&pending.expected_stored);

    if !expected_file.is_file() {
        return Ok((E2eResultCheckOutcome::Unreadable, vec![EXPECTED_GONE.to_string()], Some(artifact_id)));
    }

    let actual_file = is_stored_name(&stored).then(|| crate::artifacts::run_dir(app, run_id).join(&stored)).filter(|file| file.is_file());
    let Some(actual_file) = actual_file else { return Ok((E2eResultCheckOutcome::Missing, vec![DOWNLOAD_GONE.to_string()], Some(artifact_id))) };
    let name = path.rsplit('/').next().unwrap_or(path);
    let comparison = compare_process::compare_files(&expected_file, &actual_file, name, pending.masked);
    let outcome = match comparison.outcome {
        Outcome::Matches => E2eResultCheckOutcome::Matches,
        Outcome::Differs => E2eResultCheckOutcome::Differs,
        Outcome::Unreadable => E2eResultCheckOutcome::Unreadable,
    };

    Ok((outcome, comparison.differences, Some(artifact_id)))
}

/// The comparisons of this server: at most `limits::comparisons_at_once` at a time
/// (`TEAM_HUB_COMPARISONS`, or what the instance's administrator set since), read again each time
/// a comparison asks, so that a change holds without a restart. A server has one `App`.
pub fn gate(app: &App) -> &'static Gate {
    static GATE: OnceLock<Gate> = OnceLock::new();
    let size = hub_app::services::limits::comparisons_at_once(app);
    let gate = GATE.get_or_init(|| Gate::new(size));
    gate.resize(size);

    gate
}

/// Compares the files of the check of the run of `job_id`, once its job has ended, and writes the
/// outcome; a check already decided or being compared, or of a job still open, is left alone. The
/// files are read and compared outside any write, once a slot of the server's `gate` is free.
pub fn compare_job(app: &App, job_id: Id) -> ApiResult<()> {
    compare_job_through(app, job_id, gate(app))
}

/// `compare_job` through `gate` (a test's). A job with nothing to compare takes no slot, so the end of
/// a run without an expected result never waits behind comparisons.
pub fn compare_job_through(app: &App, job_id: Id, gate: &Gate) -> ApiResult<()> {
    if pending_check(app, job_id)?.is_none() {
        return Ok(());
    }

    compare_job_in(app, job_id, &gate.take())
}

/// Of `e2e_job j`: the jobs whose organization goes on working. The checks of one that can only be
/// read now (to be deleted, or suspended) wait, and are compared once it works again.
fn working() -> String {
    format!("j.project_id IN (SELECT id FROM project WHERE org_id IN {WORKING_ORGS})")
}

/// What the check of the run of `job_id` knows of its files, when it waits to be compared.
fn pending_check(app: &App, job_id: Id) -> ApiResult<Option<Pending>> {
    app.read(|connection| {
        query_one(
            connection,
            &format!(
                "SELECT j.project_id, j.run_id, k.expected_file_id, k.expected_stored, k.download_path, k.download_redaction
                 FROM e2e_scenario_run_check k JOIN e2e_job j ON j.id = k.job_id
                 WHERE k.job_id = ?1 AND k.outcome IS NULL AND k.compare_started_at IS NULL AND j.state IN ('succeeded', 'failed', 'cancelled') AND {}",
                working()
            ),
            [job_id],
            |row| {
                let redaction: Option<String> = row.get(5)?;

                Ok(Pending {
                    project_id: row.get(0)?,
                    run_id: row.get(1)?,
                    expected_file_id: row.get(2)?,
                    expected_stored: row.get(3)?,
                    download_path: row.get(4)?,
                    masked: redaction.as_deref() == Some("complete"),
                })
            },
        )
    })
}

/// `compare_job` in `_slot`, taken before the comparison notes that it started.
fn compare_job_in(app: &App, job_id: Id, _slot: &Slot) -> ApiResult<()> {
    // Read again: it may have been decided while it waited for its slot.
    let pending = pending_check(app, job_id)?;
    let Some(pending) = pending else { return Ok(()) };
    let started = app.write(Actor::system("Tests"), |tx| {
        Ok(tx.execute(
            "UPDATE e2e_scenario_run_check SET compare_started_at = ?2 WHERE job_id = ?1 AND outcome IS NULL AND compare_started_at IS NULL",
            rusqlite::params![job_id, &tx.now],
        )?)
    })?;

    // Another comparison started first.
    if started == 0 {
        return Ok(());
    }

    let decided = compared(app, &pending).and_then(|(outcome, differences, artifact_id)| app.write(Actor::system("Tests"), |tx| decide(tx, job_id, outcome, &differences, artifact_id)));

    // Not decided for a reason of the server's (the database), not the files': it is compared again.
    if decided.is_err() {
        let _ = app.write(Actor::system("Tests"), |tx| {
            Ok(tx.execute("UPDATE e2e_scenario_run_check SET compare_started_at = NULL WHERE job_id = ?1 AND outcome IS NULL", [job_id])?)
        });
    }

    decided.map(|_| ())
}

/// Checks whose comparison started and was never decided: the server stopped while it compared
/// them, perhaps taken down by the files. They are unreadable, not compared again, so a file that
/// takes the server down does so once. Called once, when the module's background thread starts,
/// before any comparison of this server's.
pub fn abandon_unfinished(app: &App) -> ApiResult<()> {
    let unfinished: Vec<Id> = app.read(|connection| {
        query_all(connection, "SELECT job_id FROM e2e_scenario_run_check WHERE outcome IS NULL AND compare_started_at IS NOT NULL ORDER BY job_id", [], |row| row.get(0))
    })?;

    for job_id in unfinished {
        app.write(Actor::system("Tests"), |tx| decide(tx, job_id, E2eResultCheckOutcome::Unreadable, &[UNFINISHED.to_string()], None))?;
    }

    Ok(())
}

/// `compare_job` on a thread of its own, after the write that ended the job has committed. It
/// waits there for a slot.
pub fn compare_in_background(app: &App, job_id: Id) {
    let app = app.clone();

    spawn_comparison(job_id, move || compare_job(&app, job_id));
}

/// Starts the comparisons of checks of jobs that have ended and were not compared, as many as the
/// server's `gate` has free slots, each on a thread of its own, and answers at once: the module's
/// background thread never waits for a comparison. The rest wait for the next pass.
pub fn compare_pending(app: &App) -> ApiResult<Vec<JoinHandle<()>>> {
    compare_pending_through(app, gate(app))
}

/// `compare_pending` through `gate` (a test's). Answers the threads it started, for a caller that
/// waits for them (a test); the module's background thread lets them run.
pub fn compare_pending_through(app: &App, gate: &Gate) -> ApiResult<Vec<JoinHandle<()>>> {
    let free = gate.free();

    if free == 0 {
        return Ok(Vec::new());
    }

    let pending: Vec<Id> = app.read(|connection| {
        query_all(
            connection,
            &format!(
                "SELECT k.job_id FROM e2e_scenario_run_check k JOIN e2e_job j ON j.id = k.job_id
                 WHERE k.outcome IS NULL AND k.compare_started_at IS NULL AND j.state IN ('succeeded', 'failed', 'cancelled') AND {} ORDER BY k.job_id LIMIT ?1",
                working()
            ),
            [free as i64],
            |row| row.get(0),
        )
    })?;
    let mut started = Vec::new();

    for job_id in pending {
        // Taken here, never waited for: one that a job's own end took meanwhile is left for the
        // next pass.
        let Some(slot) = gate.try_take() else { break };
        let app = app.clone();

        started.extend(spawn_comparison(job_id, move || compare_job_in(&app, job_id, &slot)));
    }

    Ok(started)
}

/// Runs `compare` for the check of the run of `job_id` on a thread of its own; the thread, unless
/// the system would start none.
fn spawn_comparison(job_id: Id, compare: impl FnOnce() -> ApiResult<()> + Send + 'static) -> Option<JoinHandle<()>> {
    let spawned = std::thread::Builder::new().name("e2e-compare".to_string()).spawn(move || {
        if let Err(error) = compare() {
            tracing::warn!("could not compare the result of scenario run {job_id}: {}", error.message);
        }
    });

    match spawned {
        Ok(thread) => Some(thread),
        Err(error) => {
            tracing::warn!("could not start the comparison of the result of scenario run {job_id}: {error}");
            None
        }
    }
}

/// The check of the run of `job_id`, when its scenario expected a result.
pub fn check_of(connection: &Connection, job_id: Id) -> ApiResult<Option<E2eLibraryResultCheck>> {
    query_one(
        connection,
        "SELECT outcome, differences, expected_name, expected_file_id, download_artifact_id, download_position FROM e2e_scenario_run_check WHERE job_id = ?1",
        [job_id],
        |row| {
            let outcome: Option<String> = row.get(0)?;
            let differences: String = row.get(1)?;

            Ok(E2eLibraryResultCheck {
                outcome: outcome.as_deref().and_then(E2eResultCheckOutcome::parse),
                differences: serde_json::from_str(&differences).unwrap_or_default(),
                expected_name: row.get(2)?,
                expected_file_id: row.get(3)?,
                download_artifact_id: row.get(4)?,
                download_position: row.get(5)?,
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_download_is_the_last_one_of_the_last_attempt() {
        let artifact = |path: &str, redaction: &str| json!({ "kind": "download", "mediaType": "application/octet-stream", "redaction": redaction, "path": path });
        let result = json!({ "attempts": [
            { "artifacts": [artifact("a/attempt-1/downloads/001-old.pdf", "incomplete")] },
            { "artifacts": [
                { "kind": "screenshot", "path": "a/attempt-2/screenshots/001.png", "mediaType": "image/png" },
                artifact("a/attempt-2/downloads/001-first.csv", "incomplete"),
                artifact("a/attempt-2/downloads/002-report.csv", "complete"),
            ], "steps": [{ "artifacts": [artifact("a/attempt-2/downloads/000-step.pdf", "incomplete")] }] },
        ] });

        assert_eq!(downloaded(&result), Some(("a/attempt-2/downloads/002-report.csv".to_string(), Some("complete".to_string()))));
        // Named only inside a step of the attempt.
        let in_step = json!({ "attempts": [{ "artifacts": [], "steps": [{ "artifacts": [artifact("a/attempt-1/downloads/001-x.pdf", "incomplete")] }] }] });
        assert_eq!(downloaded(&in_step).map(|(path, _)| path), Some("a/attempt-1/downloads/001-x.pdf".to_string()));
        // An earlier attempt's download is not this attempt's.
        assert_eq!(downloaded(&json!({ "attempts": [{ "artifacts": [artifact("x", "complete")] }, { "artifacts": [] }] })), None);
        assert_eq!(downloaded(&json!({ "attempts": [] })), None);
        assert_eq!(downloaded(&json!({})), None);
    }

    #[test]
    fn only_a_name_made_here_is_read_from_disk() {
        assert!(is_stored_name("AbC-12_x"));
        assert!(!is_stored_name(""));
        assert!(!is_stored_name("../secret"));
        assert!(!is_stored_name("a/b"));
    }
}
