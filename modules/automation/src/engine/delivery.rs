//! Persist the event snapshot in the rule transaction. Send it after commit, never under a DB lock.
use super::{acting, at_work, rules, Happened};
use crate::types::{AutomationAction, AutomationRule};
use hub_app::db::{query_all, query_one};
use hub_app::{ApiResult, App, Tx};
use hub_core::Id;
use serde_json::{json, Value};
use std::time::Duration;

pub(super) fn enqueue(tx: &Tx, rule: &AutomationRule, event: &Happened) -> ApiResult<()> {
    let run = tx.last_insert_rowid();
    let payload = tx.query_row("SELECT key,status_id,priority,lower(hex(randomblob(16))) FROM issue WHERE id=?1", [event.issue_id], |row| {
        Ok(json!({
            "issue":row.get::<_,String>(0)?, "statusId":row.get::<_,Id>(1)?, "priority":row.get::<_,i64>(2)?,
            "deliveryId":row.get::<_,String>(3)?, "eventId": event.id, "ruleId":rule.id
        }))
    })?;
    tx.execute("UPDATE automation_run SET delivery=?1,state='pending' WHERE id=?2", (payload.to_string(), run))?;
    Ok(())
}

pub(super) fn flush(app: &App, stop: &dyn Fn() -> bool) -> ApiResult<()> {
    let runs = app.read(|db| {
        query_all(db, "SELECT id FROM automation_run WHERE delivery IS NOT NULL AND lease_until<=unixepoch() ORDER BY id LIMIT 50", [], |r| {
            r.get::<_, Id>(0)
        })
    })?;
    for run in runs {
        if stop() {
            break;
        }
        let claimed = app.db.write(|tx| {
            if tx.execute(
                "UPDATE automation_run SET lease_until=unixepoch()+60 WHERE id=?1 AND delivery IS NOT NULL AND lease_until<=unixepoch()",
                [run],
            )? == 0
            {
                return Ok(None);
            }
            let target = query_one(
                tx,
                &format!(
                    "SELECT rule_id,delivery FROM automation_run WHERE id=?1 AND rule_id IN (SELECT id FROM automation_rule WHERE {})",
                    at_work()
                ),
                [run],
                |r| Ok((r.get::<_, Id>(0)?, r.get::<_, String>(1)?)),
            )?;
            if let Some((id, payload)) = target {
                let rule = rules::load(tx, id)?;
                if rule.actions.contains(&AutomationAction::Webhook) && acting(tx, &rule)?.is_some() {
                    // SQLite can reuse a deleted project's numeric id.
                    let prefix = tx.query_row(
                        "SELECT 'TEAM_HUB_WEBHOOK_' || org_id || '_' || id || '_' || hex(created_at) FROM project WHERE id=?1",
                        [rule.project_id],
                        |row| row.get::<_, String>(0),
                    )?;
                    return Ok(Some((prefix, payload)));
                }
            }
            tx.execute("UPDATE automation_run SET state='failed',message='Webhook cancelled',delivery=NULL WHERE id=?1", [run])?;
            Ok(None)
        })?;
        if let Some((prefix, payload)) = claimed {
            let result = send(app, &prefix, &payload);
            app.db.write(|tx| {
                tx.execute(
                    "UPDATE automation_run SET state=?1,message=?2,delivery=NULL WHERE id=?3 AND delivery=?4",
                    (if result.is_ok() { "done" } else { "failed" }, result.err(), run, payload),
                )?;
                Ok(())
            })?;
        }
    }
    Ok(())
}

fn send(app: &App, prefix: &str, payload: &str) -> Result<(), &'static str> {
    let url = std::env::var(format!("{prefix}_URL")).map_err(|_| "Webhook not configured")?;
    let token = std::env::var(format!("{prefix}_TOKEN")).map_err(|_| "Webhook not configured")?;
    if !url.starts_with("https://") || token.trim().is_empty() || app.config.outbound.check_url(&url).is_err() {
        return Err("Webhook destination refused");
    }
    let data: Value = serde_json::from_str(payload).map_err(|_| "Invalid webhook payload")?;
    let id = data["deliveryId"].as_str().ok_or("Invalid webhook payload")?;
    let agent =
        app.config.outbound.agent(ureq::Agent::config_builder().https_only(true).max_redirects(0).timeout_global(Some(Duration::from_secs(8))));
    let response = agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Idempotency-Key", id)
        .send_json(&data)
        .map_err(|_| "Webhook delivery failed")?;
    if !response.status().is_success() {
        return Err("Webhook delivery failed");
    }
    Ok(())
}
