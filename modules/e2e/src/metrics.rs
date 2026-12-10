//! How explorations of a project improve from run to run (TEAM-29, `docs/e2e-jobs.md` → "Exploration
//! metrics"): for each exploration its steps, duration and model cost, and how many of its findings
//! are new and how many were found by an earlier exploration of the project already (repeated).
//!
//! A finding is told from another across runs by its title and path (`brief::finding_identity`:
//! each as one line, secrets named, never cut, case aside), so a finding the brief told the agent
//! about and that it reported again counts as repeated. "Earlier" is by when the runs started
//! (`started_at`, then id), as the lists order them, whatever order their reports arrived in, and
//! covers every earlier exploration of the project: a run posted late, or deleted, changes the counts
//! of the runs after it.
//!
//! Counted once and kept (TEAM-101), not on each read: the list and the trend of the Tests page are
//! asked for together and again on every live event of the module, and counting reads the findings
//! of every exploration the project ever had. Each read still asks which explorations the project
//! has (`Stamp`: each one's id, start, when it was stored and the report's run id, in the order
//! counted, none of its record) and what its secrets are (`Secrets::fingerprint`), and counts anew
//! when either changed since: a run posted, posted late, deleted or told an exploration (its job tied
//! to it), a secret or a test account's password set. A run's record never changes once stored
//! (`ingest::store_run` writes it only with the run), so the stamp leaves it out. Kept in the
//! server's memory per database and project, for at most `MAX_KEPT_PROJECTS` projects. Requests that
//! find a project's counts out of date at the same time (the list and the trend after a run is
//! posted) count them once: the others wait for that count and use it when their stamp is its.
//!
//! Each finding a record keeps (of kind `issue` or `warning`) is new or repeated, so the two add up
//! to its findings: one without a title, which nothing can match, is new, and so is one the same run
//! reported twice that no earlier run had. Findings a record over 2 MB did not keep are neither.
//!
//! The cost is what the job's model cost the organization (`e2e_job.model_cost_usd`, its tokens at
//! the provider's prices, `jobs::charge_model`), else what the report says (`e2e_run.cost_usd`); a
//! charge of nothing (no step ran on the organization's model) gives way to the report's figure. e2e
//! reads an OpenRouter call's cost from `usage.cost` alone (`readCost` in `@e2e-dev/core`), and
//! OpenRouter's docs count a call made with the customer's own key at the provider (BYOK,
//! `is_byok`) as that `cost` plus `upstream_inference_cost`
//! (https://openrouter.ai/docs/cookbook/evaluate-and-optimize/replay-production-prompts), so the
//! report's figure can leave the provider's charge out.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::hash::Hash;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use hub_app::db::query_all;
use hub_app::{ApiResult, App};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::Value;

use crate::brief::{finding_identity, is_finding, known_finding, RUN_FINDINGS};
use crate::library::Secrets;
use crate::model::IS_EXPLORATION;
use crate::types::E2eExploration;

/// How many explorations the trend shows unless asked for another number.
pub const TREND_SHOWN: i64 = 10;
/// The most the trend shows.
pub const MAX_TREND: i64 = 50;

/// The new and the repeated findings of one exploration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFindings {
    pub new: i64,
    pub repeated: i64,
    /// For each item of the record's findings, by its position: whether it is a repeated finding.
    pub repeated_at: Vec<bool>,
}

/// The findings of each run of `runs` (id and its record's findings, in the order the runs
/// started), new or repeated.
pub fn classify(runs: &[(Id, Value)], secrets: &Secrets) -> HashMap<Id, RunFindings> {
    let mut earlier: HashSet<String> = HashSet::new();
    let mut classified = HashMap::new();

    for (run_id, findings) in runs {
        let mut counts = RunFindings::default();
        let mut found = Vec::new();

        for finding in findings.as_array().into_iter().flatten() {
            if !is_finding(finding) {
                counts.repeated_at.push(false);
                continue;
            }

            let identity = known_finding(finding).map(|known| finding_identity(&known, secrets));
            let repeated = identity.as_ref().is_some_and(|identity| earlier.contains(identity));
            match repeated {
                true => counts.repeated += 1,
                false => counts.new += 1,
            }
            counts.repeated_at.push(repeated);
            found.extend(identity);
        }

        earlier.extend(found);
        classified.insert(*run_id, counts);
    }

    classified
}

/// The most projects whose counts are kept at once; past it, all kept are dropped and counted anew
/// when next asked for.
pub const MAX_KEPT_PROJECTS: usize = 256;

/// What the counts of a project's explorations were counted from: each exploration (its id, when it
/// started, when it was stored, the report's run id), in the order counted, and the project's
/// secrets (`Secrets::fingerprint`). Counts kept are used while it stays the same.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    runs: Vec<StampedRun>,
    secrets: u64,
}

type StampedRun = (Id, String, String, Option<String>);

/// The counts of a project's explorations, and what they were counted from.
struct Kept {
    stamp: Stamp,
    findings: Arc<HashMap<Id, RunFindings>>,
}

