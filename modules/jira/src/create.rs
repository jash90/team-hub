//! Issues made here in a project whose changes go to Jira: Jira makes them first and gives them
//! their keys.

use hub_app::auth::random_token;
use hub_app::db::{query_all, query_one};
use hub_app::{Actor, ApiError, ApiResult, App, IssueDraft, IssueTicket, KeySource, Tx, SEPARATE_RANGE};
use hub_core::keys::parse_issue_key;
use hub_core::{Id, TypeLevel};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::adf::adf_to_markdown;
use hub_app::services::orgs::project_org;

use crate::client::{self, Client, CreatedIssue, AMBIGUOUS, REFERENCE};
use crate::import::{stored, LABEL};
use crate::mapping::fold;
use crate::push;
use crate::synced::split_files;
use crate::write_back;

/// How often and how far apart an issue whose creation Jira did not answer is looked for: Jira's
/// search does not show a new one at once.
const LOOKS: usize = 4;
const BETWEEN_LOOKS: std::time::Duration = std::time::Duration::from_secs(2);

pub struct JiraKeys;

fn project(connection: &Connection, project_id: Id) -> ApiResult<(String, String)> {
    query_one(
        connection,
        "SELECT p.key, j.remote_key FROM jira_project j JOIN project p ON p.id = j.project_id WHERE p.id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?
    .ok_or_else(|| ApiError::not_found("Project"))
}

impl KeySource for JiraKeys {
    fn gives_keys(&self, connection: &Connection, project_id: Id) -> ApiResult<bool> {
        write_back::is_on(connection, project_id)
    }

    /// A project tied to Jira whose new issues Jira does not make (TEAM-85): it only reads Jira, or
    /// its changes go there but the module is switched off for the instance or the project. Jira
    /// goes on numbering its own issues, and the next of its numbers is not for an issue made here,
    /// which Jira never hears of. Asked only where Jira does not give the project's keys, so a row
    /// is enough. A project let go of has none.
    fn numbers_elsewhere(&self, connection: &Connection, project_id: Id) -> ApiResult<bool> {
        Ok(query_one(connection, "SELECT 1 FROM jira_project WHERE project_id = ?1", [project_id], |row| row.get::<_, i64>(0))?.is_some())
    }

    /// What Jira is asked to create: what every project's issues have. The rest follows as an
    /// edit, so that a field Jira does not ask for on creation does not stop it.
    fn draft(&self, connection: &Connection, issue_id: Id) -> ApiResult<Value> {
        struct Row {
            project_id: Id,
            type_name: String,
            level: String,
            priority: i64,
            summary: String,
            description: String,
            assignee: Option<Id>,
            parent: Option<Id>,
            due: Option<String>,
            created_at: String,
        }

        let row = connection.query_row(
            "SELECT i.project_id, t.name, t.level, i.priority, i.summary, i.description, i.assignee_id, i.parent_id, i.due_date, i.created_at
             FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.id = ?1",
            [issue_id],
            |row| {
                Ok(Row {
                    project_id: row.get(0)?,
                    type_name: row.get(1)?,
                    level: row.get(2)?,
                    priority: row.get(3)?,
                    summary: row.get(4)?,
                    description: row.get(5)?,
                    assignee: row.get(6)?,
                    parent: row.get(7)?,
                    due: row.get(8)?,
                    created_at: row.get(9)?,
                })
            },
        )?;
        let (key, remote_key) = project(connection, row.project_id)?;
        let org_id = project_org(connection, row.project_id)?;
        let mapping = stored(connection, org_id, &key)?.and_then(|stored| stored.mapping).unwrap_or_default();
        let jira_type = mapping
            .types
            .iter()
            .find(|entry| fold(&entry.name) == fold(&row.type_name))
            .ok_or_else(|| ApiError::conflict(format!("Jira has no issue type that stands for “{}”; choose one Jira has", row.type_name)))?;
        let mut fields = Map::new();
        let mut named = vec!["type", "summary", "description"];

        fields.insert("project".to_string(), json!({ "key": remote_key }));
        fields.insert("issuetype".to_string(), json!({ "name": jira_type.jira_name }));
        fields.insert("summary".to_string(), json!(row.summary));

        let text = split_files(&row.description).0;

        let mut description = String::new();

        if !text.trim().is_empty() {
            let document = push::document(connection, row.project_id, &text)?;

            description = adf_to_markdown(&document);
            fields.insert("description".to_string(), document);
        }

        if let Some(entry) = mapping.priorities.iter().find(|entry| entry.priority == row.priority) {
            fields.insert("priority".to_string(), json!({ "name": entry.jira_name }));
            named.push("priority");
        }

        if let Some(account) = row.assignee.map(|user_id| push::account(connection, org_id, user_id)).transpose()?.flatten() {
            fields.insert("assignee".to_string(), json!({ "accountId": account }));
            named.push("assignee");
        }

        let labels: Vec<String> =
            query_all(connection, "SELECT label FROM issue_label WHERE issue_id = ?1 ORDER BY label", [issue_id], |row| row.get(0))?;

        if !labels.is_empty() {
            fields.insert("labels".to_string(), json!(labels));
            named.push("labels");
        }

        if let Some(due) = row.due {
            fields.insert("duedate".to_string(), json!(due));
            named.push("due");
        }

        if let Some(parent_id) = row.parent {
            let parent: Option<(Option<String>, String)> = query_one(
                connection,
                "SELECT j.remote_key, i.created_at FROM issue i LEFT JOIN jira_issue j ON j.issue_id = i.id WHERE i.id = ?1",
                [parent_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;

            match parent {
                // One made along with it has no key yet: it becomes the parent in an edit.
                Some((_, at)) if at == row.created_at => {}
                Some((Some(key), _)) => {
                    fields.insert("parent".to_string(), json!({ "key": key }));
                    named.push("parent");
                }
                _ => return Err(ApiError::conflict("Its parent is not in Jira; an issue below it cannot be made there")),
            }
        }

        if TypeLevel::parse(&row.level) == Some(TypeLevel::Subtask) && !fields.contains_key("parent") {
            return Err(ApiError::conflict("Jira makes a subtask only under a parent it has; create the parent first"));
        }

        Ok(json!({ "fields": fields, "named": named, "description": description }))
    }

    fn create(&self, app: &App, _actor: &Actor, drafts: &[IssueDraft]) -> ApiResult<Vec<IssueTicket>> {
        let Some(first) = drafts.first() else { return Ok(Vec::new()) };
        let project_id = first.project_id;
        let (key, remote_key) = app.read(|connection| project(connection, project_id))?;
        let org_id = app.read(|connection| project_org(connection, project_id))?;
        let client = client::connect(app, org_id)?;
        let came_from = app.read(|connection| write_back::came_from(connection, project_id))?;

        // Made only on the site the project came from, as its changes are.
        write_back::same_site(&came_from, client.site())?;
        app.read(|connection| check_numbers(connection, project_id, &key))?;

        let mut tickets = Vec::new();

        for draft in drafts {
            match create_one(app, &client, project_id, &remote_key, draft) {
                Ok(ticket) => tickets.push(ticket),
                Err(error) => {
                    return Err(self.abandon(app, &tickets, error));
                }
            }
        }

        Ok(tickets)
    }

    fn settle(&self, tx: &Tx, issue_id: Id, ticket: &IssueTicket) -> ApiResult<()> {
        let text = |field: &str| ticket.data[field].as_str().unwrap_or_default();
        let named: Vec<String> = serde_json::from_value(ticket.data["named"].clone()).unwrap_or_default();
        let synced = push::created(tx, issue_id, &named, text("description"))?;

        tx.execute(
            "INSERT INTO jira_issue (issue_id, remote_id, remote_key, self_url, browse_url, imported_at, remote_updated, fingerprint, synced)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, '', ?7)",
            (issue_id, text("id"), text("key"), text("self"), text("browse"), &tx.now, serde_json::to_string(&synced)?),
        )?;
        tx.execute("DELETE FROM jira_creation WHERE reference = ?1", [text("reference")])?;
        // The rest of it.
        write_back::mark(tx, issue_id, false)?;
        write_back::wake();

        Ok(())
    }

    /// The issues are in Jira: the next import brings them like any other.
    fn abandon(&self, app: &App, tickets: &[IssueTicket], error: ApiError) -> ApiError {
        if tickets.is_empty() {
            return error;
        }

        for ticket in tickets {
            let reference = ticket.data["reference"].as_str().unwrap_or_default();

            if let Err(error) = forget(app, reference) {
                tracing::error!("a creation in Jira was not given up: {}", error.message);
            }
        }

        let keys: Vec<&str> = tickets.iter().filter_map(|ticket| ticket.data["key"].as_str()).collect();

        ApiError::new(
            error.status,
            error.code,
            format!("{} (already created in Jira, and here with the next import: {})", error.message, keys.join(", ")),
        )
    }
}

fn forget(app: &App, reference: &str) -> ApiResult<()> {
    app.db.write(|tx| {
        tx.execute("DELETE FROM jira_creation WHERE reference = ?1", [reference])?;

        Ok(())
    })
}

/// Jira gives out the next number it has; one that only an issue here has would be taken twice.
/// Not one of the separate range an issue made while the project only read Jira took (TEAM-85),
/// as long as Jira's own numbers are below it: Jira gets there only after as many issues.
fn check_numbers(connection: &Connection, project_id: Id, key: &str) -> ApiResult<()> {
    let (highest_there, highest_below, highest_here): (Option<i64>, Option<i64>, Option<i64>) = connection.query_row(
        "SELECT max(CASE WHEN j.issue_id IS NOT NULL THEN i.number END),
                max(CASE WHEN j.issue_id IS NULL AND i.number < ?2 THEN i.number END),
                max(CASE WHEN j.issue_id IS NULL THEN i.number END)
         FROM issue i LEFT JOIN jira_issue j ON j.issue_id = i.id WHERE i.project_id = ?1",
        (project_id, SEPARATE_RANGE),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let highest_here = if highest_there.unwrap_or(0) < SEPARATE_RANGE { highest_below } else { highest_here };

    match highest_here {
        Some(number) if number > highest_there.unwrap_or(0) => Err(ApiError::conflict(format!(
            "{issue} exists only here, and Jira would give its key to another issue; delete it, or create issues in Jira until their keys are past it",
            issue = format_args!("{key}-{number}")
        ))),
        _ => Ok(()),
    }
}

fn create_one(app: &App, client: &Client, project_id: Id, remote_key: &str, draft: &IssueDraft) -> ApiResult<IssueTicket> {
    let reference = random_token()?;

    // Before Jira is asked: an import that meets the issue before it is written down here leaves
    // it for the next one.
    app.write(Actor::system(LABEL), |tx| {
        tx.execute("INSERT INTO jira_creation (reference, project_id, created_at) VALUES (?1, ?2, ?3)", (&reference, project_id, &tx.now))?;

        Ok(())
    })?;

    let body = json!({ "fields": draft.body["fields"], "properties": [{ "key": REFERENCE, "value": { "id": reference } }] });
    let made = match client.create_issue(&body) {
        Err(error) if error.code == AMBIGUOUS => look(client, remote_key, &reference).ok_or_else(|| {
            ApiError::upstream(
                "Jira did not say whether it created the issue. Look in Jira before trying again: if it did, it comes here with the next import",
            )
        }),
        other => other,
    };
    let checked = made.and_then(|made| match parse_issue_key(&made.key) {
        Some((_, number)) if app.read(|connection| taken(connection, project_id, number))? => Err(ApiError::conflict(format!(
            "Jira created {}, but an issue here that is not Jira's has that key; delete it and import from Jira again",
            made.key
        ))),
        Some((project, number)) if project.eq_ignore_ascii_case(remote_key) => Ok((made, number)),
        _ => Err(ApiError::upstream(format!("Jira created the issue as {}, which is no key of this project", made.key))),
    });

    let (made, number) = match checked {
        Ok(made) => made,
        Err(error) => {
            forget(app, &reference)?;

            return Err(error);
        }
    };

    app.db.write(|tx| {
        tx.execute("UPDATE jira_creation SET remote_key = ?1 WHERE reference = ?2", (&made.key, &reference))?;

        Ok(())
    })?;

    let browse = format!("{}/browse/{}", client.site().trim_end_matches('/'), made.key);

    Ok(IssueTicket {
        number,
        data: json!({
            "id": made.id, "key": made.key, "self": made.self_url, "browse": browse,
            "reference": reference, "named": draft.body["named"], "description": draft.body["description"],
        }),
    })
}

fn taken(connection: &Connection, project_id: Id, number: i64) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT 1 FROM issue WHERE project_id = ?1 AND number = ?2", (project_id, number), |row| row.get::<_, i64>(0))?
        .is_some())
}

fn look(client: &Client, remote_key: &str, reference: &str) -> Option<CreatedIssue> {
    for look in 0..LOOKS {
        if look > 0 {
            std::thread::sleep(BETWEEN_LOOKS);
        }

        // While Jira does not answer the search either, it may yet.
        if let Ok(Some(found)) = client.find_created(remote_key, reference) {
            return Some(found);
        }
    }

    None
}
