//! Known paths that may no longer work (TEAM-29, `docs/e2e-jobs.md` → "Known paths that may no
//! longer work"): a step of the project's library whose last use failed is marked, in the library
//! and in the brief the next exploration starts with (`brief::STALE_NOTE`), until a later use passes.
//!
//! A use is a step that ran as the library step and ended with a verdict on it:
//! - in a scenario's run (TEAM-84), each of its steps, which names the library step it ran as
//!   (`e2e_library_run_step.step_id`);
//! - in an exploration, a step whose title, folded as the library compares texts (`library::fold`,
//!   after `library::normalise`), is that of one of the project's own steps (kind `act`; the
//!   built-in login and upload steps have templates for titles). The planner of `e2e explore` names
//!   each step "the area or flow as a heading of two to five words" (`dist/explore/plan.js`) and
//!   reads none of team-hub's instructions, so nothing links one of its steps to a library step but
//!   the title; a step only like one (`library::SIMILAR_AT_LEAST`) is no use of it, as a wrong
//!   mark would tell the next agent a working path is broken.
//!
//! Only two outcomes are a verdict on the path: `passed` clears the mark, `failed` sets it (for an
//! exploration, "a charter the application would not let you carry out at all", `dist/explore/
//! executor.js`). `blocked` (a credential, the environment or a limit stopped the step before a
//! product verdict, `docs/agent-steps.mdx`), `exhausted`, `timed-out`, `cancelled` and `not-run`
//! change nothing. A use older than the newest verdict kept (`verdict_at`) changes nothing either,
//! so a report that arrives late cannot undo a newer one. Changing a step's text keeps its mark:
//! only a use that passes clears it.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use hub_app::db::{query_all, query_one};
use hub_app::{ApiResult, Tx};
use hub_core::Id;
use serde_json::Value;

use crate::library::{fold, normalise, Secrets};

/// The marks of the scenarios' runs that reported before marks were kept (a migration of the
/// module, run once): each library step takes the newest use of it in a scenario's run that passed
/// or failed, at the time it started (else its job's start, else when the job was queued), written
/// as `utc` writes a time (SQLite's `strftime` reads `Z` and an offset, and writes UTC). The
/// explorations before are not read again: their steps would have to be matched in Rust.
pub const BACKFILL: &str = r#"
UPDATE e2e_library_step
SET verdict_at = u.at,
    stale_at = CASE WHEN u.status = 'failed' THEN u.at END,
    stale_run_id = CASE WHEN u.status = 'failed' THEN u.run_id END
FROM (
    SELECT step_id, status, run_id, at, row_number() OVER (PARTITION BY step_id ORDER BY at DESC, job_id DESC) AS newest
    FROM (
        SELECT rs.step_id, rs.status, rs.job_id, j.run_id,
               coalesce(strftime('%Y-%m-%dT%H:%M:%fZ', rs.started_at), strftime('%Y-%m-%dT%H:%M:%fZ', j.started_at), strftime('%Y-%m-%dT%H:%M:%fZ', j.created_at)) AS at
        FROM e2e_library_run_step rs JOIN e2e_job j ON j.id = rs.job_id
        WHERE rs.step_id IS NOT NULL AND rs.status IN ('passed', 'failed')
    )
    WHERE at IS NOT NULL
) u
WHERE u.step_id = e2e_library_step.id AND u.newest = 1;
"#;

/// Whether a step's outcome is a verdict on its path: `Some(true)` when it failed, `Some(false)`
/// when it passed, none for any other outcome.
pub fn verdict(status: &str) -> Option<bool> {
    match status {
        "passed" => Some(false),
        "failed" => Some(true),
        _ => None,
    }
}