/// A project's counts, if counted yet, behind the lock a request holds while it counts them anew.
type Slot = Arc<Mutex<Option<Kept>>>;

/// Keyed by the database too, so two applications in one process (tests) never share one, as
/// `CATALOGS` of the agents module.
static KEPT: LazyLock<Mutex<HashMap<(PathBuf, Id), Slot>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The explorations of project `project_id` in the order they are counted (`started_at`, then id),
/// as `Stamp` names them, with `columns` after them (none: "").
fn stamped_runs<T>(connection: &Connection, project_id: Id, columns: &str, rest: impl Fn(&rusqlite::Row) -> rusqlite::Result<T>) -> ApiResult<Vec<(StampedRun, T)>> {
    query_all(
        connection,
        &format!("SELECT r.id, r.started_at, r.created_at, r.external_id{columns} FROM e2e_run r WHERE r.project_id = ?1 AND {IS_EXPLORATION} ORDER BY r.started_at, r.id"),
        [project_id],
        |row| Ok(((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?), rest(row)?)),
    )
}

/// The findings of every exploration of project `project_id`, new or repeated: as last counted
/// while the project's explorations and secrets are what they were then (`Stamp`), else counted
/// now, and kept.
pub fn project_findings(app: &App, connection: &Connection, project_id: Id) -> ApiResult<Arc<HashMap<Id, RunFindings>>> {
    let secrets = Secrets::of_project(app, connection, project_id)?;
    let key = (app.config.database_path(), project_id);
    let stamp = Stamp { runs: stamped_runs(connection, project_id, "", |_| Ok(()))?.into_iter().map(|(run, ())| run).collect(), secrets: secrets.fingerprint() };

    kept_or_counted(&KEPT, key, &stamp, MAX_KEPT_PROJECTS, || {
        // Stamped from the rows counted, not from those asked about above: a run stored in between
        // is counted under a stamp that has it.
        let rows = stamped_runs(connection, project_id, &format!(", {RUN_FINDINGS}"), |row| row.get::<_, Option<String>>(4))?;
        let counted = Stamp { runs: rows.iter().map(|(run, _)| run.clone()).collect(), secrets: stamp.secrets };
        let runs: Vec<(Id, Value)> = rows.into_iter().map(|((id, ..), findings)| (id, findings.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))).collect();

        Ok((counted, classify(&runs, &secrets)))
    })
}

/// The counts kept under `key` (among at most `most` kept) while counted from `stamp`, else those
/// `count` gives (with what they were counted from), then kept. The key's lock is held while
/// counting, so requests asking at the same time wait for one count instead of each counting.
/// A lock poisoned by a count that panicked still holds whole counts, checked against the stamp.
fn kept_or_counted<K: Eq + Hash>(
    slots: &Mutex<HashMap<K, Slot>>,
    key: K,
    stamp: &Stamp,
    most: usize,
    count: impl FnOnce() -> ApiResult<(Stamp, HashMap<Id, RunFindings>)>,
) -> ApiResult<Arc<HashMap<Id, RunFindings>>> {
    let slot = {
        let mut slots = slots.lock().unwrap_or_else(PoisonError::into_inner);
        match slots.get(&key) {
            Some(slot) => slot.clone(),
            None => {
                let slot = Slot::default();
                keep(&mut slots, key, slot.clone(), most);
                slot
            }
        }
    };
    let mut kept = slot.lock().unwrap_or_else(PoisonError::into_inner);

    if let Some(kept) = kept.as_ref().filter(|kept| &kept.stamp == stamp) {
        return Ok(kept.findings.clone());
    }

    let (stamp, findings) = count()?;
    let findings = Arc::new(findings);
    *kept = Some(Kept { stamp, findings: findings.clone() });

    Ok(findings)
}

/// Keeps `value` under `key` among at most `most` kept: when another key would be one too many, all
/// kept before are dropped first.
fn keep<K: Eq + Hash, V>(kept: &mut HashMap<K, V>, key: K, value: V, most: usize) {
    if kept.len() >= most && !kept.contains_key(&key) {
        kept.clear();
    }

    kept.insert(key, value);
}

/// Fills in the new and repeated findings of `explorations` of project `project_id`.
pub fn fill(app: &App, connection: &Connection, project_id: Id, explorations: &mut [E2eExploration]) -> ApiResult<()> {
    if explorations.is_empty() {
        return Ok(());
    }

    let findings = project_findings(app, connection, project_id)?;

    for exploration in explorations {
        if let Some(counts) = findings.get(&exploration.id) {
            exploration.new_findings = counts.new;
            exploration.repeated_findings = counts.repeated;
        }
    }

    Ok(())
}

