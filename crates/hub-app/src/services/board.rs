use chrono::{Duration, SecondsFormat, Utc};
use hub_core::{Backlog, Board, BoardColumn, BoardMode, Id, IssueRow, SprintIssues, SprintState};
use rayon::prelude::*;
use rusqlite::types::Value;

use crate::access;
use crate::app::App;
use crate::auth::AuthUser;
use crate::error::ApiResult;
use crate::services::issues::load_rows;
use crate::services::projects::load_statuses;
use crate::services::sprints::{active_sprint, load_sprints, sprint_of};

/// Finished work leaves a kanban board after this many days, or sooner when its version is released.
const KANBAN_DONE_DAYS: i64 = 14;
const NOT_EPIC: &str = "i.type_id IN (SELECT id FROM issue_type WHERE level != 'epic')";
const PLANNABLE: &str = "i.type_id IN (SELECT id FROM issue_type WHERE level = 'standard')";

/// Put on the board of a kanban project with a backlog. A subtask is where its parent is, and on the
/// board where no parent of it can be moved.
const PLACED: &str = "(CASE WHEN i.type_id NOT IN (SELECT id FROM issue_type WHERE level = 'subtask') THEN i.on_board
    WHEN par.type_id IN (SELECT id FROM issue_type WHERE level = 'standard') THEN par.on_board ELSE 1 END) = 1";
const IN_COLUMN: &str = "i.status_id IN (SELECT id FROM status WHERE on_board = 1)";
/// Not yet shipped: a finished issue leaves a kanban board once its version is released. A subtask
/// without a version of its own goes with its parent's.
const NOT_SHIPPED: &str = "NOT (i.status_id IN (SELECT id FROM status WHERE category = 'done')
    AND coalesce(i.version_id, par.version_id, 0) IN (SELECT id FROM version WHERE released = 1))";

/// How a project's board works, and whether a kanban one has a backlog of its own.
fn board_mode(app: &App, project_id: Id) -> ApiResult<(BoardMode, bool)> {
    app.read(|connection| {
        let (mode, backlog): (String, bool) =
            connection
                .query_row("SELECT board_mode, kanban_backlog FROM project WHERE id = ?1", [project_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

        Ok((BoardMode::parse(&mode).unwrap_or(BoardMode::Scrum), backlog))
    })
}

fn kanban_cutoff() -> Value {
    Value::Text((Utc::now() - Duration::days(KANBAN_DONE_DAYS)).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// The board of a project: the running sprint (or the one asked for) in scrum mode, all
/// current work in kanban mode, or what of it was put on the board.
pub fn board(app: &App, user: &AuthUser, project_key: &str, sprint_id: Option<Id>) -> ApiResult<Board> {
    let access = app.read(|connection| access::project_access(connection, user, project_key))?;
    let (mode, with_backlog) = board_mode(app, access.id)?;

    let (statuses, loaded) = rayon::join(
        || app.read(|connection| load_statuses(connection, access.id)),
        || {
            app.read(|connection| {
                if mode == BoardMode::Kanban {
                    let placed = if with_backlog { PLACED } else { "1" };
                    let tail = format!(
                        "WHERE i.project_id = ? AND {NOT_EPIC} AND {placed} AND {NOT_SHIPPED} AND (i.resolved_at IS NULL OR i.resolved_at >= ?) ORDER BY i.rank"
                    );

                    return Ok((None, load_rows(app, connection, &tail, vec![Value::Integer(access.id), kanban_cutoff()])?));
                }

                let sprint = match sprint_id {
                    Some(id) => sprint_of(connection, access.id, id)?,
                    None => active_sprint(connection, access.id)?,
                };
                let issues = match &sprint {
                    Some(sprint) => {
                        load_rows(app, connection, &format!("WHERE i.sprint_id = ? AND {NOT_EPIC} ORDER BY i.rank"), vec![Value::Integer(sprint.id)])?
                    }
                    None => Vec::new(),
                };

                Ok((sprint, issues))
            })
        },
    );
    let (sprint, issues) = loaded?;
    let columns = statuses?
        .into_iter()
        .filter(|status| status.on_board)
        .map(|status| {
            let issues: Vec<IssueRow> = issues.iter().filter(|issue| issue.status_id == status.id).cloned().collect();

            BoardColumn { status, issues }
        })
        .collect();

    Ok(Board { mode, sprint, columns })
}

/// What is planned and what is waiting: the open sprints with their issues, or what was put on
/// a kanban board, and the backlog.
pub fn backlog(app: &App, user: &AuthUser, project_key: &str) -> ApiResult<Backlog> {
    let access = app.read(|connection| access::project_access(connection, user, project_key))?;
    let (mode, with_backlog) = board_mode(app, access.id)?;

    if mode == BoardMode::Kanban {
        let waiting = if with_backlog { format!("NOT ({PLACED} AND {IN_COLUMN})") } else { format!("NOT {IN_COLUMN}") };
        let tail = format!(
            "WHERE i.project_id = ? AND {PLANNABLE} AND i.status_id IN (SELECT id FROM status WHERE category != 'done') AND {waiting} ORDER BY i.rank"
        );
        let on_board = format!(
            "WHERE i.project_id = ? AND {PLANNABLE} AND {PLACED} AND {IN_COLUMN} AND {NOT_SHIPPED} AND (i.resolved_at IS NULL OR i.resolved_at >= ?) ORDER BY i.rank"
        );

        return app.read(|connection| {
            Ok(Backlog {
                sprints: Vec::new(),
                board: match with_backlog {
                    true => Some(load_rows(app, connection, &on_board, vec![Value::Integer(access.id), kanban_cutoff()])?),
                    false => None,
                },
                backlog: load_rows(app, connection, &tail, vec![Value::Integer(access.id)])?,
            })
        });
    }

    let mut open: Vec<_> =
        app.read(|connection| load_sprints(connection, access.id))?.into_iter().filter(|sprint| sprint.state != SprintState::Closed).collect();
    open.sort_by_key(|sprint| (sprint.state != SprintState::Active, sprint.position, sprint.id));

    let (sprints, backlog) = rayon::join(
        || {
            open.into_par_iter()
                .map(|sprint| {
                    let tail = format!("WHERE i.sprint_id = ? AND {PLANNABLE} ORDER BY i.rank");
                    let issues = app.read(|connection| load_rows(app, connection, &tail, vec![Value::Integer(sprint.id)]))?;

                    Ok(SprintIssues { sprint, issues })
                })
                .collect::<ApiResult<Vec<_>>>()
        },
        || {
            let tail = format!(
                "WHERE i.project_id = ? AND i.sprint_id IS NULL AND {PLANNABLE}
                 AND i.status_id IN (SELECT id FROM status WHERE category != 'done') ORDER BY i.rank"
            );

            app.read(|connection| load_rows(app, connection, &tail, vec![Value::Integer(access.id)]))
        },
    );

    Ok(Backlog { sprints: sprints?, board: None, backlog: backlog? })
}
