//! A project's versions, components and sprints where what changes here goes to Jira: what each
//! side changed since both last agreed goes to the other. Nothing of them is deleted in Jira.

use std::collections::{HashMap, HashSet};

use hub_app::db::{query_all, query_one};
use hub_app::services::org_deletion::FROZEN;
use hub_app::{Actor, ApiResult, App, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::client::{Client, AMBIGUOUS, NOT_ANSWERED};
use crate::import::{SprintSnapshot, SprintValues, LABEL};
use crate::mapping::{clean_name, Structure};
use crate::remote::{self, RemoteComponent, RemoteVersion};
use crate::synced::{merge, Snapshot, Synced};
use crate::write_back::{clear_problem, note_problem, refuse_if_frozen};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Version,
    Component,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Version, Kind::Component];

    /// The name of its table here, and of its column in the table of pairs.
    pub fn table(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::Component => "component",
        }
    }

    fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Version => &["name", "description", "start_date", "release_date", "released", "archived"],
            Self::Component => &["name", "description"],
        }
    }

    /// The name Jira has for a column.
    fn field(column: &str) -> &str {
        match column {
            "start_date" => "startDate",
            "release_date" => "releaseDate",
            other => other,
        }
    }
}

/// One of Jira's versions or components, with its values as they are written here.
pub struct Remote {
    pub id: String,
    /// The name as Jira has it.
    pub name: String,
    pub values: Snapshot,
}

fn pairs(entries: &[(&str, Value)]) -> Snapshot {
    entries.iter().map(|(column, value)| (column.to_string(), value.clone())).collect()
}

impl Remote {
    pub fn version(version: &RemoteVersion) -> Self {
        let name = version.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let values = pairs(&[
            ("name", json!(name)),
            ("description", json!(hub_core::text::truncate(version.description.trim(), 500))),
            ("start_date", json!(version.start_date.as_deref().and_then(remote::day))),
            ("release_date", json!(version.release_date.as_deref().and_then(remote::day))),
            ("released", json!(version.released)),
            ("archived", json!(version.archived)),
        ]);

        Self { id: version.id.clone(), name: version.name.clone(), values }
    }

    pub fn component(component: &RemoteComponent) -> Self {
        let values = pairs(&[
            ("name", json!(clean_name(&component.name))),
            ("description", json!(hub_core::text::truncate(component.description.trim(), 500))),
        ]);

        Self { id: component.id.clone(), name: component.name.clone(), values }
    }
}

fn values(connection: &Connection, kind: Kind, id: Id) -> ApiResult<Option<Snapshot>> {
    let columns = kind.columns();
    let row: Option<Vec<Value>> =
        query_one(connection, &format!("SELECT {} FROM {} WHERE id = ?1", columns.join(", "), kind.table()), [id], |row| {
            columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    Ok(match *column {
                        "released" | "archived" => json!(row.get::<_, bool>(index)?),
                        _ => json!(row.get::<_, Option<String>>(index)?),
                    })
                })
                .collect()
        })?;

    Ok(row.map(|row| columns.iter().map(|column| column.to_string()).zip(row).collect()))
}

/// The row here that stands for one of Jira's, with what both sides last agreed on.
fn pair(connection: &Connection, kind: Kind, project_id: Id, remote_id: &str) -> ApiResult<Option<(Id, Synced)>> {
    let table = kind.table();

    query_one(
        connection,
        &format!("SELECT {table}_id, snapshot FROM jira_{table} WHERE project_id = ?1 AND remote_id = ?2"),
        (project_id, remote_id),
        |row| Ok((row.get(0)?, serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default())),
    )
}

/// Jira's id of a version or component here.
pub fn remote_id(connection: &Connection, kind: Kind, id: Id) -> ApiResult<Option<String>> {
    let table = kind.table();

    query_one(connection, &format!("SELECT remote_id FROM jira_{table} WHERE {table}_id = ?1"), [id], |row| row.get(0))
}

