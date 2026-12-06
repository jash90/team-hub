//! Keeps `gh_drift` — where an issue's status and its code disagree — up to date.

use chrono::Utc;
use hub_app::db::query_all;
use hub_app::ApiResult;
use hub_core::dev::{classify_drift_many, DevSummary, DriftConfig, DriftInput};
use hub_core::{Id, StatusCategory};
use rusqlite::Connection;

use crate::model::{dev_summaries, id_list};

/// SQL, true when the status `s` of an issue is where its project's "pull request opened" rule
/// moves issues, and not also where a new branch moves them: a status for review.
pub(crate) const IN_REVIEW: &str = "(s.id IN (SELECT status_id FROM gh_rule WHERE project_id = s.project_id AND trigger = 'pr_opened')
     AND s.id NOT IN (SELECT status_id FROM gh_rule WHERE project_id = s.project_id AND trigger = 'branch_created'))";

/// Recomputes drift for `issue_ids`. Only issues of projects with a connected repository
/// are judged: without one, "in progress with no code" would be true of everything. Epics
/// and subtasks are not judged either; the code belongs to the issue between them.
pub fn recompute_drift(connection: &Connection, issue_ids: &[Id]) -> ApiResult<()> {
    if issue_ids.is_empty() {
        return Ok(());
    }

    let ids = id_list(issue_ids);
    let issues = query_all(
        connection,
        &format!(
            "SELECT i.id, s.category, i.status_since, s.review_after_merge, {IN_REVIEW} FROM issue i JOIN status s ON s.id = i.status_id
             WHERE i.id IN ({ids}) AND i.project_id IN (SELECT project_id FROM gh_repo)
               AND i.type_id IN (SELECT id FROM issue_type WHERE level = 'standard')"
        ),
        [],
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, bool>(3)?, row.get::<_, bool>(4)?)),
    )?;
    let summaries = dev_summaries(connection, issue_ids)?;
    let nothing = DevSummary::default();
    let inputs: Vec<DriftInput> = issues
        .iter()
        .map(|(id, category, since, review_after_merge, in_review)| DriftInput {
            category: StatusCategory::parse(category).unwrap_or(StatusCategory::Todo),
            review_after_merge: *review_after_merge,
            in_review: *in_review,
            in_status_since: since,
            dev: summaries.get(id).unwrap_or(&nothing),
        })
        .collect();
    let drift = classify_drift_many(&inputs, DriftConfig::default(), Utc::now());

    connection.execute(&format!("DELETE FROM gh_drift WHERE issue_id IN ({ids})"), [])?;

    for ((issue_id, ..), kinds) in issues.iter().zip(drift) {
        for kind in kinds {
            connection.execute("INSERT OR IGNORE INTO gh_drift (issue_id, kind) VALUES (?1, ?2)", (issue_id, kind.as_str()))?;
        }
    }

    Ok(())
}

/// The issues whose drift can change: open ones, and those with code or drift already.
const JUDGED: &str = "SELECT i.id FROM issue i JOIN status s ON s.id = i.status_id
     WHERE i.project_id IN (SELECT project_id FROM gh_repo)
       AND (s.category != 'done' OR i.id IN (SELECT issue_id FROM gh_ref) OR i.id IN (SELECT issue_id FROM gh_drift))";

/// Recomputes drift for every open or recently changed issue of the projects that have a
/// repository; some kinds of drift appear with the mere passing of time.
pub fn recompute_all(connection: &Connection) -> ApiResult<usize> {
    let issue_ids: Vec<Id> = query_all(connection, JUDGED, [], |row| row.get(0))?;

    recompute_drift(connection, &issue_ids)?;

    Ok(issue_ids.len())
}

/// Recomputes drift for one project's issues, after its statuses changed what they mean.
pub fn recompute_project(connection: &Connection, project_id: Id) -> ApiResult<()> {
    let issue_ids: Vec<Id> = query_all(connection, &format!("{JUDGED} AND i.project_id = ?1"), [project_id], |row| row.get(0))?;

    recompute_drift(connection, &issue_ids)
}
