//! What is on the board of a team-managed kanban project and what waits in its backlog. Jira says
//! so for a board as a whole and for no issue on its own, so, as with the order (order.rs), all of
//! it is read and compared with what Jira said the last time.

use std::collections::HashSet;

use hub_app::db::{query_all, query_one};
use hub_app::{Actor, ApiResult, App, Tx};
use hub_core::{BoardMode, Id};
use rusqlite::Connection;
use serde_json::json;

use crate::client::Client;

const LABEL: &str = "Jira";

/// What a board may show: finished work leaves it after two weeks.
const SHOWN: &str = "(statusCategory != Done OR resolved >= -15d OR statusCategoryChangedDate >= -15d)";

/// An issue as it is here: whether it is on the board, what Jira last said of that, and whether a
/// move is still to be sent.
#[derive(PartialEq, Eq, Hash)]
struct Placed {
    id: Id,
    remote_key: String,
    on_board: bool,
    known: Option<bool>,
    sending: bool,
}

/// Puts the issues where they are in Jira, as far as Jira changed that since the last time. The
/// first time, the project's board is split here as well.
pub fn pull(app: &App, client: &Client, project_id: Id, remote_key: &str) -> ApiResult<()> {
    let (mode, before): (String, HashSet<Placed>) = app.read(|connection| {
        let mode = connection.query_row("SELECT board_mode FROM project WHERE id = ?1", [project_id], |row| row.get(0))?;

        Ok((mode, placed(connection, project_id)?.into_iter().collect()))
    })?;

    if BoardMode::parse(&mode) != Some(BoardMode::Kanban) {
        return Ok(());
    }

    // The type of a team-managed board says nothing; the backlog of any other is a matter of statuses.
    let boards = client.boards(remote_key)?;
    let [board] = boards.as_slice() else { return Ok(()) };

    if !board.simple {
        return Ok(());
    }

    let features = client.board_features(&board.id)?;

    if !features.contains("jsw.agility.backlog") || features.contains("jsw.agility.sprints") {
        return app.write(Actor::system(LABEL), |tx| join(tx, project_id));
    }

    // Jira leaves what is in the last column out of the backlog wherever it is: that says nothing.
    let silent = client.columns(&board.id)?.pop().filter(|statuses| !statuses.is_empty());
    let told = silent.map(|statuses| format!(" AND status NOT IN ({})", statuses.join(", "))).unwrap_or_default();
    let listed: HashSet<String> = client.keys(&format!("project = \"{remote_key}\" AND {SHOWN}{told} ORDER BY Rank ASC"))?.into_iter().collect();
    let waiting: HashSet<String> = client.board_backlog(&board.id, SHOWN)?.into_iter().collect();

    app.write(Actor::system(LABEL), |tx| {
        let first =
            tx.execute("UPDATE jira_project SET remote_board = ?2 WHERE project_id = ?1 AND remote_board IS NULL", (project_id, &board.id))? > 0;

        if first {
            tx.execute("UPDATE project SET kanban_backlog = 1 WHERE id = ?1", [project_id])?;
        } else {
            tx.execute("UPDATE jira_project SET remote_board = ?2 WHERE project_id = ?1", (project_id, &board.id))?;
        }

        let mut moved = false;

        for issue in placed(tx, project_id)? {
            // Moved here while Jira was asked, or not sent yet; nothing said of it, or not in the
            // search's index yet.
            if issue.sending || !before.contains(&issue) || !listed.contains(&issue.remote_key) {
                continue;
            }

            let there = !waiting.contains(&issue.remote_key);

            if issue.known == Some(there) {
                continue;
            }

            tx.execute("UPDATE jira_issue SET on_board = ?2 WHERE issue_id = ?1", (issue.id, there))?;
            moved |= tx.execute("UPDATE issue SET on_board = ?2 WHERE id = ?1 AND on_board != ?2", (issue.id, there))? > 0;
        }

        announce(tx, project_id, first, moved)
    })
}

/// Jira's board is no longer split: neither is the one here.
fn join(tx: &Tx, project_id: Id) -> ApiResult<()> {
    if tx.execute("UPDATE jira_project SET remote_board = NULL WHERE project_id = ?1 AND remote_board IS NOT NULL", [project_id])? == 0 {
        return Ok(());
    }

    tx.execute("UPDATE jira_issue SET on_board = NULL WHERE issue_id IN (SELECT id FROM issue WHERE project_id = ?1)", [project_id])?;
    tx.execute("UPDATE project SET kanban_backlog = 0 WHERE id = ?1", [project_id])?;

    announce(tx, project_id, true, false)
}

fn announce(tx: &Tx, project_id: Id, split: bool, moved: bool) -> ApiResult<()> {
    let key: String = tx.query_row("SELECT key FROM project WHERE id = ?1", [project_id], |row| row.get(0))?;

    if split {
        tx.emit("project.updated", Some(project_id), None, json!({ "key": key }))?;
    }

    if split || moved {
        tx.emit("issue.placed", Some(project_id), None, json!({ "key": key }))?;
    }

    Ok(())
}

/// The board to move an issue on, and whether the issue is on it here; nothing where Jira's
/// board is not split, or not known to be.
pub fn to_send(connection: &Connection, project_id: Id, issue_id: Id) -> ApiResult<Option<(String, bool)>> {
    query_one(
        connection,
        "SELECT j.remote_board, i.on_board FROM jira_project j JOIN issue i ON i.id = ?2 WHERE j.project_id = ?1 AND j.remote_board IS NOT NULL",
        (project_id, issue_id),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// Of an issue Jira has said nothing of yet, it is known now that it was on the other side: its
/// listings may go on saying so for a while.
pub fn sent(tx: &Tx, issue_id: Id, on_board: bool) -> ApiResult<()> {
    tx.execute("UPDATE jira_issue SET on_board = ?2 WHERE issue_id = ?1 AND on_board IS NULL", (issue_id, !on_board))?;

    Ok(())
}

/// What Jira would not move goes back to where it is there.
pub fn take_back(tx: &Tx, project_id: Id, issue_id: Id, on_board: bool) -> ApiResult<()> {
    let changed = tx.execute("UPDATE issue SET on_board = ?2 WHERE id = ?1 AND on_board != ?2", (issue_id, !on_board))?;

    announce(tx, project_id, false, changed > 0)
}

fn placed(connection: &Connection, project_id: Id) -> ApiResult<Vec<Placed>> {
    query_all(
        connection,
        "SELECT i.id, j.remote_key, i.on_board, j.on_board, coalesce(d.placed, 0)
         FROM issue i JOIN jira_issue j ON j.issue_id = i.id LEFT JOIN jira_dirty d ON d.issue_id = i.id WHERE i.project_id = ?1",
        [project_id],
        |row| Ok(Placed { id: row.get(0)?, remote_key: row.get(1)?, on_board: row.get(2)?, known: row.get(3)?, sending: row.get(4)? }),
    )
}