fn store_pair(tx: &Tx, kind: Kind, project_id: Id, remote_id: &str, id: Id, synced: &Synced) -> ApiResult<()> {
    let table = kind.table();

    tx.execute(
        &format!(
            "INSERT INTO jira_{table} (project_id, remote_id, {table}_id, snapshot) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (project_id, remote_id) DO UPDATE SET {table}_id = ?3, snapshot = ?4"
        ),
        (project_id, remote_id, id, serde_json::to_string(synced)?),
    )?;

    Ok(())
}

pub fn is_deleted(connection: &Connection, project_id: Id, key: &str) -> ApiResult<bool> {
    let found: Option<i64> =
        query_one(connection, "SELECT 1 FROM jira_deleted WHERE project_id = ?1 AND remote_key = ?2", (project_id, key), |row| row.get(0))?;

    Ok(found.is_some())
}

/// Brings here what Jira changed of one of its versions or components, in the row that stands
/// for it. None when there is no such row yet (`create` makes it), and `Some(None)` when it was
/// deleted here.
pub fn pull(tx: &Tx, kind: Kind, project_id: Id, theirs: &Remote) -> ApiResult<Option<Option<Id>>> {
    let table = kind.table();

    if is_deleted(tx, project_id, &format!("{table}:{}", theirs.id))? {
        return Ok(Some(None));
    }

    let Some((id, base)) = pair(tx, kind, project_id, &theirs.id)? else {
        let same_name: Option<Id> = query_one(
            tx,
            &format!("SELECT id FROM {table} WHERE project_id = ?1 AND name = ?2 AND id NOT IN (SELECT {table}_id FROM jira_{table})"),
            (project_id, theirs.values["name"].as_str().unwrap_or_default()),
            |row| row.get(0),
        )?;

        // The same one, as each side has it: only what changes from here on goes to the other.
        if let Some(id) = same_name {
            adopt(tx, kind, project_id, theirs, id)?;
        }

        return Ok(same_name.map(Some));
    };
    let Some(ours) = values(tx, kind, id)? else { return Ok(Some(None)) };
    let mut merged = merge(&base, &ours, &theirs.values, &HashMap::new(), false);

    for column in kind.columns() {
        let subject = format!("{table}:{id}:{column}");

        // Nothing says which side changed it.
        if !base.remote.contains_key(*column) && ours[*column] != theirs.values[*column] {
            merged.synced.local.remove(*column);
            merged.synced.remote.remove(*column);
            note_problem(
                tx,
                project_id,
                None,
                &subject,
                &format!(
                    "“{}” differs from Jira's ({} here, {} in Jira); make them the same on either side",
                    ours["name"].as_str().unwrap_or_default(),
                    ours[*column],
                    theirs.values[*column]
                ),
            )?;
            continue;
        }

        if merged.conflicts.iter().any(|field| field == column) {
            note_problem(
                tx,
                project_id,
                None,
                &subject,
                &format!(
                    "“{}” was changed here and in Jira ({} here, {} in Jira); make them the same on either side",
                    ours["name"].as_str().unwrap_or_default(),
                    ours[*column],
                    theirs.values[*column]
                ),
            )?;
        } else {
            clear_problem(tx, project_id, None, &subject)?;
        }

        if merged.state[*column] != ours[*column] {
            let value = &merged.state[*column];
            let written = match value {
                Value::Bool(flag) => rusqlite::types::Value::Integer(i64::from(*flag)),
                Value::String(text) => rusqlite::types::Value::Text(text.clone()),
                _ => rusqlite::types::Value::Null,
            };

            // Another one here may have the name by now; then it stays what it is here.
            let changed = tx.execute(&format!("UPDATE OR IGNORE {table} SET {column} = ?1 WHERE id = ?2"), (written, id))?;

            if changed == 0 {
                if let (Some(local), Some(remote)) = (base.local.get(*column), base.remote.get(*column)) {
                    merged.synced.local.insert(column.to_string(), local.clone());
                    merged.synced.remote.insert(column.to_string(), remote.clone());
                }

                note_problem(
                    tx,
                    project_id,
                    None,
                    &subject,
                    &format!(
                        "Jira renamed “{}” to “{}”, a name another one here has; give one of them another name",
                        ours["name"].as_str().unwrap_or_default(),
                        theirs.values[*column].as_str().unwrap_or_default()
                    ),
                )?;
            } else if *column == "released" {
                tx.execute(
                    "UPDATE version SET released_at = CASE WHEN released = 1 THEN coalesce(release_date || 'T12:00:00.000Z', ?1) END WHERE id = ?2",
                    (&tx.now, id),
                )?;
            }
        }
    }

    store_pair(tx, kind, project_id, &theirs.id, id, &merged.synced)?;

    Ok(Some(Some(id)))
}

