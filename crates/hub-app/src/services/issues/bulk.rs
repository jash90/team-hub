//! What a bulk change does to each issue beyond its patch: labels and components added or
//! taken away, whatever each issue already has.

use hub_core::{Id, IssuePatch};
use rusqlite::Connection;
use serde::Deserialize;

use crate::db::query_all;
use crate::error::ApiResult;

/// Labels and components to add to every selected issue, or to take from it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BulkSets {
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub add_component_ids: Vec<Id>,
    pub remove_component_ids: Vec<Id>,
}

/// `patch` for one issue, with `sets` turned into its whole new list of labels and of
/// components. A label is the same whatever its case, as the database compares it.
pub fn patch_with_sets(connection: &Connection, issue_id: Id, patch: &IssuePatch, sets: &BulkSets) -> ApiResult<IssuePatch> {
    let mut patch = patch.clone();

    if !sets.add_labels.is_empty() || !sets.remove_labels.is_empty() {
        let mut labels: Vec<String> =
            query_all(connection, "SELECT label FROM issue_label WHERE issue_id = ?1 ORDER BY label", [issue_id], |row| row.get(0))?;
        labels.retain(|label| !sets.remove_labels.iter().any(|gone| gone.trim().eq_ignore_ascii_case(label)));

        for label in &sets.add_labels {
            if !labels.iter().any(|known| known.eq_ignore_ascii_case(label.trim())) {
                labels.push(label.trim().to_string());
            }
        }

        patch.labels = Some(labels);
    }

    if !sets.add_component_ids.is_empty() || !sets.remove_component_ids.is_empty() {
        let mut ids: Vec<Id> =
            query_all(connection, "SELECT component_id FROM issue_component WHERE issue_id = ?1 ORDER BY component_id", [issue_id], |row| {
                row.get(0)
            })?;
        ids.retain(|id| !sets.remove_component_ids.contains(id));

        for id in &sets.add_component_ids {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }

        patch.component_ids = Some(ids);
    }

    Ok(patch)
}
