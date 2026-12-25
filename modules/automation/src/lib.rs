//! Automation: rules a project's administrators set up. When something happens to an issue (it is
//! created, moves to a status, a field of it changes, somebody comments) and the issue is what the
//! rule's query asks for, the rule changes it: its status, assignee, priority or labels, or adds a
//! comment. How each event is acted on exactly once is in `engine`.

pub mod engine;
mod routes;
mod rules;
mod schema;
pub mod types;
mod worker;

use axum::Router;
use chrono::{DateTime, Utc};
use hub_app::services::exports::{OrgTable, ORG_PROJECTS};
use hub_app::services::retention::{self, Removed};
use hub_app::{ApiResult, App, Event, Module, ModuleMeta};
use hub_core::Id;

pub const MODULE: &str = "automation";

/// The events the triggers wait for (`AutomationTrigger::event`).
const EVENTS: [&str; 4] = ["issue.created", "issue.transitioned", "issue.updated", "comment.created"];

pub struct AutomationModule;

impl Module for AutomationModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: MODULE,
            name: "Automation",
            description: "Rules that change an issue by themselves when it is created, moves, changes or gets a comment.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            // Until the module has its screen (TEAM-218).
            default_enabled: false,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        schema::MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        vec![
            OrgTable::of_projects("automation_rule"),
            OrgTable::rows(
                "automation_run",
                format!("SELECT * FROM automation_run WHERE rule_id IN (SELECT id FROM automation_rule WHERE project_id IN ({ORG_PROJECTS}))"),
            ),
        ]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::routes())
    }

    /// Only wakes the worker, which reads the event from the journal: what is lost here, because
    /// the server stops right after the change, is still there at the next start.
    fn on_event(&self, app: &App, event: &Event) {
        // Switched on for the instance: `start` was not called for a module that was off.
        if event.kind == "instance.modules" && event.payload["module"] == MODULE && event.payload["enabled"] == true {
            worker::start(app);
        } else if EVENTS.contains(&event.kind.as_str()) && !(event.actor_id.is_none() && event.actor_label.as_deref() == Some(engine::ACTOR)) {
            worker::wake(app);
        }
    }

    /// The log of the organization's rules, `AUTOMATION_RUN_DAYS` after each run.
    fn clean_up(&self, app: &App, org_id: Option<Id>, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
        let Some(org_id) = org_id else { return Ok(Vec::new()) };
        let before = retention::cutoff(now, retention::AUTOMATION_RUN_DAYS);
        let rows = retention::in_batches(app, |tx| {
            Ok(tx.execute(
                "DELETE FROM automation_run WHERE id IN (
                     SELECT r.id FROM project p JOIN automation_rule a ON a.project_id = p.id JOIN automation_run r ON r.rule_id = a.id
                     WHERE p.org_id = ?1 AND r.at < ?2 LIMIT ?3)",
                (org_id, &before, retention::BATCH as i64),
            )?)
        })?;

        Ok(vec![Removed::rows("automation runs", rows)])
    }

    fn start(&self, app: &App) {
        worker::start(app);
    }

    fn stop(&self, app: &App, within: std::time::Duration) {
        if !worker::stop(app, within) {
            tracing::warn!("automation: a run is still in progress; what is left is done at the next start");
        }
    }
}
