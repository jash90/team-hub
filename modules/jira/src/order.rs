//! The order of a project's open issues. An order sent from here is in Jira at once (push.rs); one
//! changed in Jira leaves no trace on any issue, so the whole order is read and compared.

use std::collections::HashMap;

use hub_app::db::{query_all, query_one};
use hub_app::{Actor, ApiResult, App};
use hub_core::Id;
use rusqlite::Connection;

use crate::client::Client;
use crate::write_back;

const LABEL: &str = "Jira";

type Ranked = Vec<(Id, String, String)>;

/// Puts the issues here in Jira's order when Jira's is not what it was the last time: an order
/// that is being sent, or that the search does not know of yet, is left alone.
pub fn pull(app: &App, client: &Client, project_id: Id, remote_key: &str) -> ApiResult<()> {
    let before = app.read(|connection| ranked(connection, project_id))?;
    let order = client.order(remote_key)?;

    app.write(Actor::system(LABEL), |tx| {
        // The organization was suspended, or asked to be deleted, while Jira was asked.
        write_back::refuse_if_frozen(tx, project_id)?;

        let sending: Option<Id> = query_one(
            tx,
            "SELECT d.issue_id FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.project_id = ?1 AND d.rank = 1",
            [project_id],
            |row| row.get(0),
        )?;
        let known: Option<String> =
            query_one(tx, "SELECT remote_order FROM jira_project WHERE project_id = ?1", [project_id], |row| row.get(0))?.flatten();
        let now = order.join(" ");
        let local = ranked(tx, project_id)?;

        // Somebody moved one while Jira was asked.
        if sending.is_some() || local != before || known.as_ref() == Some(&now) {
            return Ok(());
        }

        let places: HashMap<&str, usize> = order.iter().enumerate().map(|(place, key)| (key.as_str(), place)).collect();
        // In the places they have here together, so that all others stay where they are.
        let here: Ranked = local.into_iter().filter(|(_, key, _)| places.contains_key(key.as_str())).collect();
        let mut wanted: Vec<(Id, usize)> = here.iter().map(|(id, key, _)| (*id, places[key.as_str()])).collect();

        wanted.sort_by_key(|(_, place)| *place);

        for ((id, _, rank), (moved, _)) in here.iter().zip(&wanted) {
            if id != moved {
                tx.execute("UPDATE issue SET rank = ?1 WHERE id = ?2", (rank, moved))?;
            }
        }

        tx.execute("UPDATE jira_project SET remote_order = ?1 WHERE project_id = ?2", (&now, project_id))?;

        Ok(())
    })
}

fn ranked(connection: &Connection, project_id: Id) -> ApiResult<Ranked> {
    query_all(
        connection,
        "SELECT i.id, j.remote_key, i.rank FROM issue i JOIN jira_issue j ON j.issue_id = i.id WHERE i.project_id = ?1 ORDER BY i.rank, i.number",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}
