//! How explorations of a project improve from run to run (TEAM-29, `docs/e2e-jobs.md` → "Exploration
//! metrics"): for each exploration its steps, duration and model cost, and how many of its findings
//! are new and how many were found by an earlier exploration of the project already (repeated).
//!
//! A finding is told from another across runs by its title and path (`brief::finding_identity`:
//! each as one line, secrets named, never cut, case aside), so a finding the brief told the agent
//! about and that it reported again counts as repeated. "Earlier" is by when the runs started
//! (`started_at`, then id), as the lists order them, whatever order their reports arrived in, and
//! covers every earlier exploration of the project. Counted from the records on each read: a run
//! posted late, or deleted, changes the counts of the runs after it.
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

use hub_app::db::query_all;
use hub_app::{ApiResult, App};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::Value;

use crate::brief::{finding_identity, is_finding, known_finding};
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

/// The findings of every exploration of project `project_id`, new or repeated.
pub fn project_findings(app: &App, connection: &Connection, project_id: Id) -> ApiResult<HashMap<Id, RunFindings>> {
    let secrets = Secrets::of_project(app, connection, project_id)?;
    let runs: Vec<(Id, Option<String>)> = query_all(
        connection,
        &format!(
            "SELECT r.id, CASE json_type(r.explore, '$.findings') WHEN 'array' THEN json_extract(r.explore, '$.findings') END
             FROM e2e_run r WHERE r.project_id = ?1 AND {IS_EXPLORATION} ORDER BY r.started_at, r.id"
        ),
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let runs: Vec<(Id, Value)> = runs.into_iter().map(|(id, findings)| (id, findings.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))).collect();

    Ok(classify(&runs, &secrets))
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
    fn the_trend_shows_ten_unless_asked_and_at_most_fifty() {
        assert_eq!(trend_limit(None), TREND_SHOWN);
        assert_eq!(trend_limit(Some(3)), 3);
        assert_eq!(trend_limit(Some(0)), 1);
        assert_eq!(trend_limit(Some(500)), MAX_TREND);
    }
}