/// Takes a row here for one of Jira's, each as it is.
pub fn adopt(tx: &Tx, kind: Kind, project_id: Id, theirs: &Remote, id: Id) -> ApiResult<()> {
    let local = values(tx, kind, id)?.unwrap_or_default();

    tx.execute("DELETE FROM jira_local WHERE kind = ?1 AND local_id = ?2", (kind.table(), id))?;
    store_pair(tx, kind, project_id, &theirs.id, id, &Synced { local, remote: theirs.values.clone() })
}

/// What is here and Jira does not have: rows to create there, and fields of the others.
fn ahead(connection: &Connection, kind: Kind, project_id: Id) -> ApiResult<Vec<(Id, Option<String>, Synced, Snapshot)>> {
    let table = kind.table();
    let rows: Vec<(Id, Option<String>, Option<String>)> = query_all(
        connection,
        &format!(
            "SELECT t.id, j.remote_id, j.snapshot FROM {table} t LEFT JOIN jira_{table} j ON j.{table}_id = t.id
             WHERE t.project_id = ?1 AND (j.remote_id IS NOT NULL OR t.id NOT IN (SELECT local_id FROM jira_local WHERE kind = ?2)) ORDER BY t.id"
        ),
        (project_id, table),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let problems: HashSet<String> =
        query_all(connection, "SELECT subject FROM jira_problem WHERE project_id = ?1 AND issue_id IS NULL", [project_id], |row| row.get(0))?
            .into_iter()
            .collect();
    let mut found = Vec::new();

    for (id, remote_id, snapshot) in rows {
        let Some(now) = values(connection, kind, id)? else { continue };
        let synced: Synced = snapshot.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let changed: Snapshot = now
            .into_iter()
            // A field of one Jira has goes only when it is known what Jira's was.
            .filter(|(column, value)| {
                synced.local.get(column) != Some(value)
                    && (remote_id.is_none() || synced.remote.contains_key(column))
                    && !problems.contains(&format!("{table}:{id}:{column}"))
            })
            .collect();

        if !changed.is_empty() {
            found.push((id, remote_id, synced, changed));
        }
    }

    Ok(found)
}

/// A sprint here and what is known of it.
struct Planned {
    id: Id,
    remote_id: Option<String>,
    values: SprintValues,
    snapshot: Option<SprintSnapshot>,
}

fn planned(connection: &Connection, project_id: Id) -> ApiResult<Vec<Planned>> {
    query_all(
        connection,
        "SELECT s.name, s.goal, s.state, s.start_date, s.end_date, s.completed_at, s.id, j.remote_id, j.snapshot
         FROM sprint s LEFT JOIN jira_sprint j ON j.sprint_id = s.id
         WHERE s.project_id = ?1 AND (j.remote_id IS NOT NULL OR s.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'sprint'))
         ORDER BY s.position, s.id",
        [project_id],
        |row| {
            Ok(Planned {
                id: row.get(6)?,
                remote_id: row.get(7)?,
                snapshot: row.get::<_, Option<String>>(8)?.and_then(|text| serde_json::from_str(&text).ok()),
                values: SprintValues::of_row(row)?,
            })
        },
    )
}

impl Planned {
    /// Something of it is for Jira: it is not there, or it is not what both sides agreed on. The
    /// moment it was completed is Jira's to say.
    fn ahead(&self) -> bool {
        match (&self.remote_id, &self.snapshot) {
            (None, _) => true,
            (Some(_), Some(snapshot)) => {
                SprintValues { completed: None, ..snapshot.written.clone() } != SprintValues { completed: None, ..self.values.clone() }
            }
            (Some(_), None) => false,
        }
    }