/// A time as the server writes one (UTC, milliseconds, `Z`), so that two compare as text; none for
/// a text that is no time.
pub fn utc(text: &str) -> Option<String> {
    let time = DateTime::parse_from_rfc3339(text.trim()).ok()?;

    Some(time.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Notes a use of library step `step_id` at `at` (a time as `utc` writes it): it failed (`failed`)
/// in run `run_id`, or it passed. Whether the step's mark was written: not for a use older than the
/// newest verdict kept.
pub fn note_use(tx: &Tx, step_id: Id, at: &str, failed: bool, run_id: Option<Id>) -> ApiResult<bool> {
    let changed = tx.execute(
        "UPDATE e2e_library_step SET verdict_at = ?2, stale_at = CASE WHEN ?3 THEN ?2 END, stale_run_id = CASE WHEN ?3 THEN ?4 END
         WHERE id = ?1 AND (verdict_at IS NULL OR verdict_at <= ?2)",
        (step_id, at, failed, run_id),
    )?;

    Ok(changed > 0)
}

/// Notes the uses of library steps in the run of scenario-run job `job_id`, once the results of its
/// steps are recorded (`library_scenarios::record_step_results`): each step at the time it started,
/// else the job's.
pub fn note_scenario_run(tx: &Tx, job_id: Id) -> ApiResult<()> {
    let job: Option<(Id, Option<Id>, Option<String>, String)> =
        query_one(tx, "SELECT project_id, run_id, started_at, created_at FROM e2e_job WHERE id = ?1", [job_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
    let Some((project_id, run_id, started_at, created_at)) = job else { return Ok(()) };
    let steps: Vec<(Id, String, Option<String>)> = query_all(
        tx,
        "SELECT step_id, status, started_at FROM e2e_library_run_step WHERE job_id = ?1 AND step_id IS NOT NULL AND status IS NOT NULL ORDER BY position",
        [job_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let job_at = started_at.as_deref().and_then(utc).or_else(|| utc(&created_at)).unwrap_or_else(|| tx.now.clone());
    let mut changed = Vec::new();

    for (step_id, status, started_at) in steps {
        let Some(failed) = verdict(&status) else { continue };
        let at = started_at.as_deref().and_then(utc).unwrap_or_else(|| job_at.clone());

        if note_use(tx, step_id, &at, failed, run_id)? {
            changed.push(step_id);
        }
    }

    announce(tx, project_id, changed)
}

/// A step of an exploration's record that is a verdict on a path: its folded title, when it
/// started, and whether it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploredUse {
    pub title: String,
    pub at: String,
    pub failed: bool,
}

/// The steps of exploration `record` that are a verdict on a path, in the order they started: each
/// at its `startedAt`, else at `run_started_at`. Titles are folded after their secrets are named.
pub fn explored_uses(record: &Value, run_started_at: &str, secrets: &Secrets) -> Vec<ExploredUse> {
    let mut uses: Vec<ExploredUse> = record["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            let failed = verdict(step["status"].as_str()?)?;
            let title = fold(&normalise(step["title"].as_str()?, secrets).0);
            let at = step["startedAt"].as_str().and_then(utc).or_else(|| utc(run_started_at))?;

            (!title.is_empty()).then_some(ExploredUse { title, at, failed })
        })
        .collect();
    uses.sort_by(|a, b| a.at.cmp(&b.at));

    uses
}

/// Notes the uses of the project's own library steps in exploration `run_id` of project
/// `project_id`, once its report is stored (`routes::post_run`).
pub fn note_exploration(tx: &Tx, project_id: Id, run_id: Id) -> ApiResult<()> {
    let found: Option<(Option<String>, String)> = query_one(tx, "SELECT explore, started_at FROM e2e_run WHERE id = ?1", [run_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let Some((Some(record), started_at)) = found else { return Ok(()) };
    let Ok(record) = serde_json::from_str::<Value>(&record) else { return Ok(()) };
    let secrets = Secrets::of_project(tx.app(), tx, project_id)?;
    let uses = explored_uses(&record, &started_at, &secrets);

    if uses.is_empty() {
        return Ok(());
    }

    let mut library: HashMap<String, Vec<Id>> = HashMap::new();
    let steps: Vec<(Id, String)> = query_all(tx, "SELECT id, title FROM e2e_library_step WHERE project_id = ?1 AND kind = 'act'", [project_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    for (id, title) in steps {
        library.entry(fold(&title)).or_default().push(id);
    }

    let mut changed = Vec::new();
    for found in uses {
        for step_id in library.get(&found.title).into_iter().flatten() {
            if note_use(tx, *step_id, &found.at, found.failed, Some(run_id))? && !changed.contains(step_id) {
                changed.push(*step_id);
            }
        }
    }

    announce(tx, project_id, changed)
}

fn announce(tx: &Tx, project_id: Id, mut changed: Vec<Id>) -> ApiResult<()> {
    changed.sort_unstable();
    changed.dedup();

    match changed.is_empty() {
        true => Ok(()),
        false => crate::library::announce(tx, project_id, &changed),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_pass_or_a_failure_is_a_verdict_on_a_path() {
        assert_eq!(verdict("passed"), Some(false));
        assert_eq!(verdict("failed"), Some(true));
        for other in ["blocked", "exhausted", "timed-out", "cancelled", "not-run", "error", ""] {
            assert_eq!(verdict(other), None, "{other}");
        }
    }

    #[test]
    fn times_are_written_alike_so_they_compare_as_text() {
        assert_eq!(utc("2026-12-08T10:00:00Z").as_deref(), Some("2026-12-08T10:00:00.000Z"));
        assert_eq!(utc("2026-12-08T12:00:00.5+02:00").as_deref(), Some("2026-12-08T10:00:00.500Z"));
        assert_eq!(utc("yesterday"), None);
        assert!(utc("2026-12-08T09:59:59.999Z").unwrap() < utc("2026-12-08T10:00:00Z").unwrap());
    }

    #[test]
    fn an_exploration_uses_the_paths_its_steps_name_with_a_verdict_in_the_order_they_started() {
        let record = json!({ "steps": [
            { "index": 1, "title": "Cart quantities", "status": "passed", "startedAt": "2026-12-08T10:00:30.000Z" },
            { "index": 2, "title": "Discount  code!", "status": "failed", "startedAt": "2026-12-08T10:00:10.000Z" },
            { "index": 3, "title": "Saved account", "status": "blocked", "startedAt": "2026-12-08T10:01:00.000Z" },
            { "index": 4, "title": "Order history", "status": "exhausted" },
            { "index": 5, "title": "Checkout", "status": "passed" },
            { "index": 6, "title": " ", "status": "failed" },
            "not a step",
        ]});
        let uses = explored_uses(&record, "2026-12-08T09:00:00Z", &Secrets::default());

        assert_eq!(
            uses,
            vec![
                ExploredUse { title: "checkout".to_string(), at: "2026-12-08T09:00:00.000Z".to_string(), failed: false },
                ExploredUse { title: fold("Discount code"), at: "2026-12-08T10:00:10.000Z".to_string(), failed: true },
                ExploredUse { title: fold("cart quantities"), at: "2026-12-08T10:00:30.000Z".to_string(), failed: false },
            ]
        );
    }
}
