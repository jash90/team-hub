//! What is on the board of a team-managed kanban project and what waits in its backlog. Jira says
//! so for a board as a whole and for no issue on its own, so all of it is read. What nobody moved
//! here since goes where it is there.

use std::collections::HashSet;

use chrono::{Duration, SecondsFormat, Utc};
use hub_app::db::{query_all, query_one};
use hub_app::{Actor, ApiError, ApiResult, App, Tx};
use hub_core::{BoardMode, Id};
use rusqlite::Connection;
use serde_json::json;

use crate::client::{Client, NOT_ANSWERED};
use crate::import::LABEL;
use crate::write_back;

/// For how long Jira's listings may not know of a move it took.
const LAG_MINUTES: i64 = 2;

/// What a board may show: finished work leaves it after two weeks.
const SHOWN: &str = "(statusCategory != Done OR resolved >= -15d OR statusCategoryChangedDate >= -15d)";

/// An issue as it is here: whether it is on the board, what Jira last said of that or was told, when
/// it was told, and whether a move is still to be sent.
#[derive(PartialEq, Eq, Hash)]
struct Placed {
    id: Id,
    remote_key: String,
    on_board: bool,
    known: Option<bool>,
    told: Option<String>,
    sending: bool,
}

/// Puts the issues where they are in Jira. The first time, the project's board is split here as well.
pub fn pull(app: &App, client: &Client, project_id: Id, remote_key: &str) -> ApiResult<()> {
    let settled = (Utc::now() - Duration::minutes(LAG_MINUTES)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let (mode, kept, before): (String, Option<String>, HashSet<Placed>) = app.read(|connection| {
        let (mode, kept) = connection.query_row(
            "SELECT p.board_mode, j.remote_board FROM project p JOIN jira_project j ON j.project_id = p.id WHERE p.id = ?1",
            [project_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        Ok((mode, kept, placed(connection, project_id)?.into_iter().collect()))
    })?;

    if BoardMode::parse(&mode) != Some(BoardMode::Kanban) {
        return Ok(());
    }

    // The type of a team-managed board says nothing; the backlog of any other is a matter of statuses.
    let boards = match client.boards(remote_key) {
        Ok(boards) => boards,
        // A Jira without the agile API has no board to split. One split already is meant to be read.
        Err(_) if kept.is_none() => Vec::new(),
        Err(error) => return Err(error),
    };
    let board = match boards.as_slice() {
        // Lost from sight, or deleted: what is known of the split board is kept until somebody looks.
        [] if kept.is_some() => return Err(ApiError::upstream("Jira lists no board for the project")),
        [] => None,
        [only] => Some(only),
        // Others may be made from filters, which are never team-managed; the one that is split already stays so.
        many => many.iter().find(|board| Some(&board.id) == kept.as_ref()).or_else(|| {
            match many.iter().filter(|board| board.simple).collect::<Vec<_>>()[..] {
                [simple] => Some(simple),
                _ => None,
            }
        }),
    };
    let Some(board) = board.filter(|board| board.simple) else {
        return app.write(Actor::system(LABEL), |tx| join(tx, project_id));
    };

    let is_on = client.board_features(&board.id)?;

    if !is_on("jsw.agility.backlog")? || is_on("jsw.agility.sprints")? {
        return app.write(Actor::system(LABEL), |tx| join(tx, project_id));
    }

    // Jira leaves what is in the last column out of the backlog wherever it is: that says nothing.
    let silent = client
        .columns(&board.id)?
        .into_iter()
        .rfind(|statuses| !statuses.is_empty())
        .ok_or_else(|| ApiError::upstream("Jira did not send the columns of the board"))?;
    let question = format!("project = \"{remote_key}\" AND {SHOWN} AND status NOT IN ({}) ORDER BY Rank ASC", silent.join(", "));
    let listed: HashSet<String> = client.keys(&question)?.into_iter().collect();
    let waiting = client.board_backlog(&board.id, SHOWN)?;
    // What came to the last column, or left the search, in between is in one answer and not in the other.
    let still: HashSet<String> = client.keys(&question)?.into_iter().collect();
    // Jira leaves the last column out of the backlog wherever it is. What came to it while the
    // backlog was read is in this answer, so its being left out is not taken for a move.
    let ending: HashSet<String> = client
        .keys(&format!("project = \"{remote_key}\" AND {SHOWN} AND status IN ({}) ORDER BY Rank ASC", silent.join(", ")))?
        .into_iter()
        .collect();

    app.write(Actor::system(LABEL), |tx| {
        // The organization was suspended, or asked to be deleted, while Jira was asked.
        write_back::refuse_if_frozen(tx, project_id)?;

        // Switched off while Jira was asked.
        if !write_back::is_on(tx, project_id)? {
            return Ok(());
        }

        let first =
            tx.execute("UPDATE jira_project SET remote_board = ?2 WHERE project_id = ?1 AND remote_board IS NULL", (project_id, &board.id))? > 0;

        if !first {
            tx.execute("UPDATE jira_project SET remote_board = ?2 WHERE project_id = ?1", (project_id, &board.id))?;
        }

        // Jira's board says whether there is a backlog; switched off here, nothing would be sent.
        let switched = tx.execute("UPDATE project SET kanban_backlog = 1 WHERE id = ?1 AND kanban_backlog = 0", [project_id])? > 0;

        let mut moved = false;

        for issue in placed(tx, project_id)? {
            // Moved here while Jira was asked, or not sent yet.
            if issue.sending || !before.contains(&issue) {
                continue;
            }

            // Of the last column Jira says nothing. Most of it came across the board, so at the first split
            // it goes there, unless the backlog has just listed it; afterwards it stays where it is.
            if ending.contains(&issue.remote_key) {
                if first && !waiting.contains(&issue.remote_key) {
                    moved |= tx.execute("UPDATE issue SET on_board = 1 WHERE id = ?1 AND on_board = 0", [issue.id])? > 0;
                }

                continue;
            }

            // Nothing said of it, or not in the search's index yet.
            if !listed.contains(&issue.remote_key) || !still.contains(&issue.remote_key) {
                continue;
            }

            let there = !waiting.contains(&issue.remote_key);

            if issue.on_board == there && issue.known == Some(there) && issue.told.is_none() {
                continue;
            }

            // Moved here and just sent: the listing may not know yet.
            if issue.on_board != there && issue.told.as_ref().is_some_and(|told| *told > settled) {
                continue;
            }

            tx.execute("UPDATE jira_issue SET on_board = ?2, placed_at = NULL WHERE issue_id = ?1", (issue.id, there))?;

            moved |= tx.execute("UPDATE issue SET on_board = ?2 WHERE id = ?1 AND on_board != ?2", (issue.id, there))? > 0;

            // A move that was refused has been made all the same, or by somebody there.
            if tx.execute("UPDATE jira_issue SET refused = NULL WHERE issue_id = ?1 AND refused = ?2", (issue.id, there))? > 0 {
                write_back::clear_problem(tx, project_id, Some(issue.id), "board")?;
            }
        }

        announce(tx, project_id, first || switched, moved)
    })
}

/// Jira's board is not split: neither is the one here, where moves would go nowhere.
fn join(tx: &Tx, project_id: Id) -> ApiResult<()> {
    // As when it is split: Jira was asked first.
    write_back::refuse_if_frozen(tx, project_id)?;

    if !write_back::is_on(tx, project_id)? {
        return Ok(());
    }

    let joined = tx.execute("UPDATE jira_project SET remote_board = NULL WHERE project_id = ?1 AND remote_board IS NOT NULL", [project_id])? > 0;

    if joined {
        forget(tx, project_id)?;
    }

    let switched = tx.execute("UPDATE project SET kanban_backlog = 0 WHERE id = ?1 AND kanban_backlog = 1", [project_id])? > 0;

    if !joined && !switched {
        return Ok(());
    }

    announce(tx, project_id, true, false)
}

/// Nothing is known any more of where Jira has the issues.
pub fn forget(tx: &Tx, project_id: Id) -> ApiResult<()> {
    tx.execute(
        "UPDATE jira_issue SET on_board = NULL, placed_at = NULL, refused = NULL WHERE issue_id IN (SELECT id FROM issue WHERE project_id = ?1)",
        [project_id],
    )?;
    tx.execute("DELETE FROM jira_problem WHERE project_id = ?1 AND issue_id IS NOT NULL AND subject = 'board'", [project_id])?;

    Ok(())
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

/// A move to send: on which of Jira's boards, whether the issue is on it here, what is known of it
/// there, and the mark it is sent for.
pub struct Move {
    pub board: String,
    pub on_board: bool,
    known: Option<bool>,
    serial: i64,
}

impl Move {
    /// Moved there and back, it is where Jira has it. Told once more, Jira might do more than nothing.
    pub fn is_needed(&self) -> bool {
        self.known != Some(self.on_board)
    }
}

/// The move of an issue there is to send; none where Jira's board is not split, or not known to be.
pub fn to_send(connection: &Connection, project_id: Id, issue_id: Id) -> ApiResult<Option<Move>> {
    query_one(
        connection,
        "SELECT p.remote_board, i.on_board, j.on_board, d.serial FROM jira_project p
         JOIN issue i ON i.id = ?2 JOIN jira_issue j ON j.issue_id = i.id JOIN jira_dirty d ON d.issue_id = i.id
         WHERE p.project_id = ?1 AND p.remote_board IS NOT NULL",
        (project_id, issue_id),
        |row| Ok(Move { board: row.get(0)?, on_board: row.get(1)?, known: row.get(2)?, serial: row.get(3)? }),
    )
}

/// Jira has the issue where it was sent. Its listings may go on saying otherwise for a while.
pub fn sent(tx: &Tx, issue_id: Id, sent: &Move) -> ApiResult<()> {
    tx.execute("UPDATE jira_issue SET on_board = ?2, placed_at = ?3 WHERE issue_id = ?1", (issue_id, sent.on_board, &tx.now))?;

    done(tx, issue_id, sent)
}

/// There is nothing left to send of the move, unless the issue was moved again meanwhile.
pub fn done(tx: &Tx, issue_id: Id, sent: &Move) -> ApiResult<()> {
    tx.execute("UPDATE jira_issue SET refused = NULL WHERE issue_id = ?1", [issue_id])?;
    tx.execute(
        "UPDATE jira_dirty SET placed = 0 WHERE issue_id = ?1 AND (SELECT on_board FROM issue WHERE id = ?1) = ?2",
        (issue_id, sent.on_board),
    )?;

    Ok(())
}

/// What Jira would not move goes back to where it is there. What was changed meanwhile may have been
/// moved again: that is sent first. Where the answer is lost, it may have been moved all the same.
pub fn take_back(tx: &Tx, project_id: Id, issue_id: Id, refused: &Move, error: &ApiError) -> ApiResult<()> {
    let is_lost = error.code == NOT_ANSWERED;

    // The word about it moves the issue where this move was to take it.
    tx.execute("UPDATE jira_issue SET refused = ?2 WHERE issue_id = ?1", (issue_id, refused.on_board))?;

    // It may have arrived all the same.
    if is_lost {
        tx.execute("UPDATE jira_issue SET on_board = NULL WHERE issue_id = ?1", [issue_id])?;
    }

    if tx.execute("UPDATE jira_dirty SET placed = 0 WHERE issue_id = ?1 AND serial = ?2", (issue_id, refused.serial))? == 0 {
        return Ok(());
    }

    let there = refused.known.unwrap_or(refused.on_board == is_lost);
    let changed = tx.execute("UPDATE issue SET on_board = ?2 WHERE id = ?1 AND on_board != ?2", (issue_id, there))?;

    announce(tx, project_id, false, changed > 0)
}

/// Moves an issue once more to where Jira would not move it.
pub fn try_again(tx: &Tx, issue_id: Id) -> ApiResult<()> {
    let refused: Option<(Id, String, bool)> = query_one(
        tx,
        "SELECT i.project_id, i.key, j.refused FROM issue i JOIN jira_issue j ON j.issue_id = i.id WHERE i.id = ?1 AND j.refused IS NOT NULL",
        [issue_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let Some((project_id, key, on_board)) = refused else { return Ok(()) };

    tx.execute("UPDATE issue SET on_board = ?2 WHERE id = ?1", (issue_id, on_board))?;
    write_back::mark_placed(tx, issue_id)?;
    tx.emit("issue.placed", Some(project_id), Some(issue_id), json!({ "key": key, "onBoard": on_board }))
}

fn placed(connection: &Connection, project_id: Id) -> ApiResult<Vec<Placed>> {
    query_all(
        connection,
        "SELECT i.id, j.remote_key, i.on_board, j.on_board, j.placed_at, coalesce(d.placed, 0)
         FROM issue i JOIN jira_issue j ON j.issue_id = i.id LEFT JOIN jira_dirty d ON d.issue_id = i.id WHERE i.project_id = ?1",
        [project_id],
        |row| {
            Ok(Placed {
                id: row.get(0)?,
                remote_key: row.get(1)?,
                on_board: row.get(2)?,
                known: row.get(3)?,
                told: row.get(4)?,
                sending: row.get(5)?,
            })
        },
    )
}
