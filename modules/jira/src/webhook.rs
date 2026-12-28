//! Deliveries of Jira's dynamic webhooks (TEAM-57), at `POST /hooks/jira/events`.
//!
//! A delivery is only a wake-up. Its token is checked first ([`atlassian::verify_delivery`]): one
//! that does not hold gets 401, and nothing else is read. The token's signed claims name the site
//! (its cloud id); the body, which nobody signed, only says which project to look at. That project
//! is marked to be read from Jira at the worker's next round, and the worker is woken: what changed
//! comes through the usual pull, never from the body.
//!
//! - The site is the organizations connected to Atlassian with that cloud id; the project is one of
//!   theirs that is tied to Jira (whether its changes go there or it only reads Jira), has the
//!   module on, and came from that site. Others, projects let go of, those of an organization that
//!   is to be deleted or suspended, and projects no organization has, are left alone. A project that only reads
//!   Jira is only read: nothing of it is sent.
//! - Sprint and version events are not filtered by Jira (no JQL): they are matched here, by the
//!   sprint or version the project has from Jira, and a sprint also by the board it was made on.
//! - `jira:issue_deleted` is acknowledged and ignored for now: an issue deleted in Jira stays here.
//! - Every delivery whose token holds (and whose body is not too long) gets 204 with no body,
//!   whatever it named: the answer does not say whether the site or the project is known here.
//!
//! The work is bounded: a body over [`MAX_DELIVERY_BYTES`] is refused with 413 before its token is
//! read, an unknown site costs one read, and nothing is asked of Jira or Atlassian here.

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::atlassian;
use hub_app::{ApiResult, App};
use hub_core::{AtlassianState, Id};
use rusqlite::Connection;
use serde_json::Value;

use crate::client::origin;
use crate::write_back;

/// A delivery with a longer body is refused with 413, signed or not, before its token is read.
/// Jira's are a few kilobytes; a change behind a refused one (say, an issue with a very long
/// description) is caught up with by the regular pull.
pub const MAX_DELIVERY_BYTES: usize = 1024 * 1024;
/// Ids and keys longer than this are not Jira's.
const MAX_ID_CHARS: usize = 255;

pub fn hooks() -> Router<App> {
    Router::new().route("/events", post(events).layer(DefaultBodyLimit::max(MAX_DELIVERY_BYTES)))
}