    /// All that is left of it for Jira is that it is completed.
    fn only_completed(&self) -> bool {
        let as_agreed = |state: &str, values: &SprintValues| SprintValues { state: state.to_string(), completed: None, ..values.clone() };

        self.values.state == "closed"
            && self
                .snapshot
                .as_ref()
                .is_some_and(|known| known.written.state != "closed" && as_agreed("closed", &known.written) == as_agreed("closed", &self.values))
    }
}

/// Whether Jira still has issues in the sprint that were moved out of it here. Completed before
/// they are moved, it would take them where Jira likes.
fn holds_issues(connection: &Connection, sprint_id: Id) -> ApiResult<bool> {
    let found: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM issue i JOIN jira_issue j ON j.issue_id = i.id JOIN sprint s ON s.id = ?1
         WHERE i.project_id = s.project_id AND json_extract(j.synced, '$.remote.sprint') = ?1 AND i.sprint_id IS NOT ?1",
        [sprint_id],
        |row| row.get(0),
    )?;

    Ok(found.is_some())
}

/// Says which sprints completed here wait for their issues.
pub fn note_held(tx: &Tx, project_id: Id) -> ApiResult<()> {
    for sprint in planned(tx, project_id)? {
        let subject = format!("sprint:{}:issues", sprint.id);

        if sprint.remote_id.is_some() && sprint.values.state == "closed" && sprint.ahead() && holds_issues(tx, sprint.id)? {
            note_problem(
                tx,
                project_id,
                None,
                &subject,
                &format!("Sprint “{}” is completed in Jira once the issues moved out of it here are moved there", sprint.values.name),
            )?;
        } else {
            clear_problem(tx, project_id, None, &subject)?;
        }
    }

    Ok(())
}

/// Whether the project has a version, component or sprint with something for Jira.
pub fn pending(connection: &Connection, project_id: Id) -> ApiResult<bool> {
    for kind in Kind::ALL {
        if ahead(connection, kind, project_id)?
            .iter()
            .any(|(id, _, _, _)| !refused(connection, project_id, &format!("{}:{id}", kind.table())).unwrap_or(true))
        {
            return Ok(true);
        }
    }

    for sprint in planned(connection, project_id)? {
        let held = sprint.only_completed() && holds_issues(connection, sprint.id)?;

        if sprint.ahead() && !held && !refused(connection, project_id, &format!("sprint:{}", sprint.id))? {
            return Ok(true);
        }
    }

    Ok(false)
}

/// Whether Jira would not take it, and nobody asked to try again since.
fn refused(connection: &Connection, project_id: Id, subject: &str) -> ApiResult<bool> {
    let found: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM jira_problem WHERE project_id = ?1 AND issue_id IS NULL AND subject = ?2",
        (project_id, subject),
        |row| row.get(0),
    )?;

    Ok(found.is_some())
}

/// Whether a thing about to be sent is passed over: Jira would not take it before (`refused`). An
/// error once the organization's data can only be read, which ends the sending: asked before each
/// thing, since those before it took a while.
fn passed_over(connection: &Connection, project_id: Id, subject: &str) -> ApiResult<bool> {
    refuse_if_frozen(connection, project_id)?;

    refused(connection, project_id, subject)
}

/// Whether an error is about the one thing that was sent, not about Jira or the way there, nor about
/// the organization, whose data can only be read by now.
pub fn about_this(code: &str) -> bool {
    code != NOT_ANSWERED && code != AMBIGUOUS && code != FROZEN
}

