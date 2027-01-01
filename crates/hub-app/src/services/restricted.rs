//! Confidential project tasks are isolated at creation. Never copy their content to the
//! regular issue tables, history, outbox, search index or event stream.
use crate::access::{project_access_by_id, user_sees_project};
use crate::db::query_all;
use crate::{ApiError, ApiResult, AuthUser, Tx};
use hub_core::{Id, StatusCategory};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

fn check(user: &AuthUser) -> ApiResult<()> {
    if user.via_token || !user.through.is_empty() || user.runner.is_some() {
        return Err(ApiError::forbidden("Restricted tasks require a browser session"));
    }
    Ok(())
}

pub fn list(db: &Connection, user: &AuthUser, project: Id) -> ApiResult<Vec<Value>> {
    check(user)?;
    project_access_by_id(db, user, project)?;
    query_all(
        db,
        "SELECT id,summary,description,state,owner_id,updated_at,
        (SELECT json_group_array(user_id) FROM restricted_reader WHERE issue_id=i.id)
        FROM restricted_issue i WHERE project_id=?1 AND (owner_id=?2 OR EXISTS
        (SELECT 1 FROM restricted_reader WHERE issue_id=i.id AND user_id=?2)) ORDER BY updated_at DESC,id DESC",
        (project, user.id),
        |r| {
            let owner = r.get::<_, Id>(4)?;
            let readers = if owner == user.id {
                serde_json::from_str::<Vec<Id>>(&r.get::<_, String>(6)?).map_err(|_| rusqlite::Error::InvalidQuery)?
            } else {
                vec![]
            };
            Ok(json!({"id":r.get::<_,Id>(0)?,"summary":r.get::<_,String>(1)?,"description":r.get::<_,String>(2)?,
                "state":r.get::<_,String>(3)?,"ownerId":owner,"updatedAt":r.get::<_,String>(5)?,"readers":readers}))
        },
    )
}

#[derive(Deserialize)]
pub struct Task {
    id: Option<Id>,
    summary: String,
    description: String,
    state: StatusCategory,
    readers: Vec<Id>,
}

pub fn save(tx: &Tx, user: &AuthUser, project: Id, task: Task) -> ApiResult<Id> {
    check(user)?;
    project_access_by_id(tx, user, project)?.require_edit()?;
    let title = task.summary.trim();
    if title.is_empty() || title.len() > 500 || task.description.len() > 50000 || task.readers.len() > 100 {
        return Err(ApiError::bad_request("Check the restricted task and its readers"));
    }
    let id = if let Some(id) = task.id {
        if tx.execute(
            "UPDATE restricted_issue SET summary=?1,description=?2,state=?3,updated_at=?4 WHERE id=?5 AND project_id=?6 AND owner_id=?7",
            (title, &task.description, task.state.as_str(), &tx.now, id, project, user.id),
        )? == 0
        {
            return Err(ApiError::not_found("Issue"));
        }
        tx.execute("DELETE FROM restricted_reader WHERE issue_id=?1", [id])?;
        id
    } else {
        tx.execute(
            "INSERT INTO restricted_issue(project_id,owner_id,summary,description,state,updated_at) VALUES (?1,?2,?3,?4,?5,?6)",
            (project, user.id, title, task.description, task.state.as_str(), &tx.now),
        )?;
        tx.last_insert_rowid()
    };
    for reader in task.readers {
        if !user_sees_project(tx, reader, project)? {
            return Err(ApiError::bad_request("Check the restricted task and its readers"));
        }
        tx.execute("INSERT OR IGNORE INTO restricted_reader(issue_id,user_id) VALUES (?1,?2)", (id, reader))?;
    }
    Ok(id)
}

pub fn remove(tx: &Tx, user: &AuthUser, project: Id, id: Id) -> ApiResult<()> {
    check(user)?;
    project_access_by_id(tx, user, project)?.require_edit()?;
    if tx.execute("DELETE FROM restricted_issue WHERE id=?1 AND owner_id=?2 AND project_id=?3", (id, user.id, project))? == 0 {
        return Err(ApiError::not_found("Issue"));
    }
    Ok(())
}