async fn events(State(app): State<App>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()).map(String::from);

    app.run(move |app| {
        let delivery = atlassian::verify_delivery(app, authorization.as_deref())?;

        if let Some(cloud_id) = delivery.cloud_id {
            receive(app, &cloud_id, &body)?;
        }

        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// What a delivery is about, as far as pulling goes.
#[derive(Debug, PartialEq)]
enum Subject {
    /// An issue, or its comments or properties: the key of its project in Jira.
    Issue(String),
    /// A sprint: its id, and the id of the board it was made on.
    Sprint { id: Option<String>, board: Option<String> },
    /// A version: its id.
    Version(String),
    Ignored,
}

/// An id as Jira writes it, a number or a string.
fn id_text(value: &Value) -> Option<String> {
    let text = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.trim().to_string(),
        _ => return None,
    };

    Some(text).filter(|text| !text.is_empty() && text.chars().count() <= MAX_ID_CHARS)
}

fn subject(payload: &Value) -> Subject {
    let event = payload["webhookEvent"].as_str().unwrap_or("");

    // Acknowledged, and left for later: an issue deleted in Jira stays here for now.
    if event == "jira:issue_deleted" {
        return Subject::Ignored;
    }

    if event.starts_with("sprint_") {
        let sprint = &payload["sprint"];
        let (id, board) = (id_text(&sprint["id"]), id_text(&sprint["originBoardId"]));

        return if id.is_none() && board.is_none() { Subject::Ignored } else { Subject::Sprint { id, board } };
    }

    if event.starts_with("jira:version_") {
        return id_text(&payload["version"]["id"]).map(Subject::Version).unwrap_or(Subject::Ignored);
    }

    let issue = &payload["issue"];
    let key = id_text(&issue["fields"]["project"]["key"])
        .or_else(|| issue["key"].as_str().and_then(|key| key.rsplit_once('-')).and_then(|(project, _)| id_text(&Value::from(project))));

    key.map(Subject::Issue).unwrap_or(Subject::Ignored)
}

/// Takes a delivery whose token named the site `cloud_id`: marks the projects it names to be pulled
/// and wakes the worker. The projects marked; none for a delivery that names nothing tied here.
pub fn receive(app: &App, cloud_id: &str, body: &[u8]) -> ApiResult<Vec<Id>> {
    let Ok(payload) = serde_json::from_slice::<Value>(body) else { return Ok(Vec::new()) };
    let subject = subject(&payload);

    if subject == Subject::Ignored || !app.module_enabled("jira") {
        return Ok(Vec::new());
    }

    let named = app.read(|connection| named(connection, cloud_id, &subject))?;

    if named.is_empty() {
        return Ok(named);
    }

    let now = now_iso();

    app.db.write(|tx| {
        for project_id in &named {
            tx.execute("UPDATE jira_project SET webhook_at = ?2, pull_wanted = 1 WHERE project_id = ?1", (project_id, &now))?;
        }

        Ok(())
    })?;
    write_back::wake();

    Ok(named)
}

/// The tied projects that the delivery names, in every organization connected to the site.
fn named(connection: &Connection, cloud_id: &str, subject: &Subject) -> ApiResult<Vec<Id>> {
    let sites: Vec<(Id, String)> = query_all(
        connection,
        "SELECT org_id, coalesce(site_url, '') FROM atlassian_connection WHERE cloud_id = ?1 AND state = ?2 ORDER BY org_id",
        (cloud_id, AtlassianState::Connected.as_str()),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut named = Vec::new();

    for (org_id, site_url) in sites {
        for (project_id, remote_key, base_url, board) in write_back::tied_in(connection, org_id)? {
            let base_url = base_url.trim().trim_end_matches('/');

            // Imported from another site, it is another project of Jira's with the same key.
            if !base_url.is_empty() && origin(base_url) != origin(site_url.trim_end_matches('/')) {
                continue;
            }

            let hit = match subject {
                Subject::Issue(key) => remote_key.eq_ignore_ascii_case(key),
                Subject::Sprint { id, board: made_on } => {
                    (made_on.is_some() && board.as_deref() == made_on.as_deref())
                        || match id {
                            Some(id) => has(connection, "jira_sprint", project_id, id)?,
                            None => false,
                        }
                }
                Subject::Version(id) => has(connection, "jira_version", project_id, id)?,
                Subject::Ignored => false,
            };

            if hit {
                named.push(project_id);
            }
        }
    }

    Ok(named)
}

/// Whether the project has the sprint or version of Jira's with this id.
fn has(connection: &Connection, table: &str, project_id: Id, remote_id: &str) -> ApiResult<bool> {
    let found: Option<i64> =
        query_one(connection, &format!("SELECT 1 FROM {table} WHERE project_id = ?1 AND remote_id = ?2"), (project_id, remote_id), |row| row.get(0))?;

    Ok(found.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_delivery_names_the_project_of_its_issue() {
        let issue = json!({ "webhookEvent": "jira:issue_updated", "issue": { "key": "WEB-12", "fields": { "project": { "key": "WEB" } } } });
        let comment = json!({ "webhookEvent": "comment_created", "issue": { "key": "OPS-3", "fields": { "summary": "x" } } });

        assert_eq!(subject(&issue), Subject::Issue("WEB".to_string()));
        // Without the project, by the key of the issue.
        assert_eq!(subject(&comment), Subject::Issue("OPS".to_string()));
        assert_eq!(subject(&json!({ "webhookEvent": "jira:issue_created", "issue": { "key": "NOKEY" } })), Subject::Ignored);
        assert_eq!(subject(&json!({ "webhookEvent": "board_updated", "board": { "id": 7 } })), Subject::Ignored);
        assert_eq!(subject(&json!("not an object")), Subject::Ignored);
    }

    #[test]
    fn a_deleted_issue_is_acknowledged_and_ignored() {
        let deleted = json!({ "webhookEvent": "jira:issue_deleted", "issue": { "key": "WEB-12", "fields": { "project": { "key": "WEB" } } } });

        assert_eq!(subject(&deleted), Subject::Ignored);
    }

    #[test]
    fn sprints_and_versions_are_named_by_their_ids() {
        let started = json!({ "webhookEvent": "sprint_started", "sprint": { "id": 42, "originBoardId": 7, "state": "active" } });
        let released = json!({ "webhookEvent": "jira:version_released", "version": { "id": "10001", "projectId": 10000 } });

        assert_eq!(subject(&started), Subject::Sprint { id: Some("42".to_string()), board: Some("7".to_string()) });
        assert_eq!(subject(&released), Subject::Version("10001".to_string()));
        assert_eq!(subject(&json!({ "webhookEvent": "sprint_created", "sprint": {} })), Subject::Ignored);
        assert_eq!(subject(&json!({ "webhookEvent": "jira:version_created", "version": { "id": "" } })), Subject::Ignored);
    }
}