/// Sends what is here and Jira does not have. Sprints completed here are left for
/// `push_completed`, after the issues that move out of them.
pub fn push(app: &App, client: &Client, project_id: Id, structure: &mut Structure) -> ApiResult<()> {
    for kind in Kind::ALL {
        for (id, remote_id, synced, changed) in app.read(|connection| ahead(connection, kind, project_id))? {
            let subject = format!("{}:{id}", kind.table());

            if app.read(|connection| passed_over(connection, project_id, &subject))? {
                continue;
            }

            let body: Map<String, Value> = changed.iter().map(|(column, value)| (Kind::field(column).to_string(), value.clone())).collect();
            let sent = match &remote_id {
                Some(remote_id) => match kind {
                    Kind::Version => client.edit_version(remote_id, &Value::Object(body)),
                    Kind::Component => client.edit_component(remote_id, &Value::Object(body)),
                }
                .map(|()| remote_id.clone()),
                None => create(client, kind, structure, body),
            };

            record(app, project_id, &subject, sent, |tx, remote_id| {
                let mut synced = synced;

                for (column, value) in changed {
                    synced.local.insert(column.clone(), value.clone());
                    synced.remote.insert(column, value);
                }

                store_pair(tx, kind, project_id, &remote_id, id, &synced)
            })?;
        }
    }

    for sprint in app.read(|connection| planned(connection, project_id))? {
        push_sprint(app, client, project_id, structure, &sprint, false)?;
    }

    Ok(())
}

/// Completes in Jira the sprints completed here.
pub fn push_completed(app: &App, client: &Client, project_id: Id, structure: &mut Structure) -> ApiResult<()> {
    for sprint in app.read(|connection| planned(connection, project_id))? {
        if sprint.values.state == "closed" && !app.read(|connection| holds_issues(connection, sprint.id))? {
            push_sprint(app, client, project_id, structure, &sprint, true)?;
        }
    }

    Ok(())
}

fn create(client: &Client, kind: Kind, structure: &Structure, mut body: Map<String, Value>) -> ApiResult<String> {
    body.retain(|_, value| !value.is_null());

    let answer = match kind {
        Kind::Version => {
            body.insert("projectId".to_string(), json!(client.project_id(&structure.key)?));
            client.create_version(&Value::Object(body))?
        }
        Kind::Component => {
            body.insert("project".to_string(), json!(structure.key));
            client.create_component(&Value::Object(body))?
        }
    };

    said_id(&answer)
}

/// Jira's id of what it has just made. Without one the next look at Jira finds it by its name.
fn said_id(answer: &Value) -> ApiResult<String> {
    match &answer["id"] {
        Value::String(id) => Ok(id.clone()),
        Value::Number(id) => Ok(id.to_string()),
        _ => Err(hub_app::ApiError::upstream("Jira did not say what it made")),
    }
}

/// Writes down what became of something sent: what Jira would not take is a problem to show,
/// and only an error that is not about this one thing stops the rest.
fn record<T>(app: &App, project_id: Id, subject: &str, sent: ApiResult<T>, done: impl FnOnce(&Tx, T) -> ApiResult<()>) -> ApiResult<()> {
    match sent {
        Ok(answer) => app.write(Actor::system(LABEL), |tx| {
            clear_problem(tx, project_id, None, subject)?;
            done(tx, answer)
        }),
        Err(error) if about_this(error.code) => app.write(Actor::system(LABEL), |tx| note_problem(tx, project_id, None, subject, &error.message)),
        Err(error) => Err(error),
    }
}

/// A day as an instant on it, wherever it is read.
fn noon(day: &Option<String>) -> Option<String> {
    day.as_ref().map(|day| format!("{day}T12:00:00.000Z"))
}

