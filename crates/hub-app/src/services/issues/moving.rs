//! Dragging an issue: its place in the order, and with it its sprint or status, or whether it is on
//! the board.

use hub_core::rank::rank_between;
use hub_core::{Id, IssuePatch, TypeLevel};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use super::current::{load_current, type_level};
use super::update::update_issue;
use crate::app::Tx;
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MoveRequest {
    /// The issue that ends up directly above this one.
    pub after_key: Option<String>,
    /// The issue that ends up directly below this one.
    pub before_key: Option<String>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub sprint_id: Option<Option<Id>>,
    pub status_id: Option<Id>,
    /// Onto the board of a kanban project, or back to its backlog.
    pub on_board: Option<bool>,
}

fn rank_of(connection: &Connection, key: &str, project_id: Id) -> ApiResult<String> {
    query_one(connection, "SELECT rank FROM issue WHERE key = ?1 COLLATE NOCASE AND project_id = ?2", (key.trim(), project_id), |row| row.get(0))?
        .ok_or_else(|| ApiError::bad_request(format!("{key} is not in this project")))
}

/// Puts an issue on the board of a kanban project, or back in its backlog. A subtask goes where its
/// parent goes, and an epic is on neither. A status the board does not show gives way to one it does.
fn place(tx: &Tx, id: Id, project_id: Id, key: &str, type_id: Id, on_board: bool) -> ApiResult<()> {
    if type_level(tx, type_id, project_id)? != TypeLevel::Standard {
        return Err(ApiError::bad_request("Only an issue that is no epic and no subtask can be moved between the board and the backlog"));
    }

    let split: bool = tx.query_row("SELECT board_mode = 'kanban' AND kanban_backlog FROM project WHERE id = ?1", [project_id], |row| row.get(0))?;

    if !split {
        return Err(ApiError::bad_request("The board of this project has no backlog of its own"));
    }

    if on_board {
        let shown: Option<Id> = query_one(
            tx,
            "SELECT s.id FROM issue i JOIN status now ON now.id = i.status_id
             JOIN status s ON s.project_id = i.project_id AND s.category = now.category AND s.on_board = 1
             WHERE i.id = ?1 ORDER BY s.id != now.id, s.position, s.id LIMIT 1",
            [id],
            |row| row.get(0),
        )?;
        let status_id = shown.ok_or_else(|| ApiError::bad_request("The board shows no status like the one this issue is in"))?;

        update_issue(tx, id, &IssuePatch { status_id: Some(status_id), ..Default::default() })?;
    }

    if tx.execute("UPDATE issue SET on_board = ?1 WHERE id = ?2 AND on_board != ?1", (on_board, id))? == 0 {
        return Ok(());
    }

    tx.emit("issue.placed", Some(project_id), Some(id), json!({ "key": key, "onBoard": on_board }))
}

/// A drag on a board or backlog: a new place in the order, and possibly a new sprint or status.
pub fn move_issue(tx: &Tx, id: Id, request: &MoveRequest) -> ApiResult<()> {
    let current = load_current(tx, id)?;
    let patch = IssuePatch { sprint_id: request.sprint_id, status_id: request.status_id, ..Default::default() };
    update_issue(tx, id, &patch)?;

    if let Some(on_board) = request.on_board {
        place(tx, id, current.project_id, &current.key, current.type_id, on_board)?;
    }

    let above = request.after_key.as_deref().map(|key| rank_of(tx, key, current.project_id)).transpose()?;
    let below = request.before_key.as_deref().map(|key| rank_of(tx, key, current.project_id)).transpose()?;

    let (above, below) = match (above, below) {
        (None, None) => return Ok(()),
        (Some(above), Some(below)) if above < below => (Some(above), Some(below)),
        (Some(above), _) => {
            let next: Option<String> = tx.query_row(
                "SELECT min(rank) FROM issue WHERE project_id = ?1 AND rank > ?2 AND id != ?3",
                (current.project_id, &above, id),
                |row| row.get(0),
            )?;

            (Some(above), next)
        }
        (None, Some(below)) => {
            let previous: Option<String> = tx.query_row(
                "SELECT max(rank) FROM issue WHERE project_id = ?1 AND rank < ?2 AND id != ?3",
                (current.project_id, &below, id),
                |row| row.get(0),
            )?;

            (previous, Some(below))
        }
    };

    tx.execute("UPDATE issue SET rank = ?1 WHERE id = ?2", (rank_between(above.as_deref(), below.as_deref()), id))?;
    tx.emit("issue.ranked", Some(current.project_id), Some(id), json!({ "key": current.key }))
}
