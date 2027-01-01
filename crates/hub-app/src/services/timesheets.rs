//! Approval periods cover every entry by one person in one project, Monday to Sunday UTC.
//! Display time zones and search filters never narrow what is submitted.
use chrono::{DateTime, Datelike, Days, NaiveDate, Utc, Weekday};
use hub_core::Id;
use rusqlite::{params_from_iter, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::access::{project_access_by_id, visible_projects};
use crate::db::{query_all, query_one};
use crate::{ApiError, ApiResult, AuthUser, Tx};

fn invalid() -> ApiError {
    ApiError::bad_request("Choose a valid work date or a timestamp with a time zone")
}

pub fn day(start: &str) -> ApiResult<NaiveDate> {
    let date = if start.len() == 10 {
        start.parse::<NaiveDate>().map_err(|_| invalid())?
    } else {
        let stamp = DateTime::parse_from_rfc3339(start).map_err(|_| invalid())?;
        if stamp.timestamp_subsec_nanos() >= 1_000_000_000 {
            return Err(invalid());
        }
        stamp.with_timezone(&Utc).date_naive()
    };
    if !(1..=9999).contains(&date.year()) {
        return Err(invalid());
    }
    Ok(date)
}

fn monday(value: &str) -> ApiResult<NaiveDate> {
    let date = day(value)?;
    if value.len() != 10 || date.weekday() != Weekday::Mon {
        return Err(ApiError::bad_request("The timesheet week must start on Monday"));
    }
    Ok(date)
}

pub fn ensure_open(db: &Connection, project: Id, owner: Option<Id>, start: &str) -> ApiResult<()> {
    let date = day(start)?;
    let week = date.checked_sub_days(Days::new(date.weekday().num_days_from_monday() as u64)).ok_or_else(invalid)?;
    let closed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM time_period WHERE project_id=?1 AND user_id=?2 AND week=?3 AND state IN ('submitted','approved','locked'))",
        (project, owner, week.to_string()),
        |r| r.get(0),
    )?;
    if closed {
        return Err(ApiError::conflict("This timesheet is awaiting approval, approved or locked"));
    }
    Ok(())
}