fn push_sprint(app: &App, client: &Client, project_id: Id, structure: &mut Structure, sprint: &Planned, complete: bool) -> ApiResult<()> {
    let subject = format!("sprint:{}", sprint.id);

    if !sprint.ahead() || app.read(|connection| passed_over(connection, project_id, &subject))? {
        return Ok(());
    }

    let local = &sprint.values;

    // Planned first and written down, so that one that cannot be started is not made again.
    let Some(remote_id) = &sprint.remote_id else {
        let sent = create_sprint(client, structure, local);

        record(app, project_id, &subject, sent, |tx, remote_id| {
            let written = SprintValues { state: "future".to_string(), completed: None, ..local.clone() };

            store_sprint(tx, project_id, &remote_id, sprint.id, &SprintSnapshot { written, remote_state: "future".to_string() })
        })?;

        let made =
            app.read(|connection| planned(connection, project_id))?.into_iter().find(|known| known.id == sprint.id && known.remote_id.is_some());

        return match made {
            Some(made) => push_sprint(app, client, project_id, structure, &made, complete),
            None => Ok(()),
        };
    };

    let theirs = structure.sprints.iter().find(|known| known.id == *remote_id).map(SprintValues::of);
    let known = sprint.snapshot.as_ref().map(SprintSnapshot::remote);
    let open = |values: &SprintValues| SprintValues { completed: None, ..values.clone() };
    let sent = match (theirs, known) {
        (Some(theirs), Some(known)) if open(&theirs) != open(&known) && open(&theirs) != open(local) => {
            Err(hub_app::ApiError::conflict(format!("Sprint “{}” was changed here and in Jira; make them the same on either side", local.name)))
        }
        (_, Some(known)) => edit_sprint(client, remote_id, &known, local, complete).map(|()| remote_id.clone()),
        (theirs, None) => edit_sprint(client, remote_id, &theirs.unwrap_or_default(), local, complete).map(|()| remote_id.clone()),
    };

    // One that is yet to be completed in Jira still runs there.
    let state = if local.state == "closed" && !complete { "active".to_string() } else { local.state.clone() };

    if sent.is_ok() {
        if let Some(known) = structure.sprints.iter_mut().find(|known| known.id == *remote_id) {
            known.name = local.name.clone();
            known.goal = local.goal.clone();
            known.state = state.clone();
            known.start = noon(&local.start).or(known.start.take());
            known.end = noon(&local.end).or(known.end.take());
        }
    }

    record(app, project_id, &subject, sent, |tx, remote_id| {
        let written = SprintValues { state: state.clone(), ..local.clone() };

        store_sprint(tx, project_id, &remote_id, sprint.id, &SprintSnapshot { written, remote_state: state })
    })
}

fn store_sprint(tx: &Tx, project_id: Id, remote_id: &str, id: Id, snapshot: &SprintSnapshot) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO jira_sprint (project_id, remote_id, sprint_id, snapshot) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (project_id, remote_id) DO UPDATE SET snapshot = ?4",
        (project_id, remote_id, id, serde_json::to_string(snapshot)?),
    )?;

    Ok(())
}

/// Makes a sprint in Jira, planned.
fn create_sprint(client: &Client, structure: &Structure, local: &SprintValues) -> ApiResult<String> {
    let Some(board) = structure.board.as_deref().and_then(|board| board.parse::<i64>().ok()) else {
        return Err(hub_app::ApiError::conflict(format!("Jira's project has no scrum board that “{}” could be made on", local.name)));
    };
    let mut body = json!({ "name": local.name, "originBoardId": board });

    for (field, value) in
        [("goal", (!local.goal.is_empty()).then(|| local.goal.clone())), ("startDate", noon(&local.start)), ("endDate", noon(&local.end))]
    {
        if let Some(value) = value {
            body[field] = json!(value);
        }
    }

    said_id(&client.create_sprint(&body)?)
}

fn edit_sprint(client: &Client, id: &str, theirs: &SprintValues, local: &SprintValues, complete: bool) -> ApiResult<()> {
    let mut body = Map::new();

    if local.name != theirs.name {
        body.insert("name".to_string(), json!(local.name));
    }

    if local.goal != theirs.goal {
        body.insert("goal".to_string(), json!(local.goal));
    }

    if local.start != theirs.start && local.start.is_some() {
        body.insert("startDate".to_string(), json!(noon(&local.start)));
    }

    if local.end != theirs.end && local.end.is_some() {
        body.insert("endDate".to_string(), json!(noon(&local.end)));
    }

    // A completed sprint takes a new name and goal only.
    if theirs.state == "closed" {
        body.retain(|field, _| field == "name" || field == "goal");
    }

    let starts = theirs.state == "future" && local.state != "future";

    if starts {
        body.insert("state".to_string(), json!("active"));
        body.insert("startDate".to_string(), json!(noon(&local.start)));
        body.insert("endDate".to_string(), json!(noon(&local.end)));
    }

    if !body.is_empty() {
        client.edit_sprint(id, &Value::Object(body))?;
    }

    if complete && theirs.state != "closed" {
        client.edit_sprint(id, &json!({ "state": "closed" }))?;
    }

    Ok(())
}