/// `?limit=` of the trend: `TREND_SHOWN` unless given, at most `MAX_TREND`.
pub fn trend_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(TREND_SHOWN).clamp(1, MAX_TREND)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_finding_an_earlier_run_reported_is_repeated_and_the_counts_add_up_to_the_findings() {
        let first = json!([
            { "kind": "issue", "title": "Cart total does not update", "path": "/cart" },
            { "kind": "warning", "title": "Badge overlaps the logo", "path": "/cart" },
        ]);
        let second = json!([
            // The same title and path, in other case and spacing: repeated.
            { "kind": "issue", "title": "cart total  does not update", "path": "/cart" },
            // The same title at another path: new.
            { "kind": "issue", "title": "Cart total does not update", "path": "/checkout" },
            // Not a finding: neither.
            { "kind": "note", "title": "Badge overlaps the logo", "path": "/cart" },
            // No title: nothing can match it, so it is new.
            { "kind": "warning", "title": " " },
            // Reported twice in this run, never before: both new.
            { "kind": "warning", "title": "Typo in footer" },
            { "kind": "warning", "title": "Typo in footer" },
        ]);
        let third = json!([
            { "kind": "warning", "title": "Typo in footer" },
            { "kind": "warning", "title": "Badge overlaps the logo", "path": "/cart" },
            { "kind": "issue", "title": "Cart total does not update", "path": "/checkout" },
        ]);
        let classified = classify(&[(1, first), (2, json!("not a list")), (3, second), (4, third)], &Secrets::default());

        assert_eq!(classified[&1], RunFindings { new: 2, repeated: 0, repeated_at: vec![false, false] });
        assert_eq!(classified[&2], RunFindings::default());
        assert_eq!(classified[&3], RunFindings { new: 4, repeated: 1, repeated_at: vec![true, false, false, false, false, false] });
        assert_eq!(classified[&4], RunFindings { new: 0, repeated: 3, repeated_at: vec![true, true, true] });
    }

    #[test]
    fn a_finding_is_matched_with_its_secrets_named() {
        let secrets = Secrets::new([("SHOP_PASSWORD".to_string(), "Tajne-Haslo-42".to_string())], [], []);
        let classified = classify(
            &[(1, json!([{ "kind": "issue", "title": "Login fails with Tajne-Haslo-42" }])), (2, json!([{ "kind": "issue", "title": "Login fails with {{SHOP_PASSWORD}}" }]))],
            &secrets,
        );

        assert_eq!(classified[&2].repeated, 1);
    }

    #[test]
    fn a_long_title_at_another_path_is_a_new_finding() {
        let title = "Checkout total is wrong ".repeat(10);
        let classified = classify(
            &[(1, json!([{ "kind": "issue", "title": title, "path": "/cart" }])), (2, json!([{ "kind": "issue", "title": title, "path": "/checkout" }]))],
            &Secrets::default(),
        );

        assert_eq!(classified[&2], RunFindings { new: 1, repeated: 0, repeated_at: vec![false] });
    }

    #[test]
    fn at_most_so_many_projects_are_kept_and_one_too_many_drops_those_kept_before() {
        let mut kept = HashMap::new();
        for project in 0..3 {
            keep(&mut kept, project, "counted", 3);
        }
        // Counted anew for a project already kept: the others stay.
        keep(&mut kept, 2, "counted anew", 3);
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[&2], "counted anew");

        // A fourth project: the three kept before are dropped.
        keep(&mut kept, 3, "counted", 3);
        assert_eq!(kept, HashMap::from([(3, "counted")]));
    }

    #[test]
    fn requests_finding_the_counts_out_of_date_at_the_same_time_count_them_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Barrier;
        use std::time::Duration;

        let slots: Mutex<HashMap<&str, Slot>> = Mutex::new(HashMap::new());
        let stamp = Stamp { runs: vec![(1, "2026-12-08T10:00:00.000Z".into(), "2026-12-08T10:05:00.000Z".into(), None)], secrets: 0 };
        let counts = AtomicUsize::new(0);
        let count = |stamp: &Stamp| -> ApiResult<(Stamp, HashMap<Id, RunFindings>)> {
            counts.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(100));
            Ok((stamp.clone(), HashMap::from([(1, RunFindings { new: 1, repeated: 0, repeated_at: vec![false] })])))
        };
        let together = Barrier::new(4);

        let found: Vec<_> = std::thread::scope(|scope| {
            let asking: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        together.wait();
                        kept_or_counted(&slots, "WEB", &stamp, MAX_KEPT_PROJECTS, || count(&stamp)).unwrap()
                    })
                })
                .collect();
            asking.into_iter().map(|asked| asked.join().unwrap()).collect()
        });

        assert_eq!(counts.load(Ordering::SeqCst), 1, "the others waited for the one count");
        assert!(found.iter().all(|findings| Arc::ptr_eq(findings, &found[0])));

        // Asked with another stamp (a run posted since), counted anew.
        let later = Stamp { secrets: 1, ..stamp.clone() };
        kept_or_counted(&slots, "WEB", &later, MAX_KEPT_PROJECTS, || count(&later)).unwrap();
        assert_eq!(counts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_trend_shows_ten_unless_asked_and_at_most_fifty() {
        assert_eq!(trend_limit(None), TREND_SHOWN);
        assert_eq!(trend_limit(Some(3)), 3);
        assert_eq!(trend_limit(Some(0)), 1);
        assert_eq!(trend_limit(Some(500)), MAX_TREND);
    }
}