// Imports can also replace or remove an entry. Check both the old and new week.
pub fn ensure_change(db: &Connection, id: Id, new_start: Option<&str>) -> ApiResult<()> {
    let row = query_one(db, "SELECT i.project_id,w.user_id,w.started_at FROM worklog w JOIN issue i ON i.id=w.issue_id WHERE w.id=?1", [id], |r| {
        Ok((r.get::<_, Id>(0)?, r.get::<_, Option<Id>>(1)?, r.get::<_, String>(2)?))
    })?;
    if let Some((project, owner, old)) = row {
        // Old malformed dates predate validation and must remain correctable.
        if day(&old).is_ok() {
            ensure_open(db, project, owner, &old)?;
        }
        if let Some(start) = new_start {
            ensure_open(db, project, owner, start)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct Scope {
    week: String,
    #[serde(default)]
    mine: bool,
}

pub fn list(db: &Connection, user: &AuthUser, scope: Scope) -> ApiResult<Value> {
    let week = monday(&scope.week)?;
    let (visible, mut params) = visible_projects(user, "p.id");
    if scope.mine {
        params.push(user.id.into());
    }
    let mine = if scope.mine { " AND w.user_id=?" } else { "" };
    let mut bounds = params.clone();
    // Two days on either side cover local calendars. UTC dates in the query
    // are indexed by the original timestamp, including date-only records.
    bounds.push((week - Days::new(2)).to_string().into());
    bounds.push((week + Days::new(9)).to_string().into());
    let logs = query_all(
        db,
        &format!(
            "SELECT w.id,w.issue_id,w.user_id,w.minutes,w.started_at,w.note,w.billable_minutes,p.id,p.key,i.key,i.summary
        FROM worklog w JOIN issue i ON w.issue_id=i.id JOIN project p ON p.id=i.project_id
        WHERE {visible}{mine} AND w.started_at>=? AND w.started_at<? ORDER BY w.started_at,w.id"
        ),
        params_from_iter(bounds),
        |r| {
            Ok(json!({
                "id":r.get::<_,Id>(0)?, "issueId":r.get::<_,Id>(1)?, "userId":r.get::<_,Option<Id>>(2)?,
                "minutes":r.get::<_,i64>(3)?, "startedAt":r.get::<_,String>(4)?, "note":r.get::<_,String>(5)?,
                "billableMinutes":r.get::<_,i64>(6)?, "projectId":r.get::<_,Id>(7)?, "projectKey":r.get::<_,String>(8)?,
                "key":r.get::<_,String>(9)?, "summary":r.get::<_,String>(10)?
            }))
        },
    )?;
    params.push(scope.week.into());
    let periods = query_all(
        db,
        &format!(
            "SELECT p.id,w.user_id,w.state FROM time_period w JOIN project p ON p.id=w.project_id
        WHERE {visible}{mine} AND w.week=?"
        ),
        params_from_iter(params),
        |r| {
            Ok(json!({
                "projectId":r.get::<_,Id>(0)?, "userId":r.get::<_,Id>(1)?, "state":r.get::<_,String>(2)?
            }))
        },
    )?;
    Ok(json!({"logs":logs,"periods":periods}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    week: String,
    project_id: Id,
    user_id: Id,
    action: String,
}

pub fn review(tx: &Tx, user: &AuthUser, input: Review) -> ApiResult<()> {
    let Review { week, project_id, user_id, action } = input;
    let start = monday(&week)?;
    let project = project_access_by_id(tx, user, project_id)?;
    project.require_edit()?;
    if matches!(action.as_str(), "submit" | "withdraw") {
        if user.id != user_id {
            return Err(ApiError::forbidden("You can submit or withdraw only your own time"));
        }
    } else {
        project.require_admin()?;
        if user.id == user_id {
            return Err(ApiError::forbidden("Another project administrator must review your time"));
        }
    }
    let old = query_one(tx, "SELECT state FROM time_period WHERE project_id=?1 AND user_id=?2 AND week=?3", (project_id, user_id, &week), |r| {
        r.get::<_, String>(0)
    })?;
    let state = match (action.as_str(), old.as_deref()) {
        ("submit", None | Some("rejected")) => {
            let exists:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM worklog w JOIN issue i ON i.id=w.issue_id WHERE i.project_id=?1 AND w.user_id=?2 AND date(w.started_at)>=?3 AND date(w.started_at)<?4)",
                (project_id,user_id,&week,(start+Days::new(7)).to_string()),|r|r.get(0))?;
            if !exists {
                return Err(ApiError::bad_request("There is no time to submit for this week"));
            }
            "submitted"
        }
        ("withdraw", Some("submitted")) | ("reopen", Some("locked" | "approved")) => "open",
        ("approve", Some("submitted")) => "approved",
        ("reject", Some("submitted")) => "rejected",
        ("lock", Some("approved")) => "locked",
        _ => return Err(ApiError::conflict("This timesheet cannot make that change")),
    };
    if state == "open" {
        tx.execute("DELETE FROM time_period WHERE project_id=?1 AND user_id=?2 AND week=?3", (project_id, user_id, &week))?;
    } else {
        tx.execute(
            "INSERT INTO time_period(project_id,user_id,week,state,changed_at,changed_by) VALUES (?1,?2,?3,?4,?5,?6)
            ON CONFLICT(project_id,user_id,week) DO UPDATE SET state=excluded.state,changed_at=excluded.changed_at,changed_by=excluded.changed_by",
            (project_id, user_id, &week, state, &tx.now, user.id),
        )?;
    }
    tx.emit("timesheet.updated", Some(project_id), None, json!({"userId":user_id,"week":week,"state":state,"action":action}))
}
