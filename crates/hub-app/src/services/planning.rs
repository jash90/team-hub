//! Extra planning data is read for an explicit, bounded set of visible search results.
use chrono::{DateTime, NaiveDate, Utc};
use hub_core::{Id, LinkType};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{issues, notifications, org_deletion::WORKING_ORGS};
use crate::access::{project_access_by_id, user_sees_project};
use crate::db::query_all;
use crate::{Actor, ApiError, ApiResult, App, AuthUser, Tx};

fn invalid() -> ApiError {
    ApiError::bad_request("Check the planning fields and dates")
}

fn label(value: &str, max: usize) -> ApiResult<&str> {
    let value = value.trim();
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(value)
}

fn future(tx: &Tx, value: &str) -> ApiResult<String> {
    let date = value.parse::<DateTime<Utc>>().map_err(|_| invalid())?;
    if date <= tx.now.parse::<DateTime<Utc>>().map_err(|_| invalid())? {
        return Err(invalid());
    }
    Ok(date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Decision {
    Accept,
    Decline,
    Duplicate { target: String },
    Snooze { until: String },
    Reopen,
    Request { customer: String, source: String },
    RemoveRequest { id: Id },
    Pause,
    Resume,
}

pub fn decide(tx: &Tx, user: &AuthUser, key: &str, input: Decision) -> ApiResult<()> {
    let (id, access) = issues::issue_access(tx, user, key)?;
    access.require_edit()?;
    let mut resume = None;
    let decision = match input {
        Decision::Accept => Some("accepted"),
        Decision::Decline => Some("declined"),
        Decision::Reopen => Some("open"),
        Decision::Snooze { until } => {
            resume = Some(future(tx, &until)?);
            Some("snoozed")
        }
        Decision::Duplicate { target } => {
            issues::add_link(tx, user, id, LinkType::Duplicates, &target)?;
            Some("duplicate")
        }
        Decision::Request { customer, source } => {
            tx.execute(
                "INSERT INTO customer_request(issue_id,customer,source,created_at) VALUES (?1,?2,?3,?4) ON CONFLICT DO NOTHING",
                (id, label(&customer, 120)?, label(&source, 1024)?, &tx.now),
            )?;
            None
        }
        Decision::RemoveRequest { id: request } => {
            tx.execute("DELETE FROM customer_request WHERE issue_id=?1 AND id=?2", (id, request))?;
            None
        }
        Decision::Pause => {
            tx.execute("INSERT INTO response_pause(issue_id,started_at) VALUES (?1,?2) ON CONFLICT DO NOTHING", (id, &tx.now))?;
            None
        }
        Decision::Resume => {
            tx.execute("UPDATE response_pause SET ended_at=?2 WHERE issue_id=?1 AND ended_at IS NULL", (id, &tx.now))?;
            None
        }
    };
    if let Some(state) = decision {
        tx.execute(
            "INSERT INTO issue_triage(issue_id,decision,resume_at,decided_at,decided_by) VALUES (?1,?2,?3,?4,?5)
            ON CONFLICT(issue_id) DO UPDATE SET decision=?2,resume_at=?3,decided_at=?4,decided_by=?5",
            (id, state, resume, &tx.now, user.id),
        )?;
    }
    tx.emit("planning.updated", Some(access.id), Some(id), json!({"key": key, "decision":decision}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Calendar {
    capacity_minutes: Option<i64>,
    response_minutes: Option<i64>,
    opens: i64,
    closes: i64,
    holidays: Vec<String>,
}

pub fn set_calendar(tx: &Tx, user: &AuthUser, project: Id, plan: Calendar) -> ApiResult<()> {
    project_access_by_id(tx, user, project)?.require_admin()?;
    if !(0..24).contains(&plan.opens)
        || !(plan.opens + 1..=24).contains(&plan.closes)
        || plan.holidays.len() > 366
        || plan.holidays.iter().any(|d| d.len() != 10 || d.parse::<NaiveDate>().is_err())
        || [plan.capacity_minutes, plan.response_minutes].into_iter().flatten().any(|n| !(1..=10_000_000).contains(&n))
    {
        return Err(invalid());
    }
    tx.execute(
        "INSERT INTO project_plan(project_id,capacity_minutes,response_minutes,opens,closes,holidays)
        VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(project_id) DO UPDATE SET capacity_minutes=?2,response_minutes=?3,opens=?4,closes=?5,holidays=?6",
        (project, plan.capacity_minutes, plan.response_minutes, plan.opens, plan.closes, json!(plan.holidays).to_string()),
    )?;
    tx.emit("planning.updated", Some(project), None, json!({}))
}

pub fn details(db: &Connection, user: &AuthUser, keys: &[String]) -> ApiResult<Value> {
    if keys.len() > 500 {
        return Err(invalid());
    }
    let mut rows = Vec::new();
    let mut projects = std::collections::BTreeSet::new();
    for key in keys {
        let (id, access) = issues::issue_access(db, user, key)?;
        projects.insert(access.id);
        let mut row = db.query_row(
            "SELECT i.estimate_minutes,t.decision,t.resume_at,
            (SELECT min(c.created_at) FROM comment c WHERE c.issue_id=i.id AND c.author_id IS NOT NULL AND c.author_id IS NOT i.reporter_id)
            FROM issue i LEFT JOIN issue_triage t ON t.issue_id=i.id WHERE i.id=?1",
            [id],
            |r| {
                Ok(json!({
                    "id":id,"key":key,"estimate":r.get::<_,Option<i64>>(0)?,"decision":r.get::<_,Option<String>>(1)?,
                    "resume":r.get::<_,Option<String>>(2)?,"response":r.get::<_,Option<String>>(3)?
                }))
            },
        )?;
        row["requests"] = json!(query_all(db, "SELECT id,customer,source FROM customer_request WHERE issue_id=?1 ORDER BY id", [id], |r| Ok(
            json!({"id":r.get::<_,Id>(0)?,"customer":r.get::<_,String>(1)?,"source":r.get::<_,String>(2)?})
        ))?);
        row["pauses"] = json!(query_all(db, "SELECT started_at,ended_at FROM response_pause WHERE issue_id=?1 ORDER BY id", [id], |r| Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?
        )))?);
        row["work"] = json!(query_all(db, "SELECT user_id,minutes,started_at FROM worklog WHERE issue_id=?1", [id], |r| {
            Ok(json!({"userId":r.get::<_,Option<Id>>(0)?, "minutes":r.get::<_,i64>(1)?, "startedAt":r.get::<_,String>(2)?}))
        })?);
        row["blocks"] = json!(query_all(db, "SELECT target_id FROM issue_link WHERE source_id=?1 AND type='blocks'", [id], |r| r.get::<_, Id>(0))?);
        rows.push(row);
    }
    // Never expose linked issue identifiers outside the caller's authorized selection.
    let ids: std::collections::HashSet<Id> = rows.iter().filter_map(|r| r["id"].as_i64()).collect();
    for row in &mut rows {
        if let Some(items) = row["blocks"].as_array_mut() {
            items.retain(|v| v.as_i64().is_some_and(|id| ids.contains(&id)));
        }
    }
    let mut plans = Vec::new();
    for project in projects {
        plans.extend(query_all(db,"SELECT capacity_minutes,response_minutes,opens,closes,holidays FROM project_plan WHERE project_id=?1",[project],|r|Ok(json!({
            "projectId":project,"capacityMinutes":r.get::<_,Option<i64>>(0)?,"responseMinutes":r.get::<_,Option<i64>>(1)?,
            "opens":r.get::<_,i64>(2)?,"closes":r.get::<_,i64>(3)?,"holidays":serde_json::from_str::<Vec<String>>(&r.get::<_,String>(4)?).unwrap_or_default()
        })))?);
    }
    Ok(json!({"rows":rows,"plans":plans}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    name: String,
    health: String,
    projects: Vec<Id>,
    summary: String,
    next_at: String,
}

pub fn publish(tx: &Tx, user: &AuthUser, update: Update) -> ApiResult<()> {
    if update.projects.is_empty() || update.projects.len() > 100 || !matches!(update.health.as_str(), "green" | "amber" | "red") {
        return Err(invalid());
    }
    for id in &update.projects {
        project_access_by_id(tx, user, *id)?.require_edit()?;
    }
    let next = future(tx, &update.next_at)?;
    let name = label(&update.name, 120)?;
    tx.execute("UPDATE initiative_update SET reminded=1 WHERE org_id=?1 AND owner_id=?2 AND name=?3 AND reminded=0", (user.org, user.id, name))?;
    tx.execute(
        "INSERT INTO initiative_update(org_id,owner_id,name,projects,health,summary,created_at,next_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        (user.org, user.id, name, json!(update.projects).to_string(), update.health, label(&update.summary, 2000)?, &tx.now, next),
    )?;
    Ok(())
}

pub fn updates(db: &Connection, user: &AuthUser) -> ApiResult<Vec<Value>> {
    let mut visible = Vec::new();
    for (projects, item) in query_all(
        db,
        "SELECT projects,name,health,owner_id,summary,created_at,next_at,id FROM initiative_update WHERE org_id=?1 ORDER BY id DESC",
        [user.org],
        |r| {
            let projects = serde_json::from_str::<Vec<Id>>(&r.get::<_, String>(0)?).unwrap_or_default();
            let item = json!({"projects":projects,"name":r.get::<_,String>(1)?,"health":r.get::<_,String>(2)?,"ownerId":r.get::<_,Option<Id>>(3)?,
          "summary":r.get::<_,String>(4)?,"createdAt":r.get::<_,String>(5)?,"nextAt":r.get::<_,String>(6)?,"id":r.get::<_,Id>(7)?});
            Ok((projects, item))
        },
    )? {
        if !projects.is_empty() && projects.iter().all(|id| project_access_by_id(db, user, *id).is_ok()) {
            visible.push(item);
        }
    }
    Ok(visible)
}

pub fn remind(app: &App, now: DateTime<Utc>) -> ApiResult<()> {
    let now = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let sql = format!("SELECT id FROM initiative_update WHERE reminded=0 AND next_at<=?1 AND org_id IN {WORKING_ORGS} ORDER BY next_at LIMIT 100");
    let due = app.read(|db| query_all(db, &sql, [&now], |r| r.get::<_, Id>(0)))?;
    for id in due {
        app.write(Actor::system("Schedule"), |tx| {
            if tx.execute(&format!("UPDATE initiative_update SET reminded=1 WHERE id=?1 AND reminded=0 AND org_id IN {WORKING_ORGS}"), [id])? == 0 {
                return Ok(());
            }
            let (org, owner, projects) = tx.query_row("SELECT org_id,owner_id,projects FROM initiative_update WHERE id=?1", [id], |r| {
                Ok((r.get::<_, Id>(0)?, r.get::<_, Option<Id>>(1)?, r.get::<_, String>(2)?))
            })?;
            let Some(owner) = owner else { return Ok(()) };
            let ids = serde_json::from_str::<Vec<Id>>(&projects).unwrap_or_default();
            if !ids.is_empty() && ids.iter().all(|id| user_sees_project(tx, owner, *id).unwrap_or(false)) {
                notifications::notify_in_org(tx, owner, org, "initiative", "An initiative update is due")?;
            }
            Ok(())
        })?;
    }
    Ok(())
}
