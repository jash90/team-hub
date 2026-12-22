//! What changed here, on its way to Jira. What is sent is worked out from the state: what is
//! here and not in Jira. Events only say where to look, so nothing is lost when one is.

use std::collections::{HashMap, HashSet};

use hub_app::db::{query_all, query_one};
use hub_app::services::accounts;
use hub_app::services::org_deletion::FROZEN;
use hub_app::services::orgs::project_org;
use hub_app::auth::acting_in;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::text::mentioned_handles;
use hub_core::{Id, LinkType};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::client::{self, file_name, Client, AMBIGUOUS};
use crate::import::{self, body_digest, complete, link_kind, read, stored, Importer, Options, Request, LABEL};
use crate::jobs::NO_JOB;
use crate::mapping::{self, clean_name, fold, Structure};
use crate::order;
use crate::placement;
use crate::remote::{file_fingerprint, fingerprint, work_fingerprint, Body, Fields, RemoteIssue};
use crate::roundtrip::{survives_markdown, written_over};
use crate::structure::{self, about_this, Kind};
use crate::synced::{self, ahead, snapshot, split_files, Snapshot, Synced};
use crate::to_adf::markdown_to_adf;
use crate::types::JiraMapping;
use crate::write_back::{self, clear_problem, note_problem, signed};

/// What a project's changes are sent with. Reading it takes a dozen requests.
pub struct Session {
    project_id: Id,
    org_id: Id,
    client: Client,
    fields: Fields,
    structure: Structure,
    mapping: JiraMapping,
    importer: Importer,
    link_types: Option<Vec<String>>,
}

/// The owner who switched a project's sending on: what it brings here is brought in their name.
fn admin(connection: &Connection, project_id: Id) -> ApiResult<AuthUser> {
    let found: Option<(Id, Id)> = query_one(
        connection,
        "SELECT j.write_back_by, p.org_id FROM jira_project j JOIN project p ON p.id = j.project_id WHERE j.project_id = ?1 AND j.write_back_by IS NOT NULL",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    if let Some((user_id, org_id)) = found {
        // In the project's organization, as all work in the background is, and only while they own it.
        if let Some(owner) = acting_in(connection, user_id, org_id)?.filter(AuthUser::is_owner) {
            return Ok(owner);
        }

        if owns_suspended(connection, user_id, org_id)? {
            return Err(ApiError::conflict(
                "The account of whoever switched on sending changes to Jira is suspended; it goes on once the account is restored, or another owner switches it on again",
            ));
        }
    }

    Err(ApiError::conflict("Whoever switched on sending changes to Jira no longer owns the organization; switch it on again"))
}

/// Whether `user_id` still owns `org_id` and does not act there only because the instance's
/// administrator suspended their account (TEAM-181). Of somebody who left, the organization is not told.
fn owns_suspended(connection: &Connection, user_id: Id, org_id: Id) -> ApiResult<bool> {
    let owns: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM org_member WHERE org_id = ?1 AND user_id = ?2 AND role = 'owner' AND active = 1",
        (org_id, user_id),
        |row| row.get(0),
    )?;

    Ok(owns.is_some() && accounts::is_suspended(connection, user_id)?)
}

/// Refuses to send any more of a project's changes to Jira once its organization's data can only be
/// read, or whoever they are sent in the name of no longer acts there (`admin`), whom a session kept
/// from an earlier round was opened for: asked before each thing sent, since those before it took a while.
pub fn refuse_if_over(connection: &Connection, project_id: Id) -> ApiResult<()> {
    write_back::refuse_if_frozen(connection, project_id)?;

    admin(connection, project_id).map(|_| ())
}

/// Whoever a project that only reads Jira (TEAM-57) is read in the name of: the first of these who
/// still owns its organization: whoever switched its sending on once, whoever imported it last,
/// and whoever connected the organization to Atlassian.
fn reader(connection: &Connection, project_id: Id) -> ApiResult<AuthUser> {
    let org_id = project_org(connection, project_id)?;
    let candidates: Vec<Option<Id>> = query_all(
        connection,
        "SELECT write_back_by FROM jira_project WHERE project_id = ?1
         UNION ALL SELECT * FROM (SELECT started_by FROM jira_job WHERE project_id = ?1 AND state = 'done' ORDER BY id DESC LIMIT 1)
         UNION ALL SELECT connected_by FROM atlassian_connection WHERE org_id = ?2",
        (project_id, org_id),
        |row| row.get(0),
    )?;

    let mut suspended = false;

    for user_id in candidates.into_iter().flatten() {
        if let Some(owner) = acting_in(connection, user_id, org_id)?.filter(AuthUser::is_owner) {
            return Ok(owner);
        }

        suspended |= owns_suspended(connection, user_id, org_id)?;
    }

    if suspended {
        return Err(ApiError::conflict(
            "The account of the owner this project is read from Jira for is suspended; it is read again once the account is restored, or another owner imports it",
        ));
    }

    Err(ApiError::conflict("Nobody who imported this project from Jira or connected the organization to Atlassian owns it any more; import it again"))
}

fn request_as(admin: AuthUser, remote_key: &str) -> Request {
    Request {
        job_id: NO_JOB,
        admin,
        project_key: remote_key.to_string(),
        options: Options { into_existing: true, overwrite_local: false, full: false },
        mapping: None,
    }
}

pub fn request(app: &App, project_id: Id, remote_key: &str) -> ApiResult<Request> {
    Ok(request_as(app.read(|connection| admin(connection, project_id))?, remote_key))
}

impl Session {
    pub fn open(app: &App, project_id: Id, remote_key: &str) -> ApiResult<Self> {
        let request = request(app, project_id, remote_key)?;
        let mut client = client::connect(app, request.admin.org)?;

        client.detect()?;

        if !client.cloud {
            return Err(ApiError::conflict("Changes can be sent to Jira Cloud only"));
        }

        let came_from = app.read(|connection| write_back::came_from(connection, project_id))?;

        write_back::same_site(&came_from, client.site())?;

        let structure = mapping::fetch(&client, remote_key)?;
        let fields = client.fields()?;
        let known = app.read(|connection| stored(connection, request.admin.org, &structure.key))?.unwrap_or_default();
        let mut importer = Importer::prepare(app, &request, &structure, known.mapping.as_ref(), fields.clone(), client.site(), true)?;

        importer.account = client.account.clone();
        importer.api_base = client.base().to_string();

        let mapping =
            app.read(|connection| stored(connection, request.admin.org, &structure.key))?.and_then(|stored| stored.mapping).unwrap_or_default();

        Ok(Self { project_id, org_id: request.admin.org, client, fields, structure, mapping, importer, link_types: None })
    }

    fn fetch(&mut self, key: &str) -> ApiResult<Option<(Value, RemoteIssue)>> {
        let Some(value) = self.client.issue(key, &self.fields)? else { return Ok(None) };

        if value["key"].as_str() != Some(key) {
            return Ok(None);
        }

        let mut issue = read(&self.client, &value, &self.fields).ok_or_else(|| ApiError::upstream("Jira sent the issue without a creation date"))?;
        let problems = complete(&self.client, &mut issue);

        // What is not known to be in Jira would be sent once more.
        match problems.first() {
            Some(problem) => Err(ApiError::new(axum::http::StatusCode::BAD_GATEWAY, crate::client::NOT_ANSWERED, problem.clone())),
            None => Ok(Some((value, issue))),
        }
    }

    /// The person's account in Jira. One the project's organization knows already is used for
    /// anybody, a former member too: an issue they stay on keeps them in Jira as well. Jira is
    /// asked by address, and what it answers remembered, for one of the organization's people
    /// alone: somebody who has left it is not looked up in its Jira under their address.
    fn account_of(&self, app: &App, user_id: Id) -> ApiResult<Option<String>> {
        let (known, member): (Option<String>, bool) = app.read(|connection| {
            let org_id = project_org(connection, self.project_id)?;

            Ok((account(connection, org_id, user_id)?, hub_app::services::orgs::is_member(connection, org_id, user_id)?))
        })?;

        if known.is_some() || !member {
            return Ok(known);
        }

        let person: Option<(String, String)> = app.read(|connection| {
            query_one(connection, "SELECT email, name FROM user WHERE id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))
        })?;
        let Some((email, name)) = person else { return Ok(None) };
        let found = self.client.account_of(&self.structure.key, &email)?;

        if let Some(account) = &found {
            app.write(Actor::system(LABEL), |tx| {
                // In the project's organization; a project deleted meanwhile has nobody to remember.
                tx.execute(
                    "INSERT OR IGNORE INTO jira_user (account, user_id, name, org_id) SELECT ?1, ?2, ?3, org_id FROM project WHERE id = ?4",
                    (account, user_id, &name, self.project_id),
                )?;

                Ok(())
            })?;
        }

        Ok(found)
    }

    /// Whether the account that writes to Jira is this person's own, as the project's organization
    /// knows them.
    fn is_own(&self, app: &App, user_id: Option<Id>) -> ApiResult<bool> {
        let (Some(user_id), Some(own)) = (user_id, &self.client.account) else { return Ok(false) };

        app.read(|connection| {
            Ok(query_one(
                connection,
                "SELECT 1 FROM jira_user WHERE account = ?1 AND user_id = ?2 AND org_id = (SELECT org_id FROM project WHERE id = ?3)",
                (own, user_id, self.project_id),
                |row| row.get::<_, i64>(0),
            )?
            .is_some())
        })
    }
}

/// The person's account in Jira, as organization `org_id` knows them.
pub fn account(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<Option<String>> {
    query_one(connection, "SELECT account FROM jira_user WHERE org_id = ?1 AND user_id = ?2 ORDER BY account", [org_id, user_id], |row| row.get(0))
}

/// A text of a project as Jira takes it, with the people of the project's organization it mentions.
pub fn document(connection: &Connection, project_id: Id, text: &str) -> ApiResult<Value> {
    let mut people: HashMap<String, (String, String)> = HashMap::new();
    let org_id = hub_app::services::orgs::project_org(connection, project_id)?;

    for handle in mentioned_handles(text) {
        let Some(user_id) = hub_app::services::users::resolve_user(connection, org_id, &handle)? else { continue };
        let name: String = connection.query_row("SELECT name FROM user WHERE id = ?1", [user_id], |row| row.get(0))?;

        if let Some(account) = account(connection, org_id, user_id)? {
            people.insert(handle, (account, name));
        }
    }

    Ok(markdown_to_adf(text, &|handle| people.get(handle).cloned()))
}

/// Whether what Jira has can be written here and sent back.
fn keeps(body: &Body) -> bool {
    !matches!(body, Body::Adf(document) if !survives_markdown(document))
}

/// `document` as it goes to Jira in place of `body`.
fn over(body: &Body, document: Value) -> Option<Value> {
    match body {
        Body::Adf(original) => written_over(original, document),
        _ => Some(document),
    }
}

/// How a field gets to Jira.
enum Way {
    /// A part of the edit of the issue: under `fields` or under `update`.
    Field(String, Value),
    Operations(String, Vec<Value>),
    Status,
    Sprint(Option<String>),
    /// There is nothing to send.
    Agreed,
    Refused(String),
}

/// An issue with something for Jira, in the state in which it is sent.
struct Outgoing {
    id: Id,
    key: String,
    state: Snapshot,
    base: Synced,
}

impl Session {
    fn way(&self, app: &App, issue: &Outgoing, field: &str, raw: &Value, theirs: &RemoteIssue) -> ApiResult<Way> {
        let value = &issue.state[field];
        let text = value.as_str().map(String::from);
        let id = value.as_i64();
        let name_of = |table: &str, id: Id| -> ApiResult<String> {
            app.read(|connection| query_one(connection, &format!("SELECT name FROM {table} WHERE id = ?1"), [id], |row| row.get(0)))
                .map(Option::unwrap_or_default)
        };
        let strings =
            |value: Option<&Value>| -> Vec<String> { value.and_then(|value| serde_json::from_value(value.clone()).ok()).unwrap_or_default() };
        let ids = |value: Option<&Value>| -> Vec<Id> { value.and_then(|value| serde_json::from_value(value.clone()).ok()).unwrap_or_default() };
        let remote_of = |kind: Kind, id: Id| app.read(|connection| structure::remote_id(connection, kind, id));

        Ok(match field {
            "summary" => Way::Field(field.to_string(), json!(text)),
            "description" => {
                let full = text.unwrap_or_default();
                let text = split_files(&full).0;
                let written = if text.trim().is_empty() {
                    Some(Value::Null)
                } else {
                    over(&theirs.description, app.read(|connection| document(connection, self.project_id, &text))?)
                };

                match written {
                    Some(written) if keeps(&theirs.description) => Way::Field(field.to_string(), written),
                    _ => Way::Refused(
                        "The description in Jira holds pictures, macros or formatting that would be lost; change the text in Jira".to_string(),
                    ),
                }
            }
            "priority" => match self.mapping.priorities.iter().find(|entry| Some(entry.priority) == id) {
                Some(entry) => Way::Field(field.to_string(), json!({ "name": entry.jira_name })),
                None => Way::Refused("Jira has no priority that stands for this one".to_string()),
            },
            "type" => {
                let name = name_of("issue_type", id.unwrap_or_default())?;

                match self.mapping.types.iter().find(|entry| fold(&entry.name) == fold(&name)) {
                    Some(entry) => Way::Field("issuetype".to_string(), json!({ "name": entry.jira_name })),
                    None => Way::Refused(format!("Jira has no issue type that stands for “{name}”")),
                }
            }
            "status" => Way::Status,
            "assignee" | "reporter" => match id {
                None if field == "reporter" => Way::Agreed,
                None => Way::Field(field.to_string(), Value::Null),
                Some(user_id) => match self.account_of(app, user_id)? {
                    Some(account) => Way::Field(field.to_string(), json!({ "accountId": account })),
                    // The account that made the issue stands for a reporter Jira does not know.
                    None if field == "reporter" => Way::Agreed,
                    None => Way::Refused(format!("{} has no account in Jira that is known here", name_of("user", user_id)?)),
                },
            },
            "parent" => match id {
                // Jira answers `update: parent: set: none` with success, and does nothing.
                None => Way::Field(field.to_string(), Value::Null),
                Some(parent_id) => {
                    let key: Option<String> = app.read(|connection| remote_key(connection, parent_id))?;

                    match key {
                        Some(key) => Way::Field(field.to_string(), json!({ "key": key })),
                        None => Way::Refused("Its parent is not in Jira".to_string()),
                    }
                }
            },
            "sprint" => match id {
                None => Way::Sprint(None),
                Some(sprint_id) => {
                    let remote: Option<String> = app.read(|connection| {
                        query_one(connection, "SELECT remote_id FROM jira_sprint WHERE sprint_id = ?1", [sprint_id], |row| row.get(0))
                    })?;

                    match remote {
                        Some(remote) => Way::Sprint(Some(remote)),
                        None => Way::Refused(format!("The sprint “{}” is not in Jira", name_of("sprint", sprint_id)?)),
                    }
                }
            },
            "version" => {
                let mut operations = Vec::new();

                if let Some(before) = issue.base.remote.get(field).and_then(Value::as_i64) {
                    operations.extend(remote_of(Kind::Version, before)?.map(|id| json!({ "remove": { "id": id } })));
                }

                if let Some(version_id) = id {
                    match remote_of(Kind::Version, version_id)? {
                        Some(id) => operations.push(json!({ "add": { "id": id } })),
                        None => return Ok(Way::Refused(format!("The version “{}” is not in Jira", name_of("version", version_id)?))),
                    }
                }

                Way::Operations("fixVersions".to_string(), operations)
            }
            "components" => {
                let (before, now) = (ids(issue.base.local.get(field)), ids(Some(value)));
                let mut operations = Vec::new();

                for component_id in before.iter().filter(|id| !now.contains(id)) {
                    operations.extend(remote_of(Kind::Component, *component_id)?.map(|id| json!({ "remove": { "id": id } })));
                }

                for component_id in now.iter().filter(|id| !before.contains(id)) {
                    match remote_of(Kind::Component, *component_id)? {
                        Some(id) => operations.push(json!({ "add": { "id": id } })),
                        None => return Ok(Way::Refused(format!("The component “{}” is not in Jira", name_of("component", *component_id)?))),
                    }
                }

                Way::Operations(field.to_string(), operations)
            }
            "labels" => {
                let (before, now) = (strings(issue.base.local.get(field)), strings(Some(value)));
                let removed = before.iter().filter(|label| !now.contains(label)).map(|label| json!({ "remove": label }));
                let added = now.iter().filter(|label| !before.contains(label)).map(|label| json!({ "add": label }));

                Way::Operations(field.to_string(), removed.chain(added).collect())
            }
            "points" => {
                let known = self.fields.points.iter().find(|id| !raw["fields"][id.as_str()].is_null()).or(self.fields.points.first());

                match known {
                    Some(id) => Way::Field(id.clone(), value.clone()),
                    None => Way::Refused("Jira has no field for story points".to_string()),
                }
            }
            "due" => Way::Field("duedate".to_string(), json!(text)),
            "estimate" => Way::Field("timetracking".to_string(), json!({ "originalEstimate": format!("{}m", id.unwrap_or(0)) })),
            _ => Way::Agreed,
        })
    }

    /// Takes the issue through a step of Jira's workflow that ends in the status that stands for
    /// the one it has here.
    fn change_status(&self, app: &App, issue: &Outgoing) -> ApiResult<()> {
        let wanted: String = app.read(|connection| {
            Ok(connection.query_row("SELECT name FROM status WHERE id = ?1", [issue.state["status"].as_i64()], |row| row.get(0))?)
        })?;
        let stands_for = |jira: &str| match self.mapping.statuses.iter().find(|entry| fold(&entry.jira_name) == fold(jira)) {
            Some(entry) => clean_name(&entry.name),
            None => clean_name(jira),
        };
        let transitions = self.client.transitions(&issue.key)?;
        // A status of the same name before another that only stands for it.
        let step = transitions
            .iter()
            .filter(|transition| fold(&stands_for(&transition.to)) == fold(&wanted))
            .min_by_key(|transition| fold(&transition.to) != fold(&wanted));

        match step {
            Some(step) => self.client.transition(&issue.key, &step.id),
            None => Err(ApiError::conflict(format!("Jira's workflow has no step from where the issue is to “{wanted}”"))),
        }
    }

    /// Sends the fields that are ahead of Jira. Answers with what Jira took; what it would not
    /// take is written down.
    fn send_fields(&self, app: &App, issue: &Outgoing, fields: &[String], raw: &Value, theirs: &RemoteIssue) -> ApiResult<HashMap<String, Value>> {
        let mut agreed = HashMap::new();
        let mut refused: Vec<(String, String)> = Vec::new();
        let mut edits: Vec<(String, Way)> = Vec::new();
        let mut others: Vec<(String, Way)> = Vec::new();

        for field in fields {
            match self.way(app, issue, field, raw, theirs)? {
                Way::Refused(reason) => refused.push((field.clone(), reason)),
                Way::Agreed => {
                    agreed.insert(field.clone(), issue.state[field].clone());
                }
                Way::Operations(_, operations) if operations.is_empty() => {
                    agreed.insert(field.clone(), issue.state[field].clone());
                }
                way @ (Way::Field(..) | Way::Operations(..)) => edits.push((field.clone(), way)),
                way => others.push((field.clone(), way)),
            }
        }

        let body = |edits: &[&(String, Way)]| {
            let (mut fields, mut update) = (Map::new(), Map::new());

            for (_, way) in edits {
                match way {
                    Way::Field(name, value) => {
                        fields.insert(name.clone(), value.clone());
                    }
                    Way::Operations(name, operations) => {
                        update.insert(name.clone(), json!(operations));
                    }
                    _ => {}
                }
            }

            json!({ "fields": fields, "update": update })
        };
        let all: Vec<&(String, Way)> = edits.iter().collect();

        if !all.is_empty() {
            match self.client.edit_issue(&issue.key, &body(&all)) {
                Ok(()) => agreed.extend(edits.iter().map(|(field, _)| (field.clone(), issue.state[field].clone()))),
                Err(error) if about_this(error.code) && all.len() == 1 => refused.push((edits[0].0.clone(), error.message)),
                // One of them, which must not hold up the others.
                Err(error) if about_this(error.code) => {
                    for edit in all {
                        match self.client.edit_issue(&issue.key, &body(&[edit])) {
                            Ok(()) => {
                                agreed.insert(edit.0.clone(), issue.state[&edit.0].clone());
                            }
                            Err(error) if about_this(error.code) => refused.push((edit.0.clone(), error.message)),
                            Err(error) => return Err(error),
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }

        for (field, way) in others {
            let sent = match way {
                Way::Sprint(Some(sprint)) => self.client.move_to_sprint(&sprint, &issue.key),
                Way::Sprint(None) => self.client.move_to_backlog(&issue.key),
                _ => self.change_status(app, issue),
            };

            match sent {
                Ok(()) => {
                    agreed.insert(field.clone(), issue.state[&field].clone());
                }
                Err(error) if about_this(error.code) => refused.push((field, error.message)),
                Err(error) => return Err(error),
            }
        }

        app.write(Actor::system(LABEL), |tx| {
            for field in fields {
                match refused.iter().find(|(name, _)| name == field) {
                    Some((_, reason)) => note_problem(tx, self.project_id, Some(issue.id), field, reason)?,
                    None => clear_problem(tx, self.project_id, Some(issue.id), field)?,
                }
            }

            Ok(())
        })?;

        Ok(agreed)
    }

    /// Runs one request that makes something in Jira, so that it is made once: it is written
    /// down first that it is on its way, and as what. When nothing says what became of it, that
    /// stays, and the next read of the issue finds it there, or it is sent again.
    #[allow(clippy::too_many_arguments)]
    fn send_once(
        &self,
        app: &App,
        issue_id: Id,
        kind: &str,
        local_id: Id,
        sent_as: &str,
        digest: Option<String>,
        send: impl FnOnce() -> ApiResult<(String, Option<String>)>,
    ) -> ApiResult<bool> {
        let marker = format!("sending:{local_id}:{sent_as}");
        let subject = format!("{kind}:{local_id}");

        app.write(Actor::system(LABEL), |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO jira_item (issue_id, kind, remote_id, local_id, body_digest) VALUES (?1, ?2, ?3, ?4, ?5)",
                (issue_id, kind, &marker, local_id, &digest),
            )?;

            Ok(())
        })?;

        let sent = send();

        // It may be there, or not.
        if matches!(&sent, Err(error) if error.code == AMBIGUOUS) {
            return sent.map(|_| true);
        }

        app.write(Actor::system(LABEL), |tx| {
            let marked: Option<Id> = query_one(
                tx,
                "SELECT local_id FROM jira_item WHERE issue_id = ?1 AND kind = ?2 AND remote_id = ?3",
                (issue_id, kind, &marker),
                |row| row.get(0),
            )?;

            tx.execute("DELETE FROM jira_item WHERE issue_id = ?1 AND kind = ?2 AND remote_id = ?3", (issue_id, kind, &marker))?;

            match &sent {
                Ok((remote_id, updated)) => {
                    // It may have been deleted here while it was sent, and its id given out again.
                    let still: Option<Id> =
                        query_one(tx, &format!("SELECT id FROM {kind} WHERE id = ?1 AND issue_id = ?2"), (local_id, issue_id), |row| row.get(0))?;
                    let local_id = if marked == Some(0) { 0 } else { still.unwrap_or(0) };

                    tx.execute(
                        "INSERT OR REPLACE INTO jira_item (issue_id, kind, remote_id, local_id, remote_updated, body_digest)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        (issue_id, kind, remote_id, local_id, updated, &digest),
                    )?;
                    clear_problem(tx, self.project_id, Some(issue_id), &subject)
                }
                Err(error) if about_this(error.code) => note_problem(tx, self.project_id, Some(issue_id), &subject, &error.message),
                Err(_) => Ok(()),
            }
        })?;

        match sent {
            Ok(_) => Ok(true),
            Err(error) if about_this(error.code) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn send_comments(&self, app: &App, issue: &Outgoing, theirs: &RemoteIssue) -> ApiResult<bool> {
        let mut sent = false;
        let body_of = |author_id: Option<Id>, author: &str, text: &str, own: bool| -> ApiResult<Value> {
            let text = if own || self.is_own(app, author_id)? { text.to_string() } else { signed(author, text) };

            app.read(|connection| document(connection, self.project_id, &text))
        };

        for comment in app.read(|connection| unsent_comments(connection, issue.id))? {
            let body = body_of(comment.author_id, &comment.author, &comment.text, false)?;

            let (sent_as, digest) = (fingerprint(&body), body_digest(&comment.text));

            sent |= self.send_once(app, issue.id, "comment", comment.id, &sent_as, Some(digest), || {
                let answer = self.client.add_comment(&issue.key, &body)?;

                Ok((answer.id, Some(answer.updated)))
            })?;
        }

        for (comment, remote_id) in app.read(|connection| edited_comments(connection, issue.id))? {
            let subject = format!("comment:{}", comment.id);
            let Some(known) = theirs.comments.iter().find(|known| known.id == remote_id) else {
                app.write(Actor::system(LABEL), |tx| {
                    note_problem(tx, self.project_id, Some(issue.id), &subject, "A comment changed here is no longer in Jira")
                })?;

                continue;
            };

            // What its author wrote in Jira needs no line saying who did.
            let from_here = known.author.as_ref().map(|author| &author.account) == self.client.account.as_ref();
            let body = body_of(comment.author_id, &comment.author, &comment.text, !from_here)?;

            let Some(body) = over(&known.body, body).filter(|_| keeps(&known.body)) else {
                app.write(Actor::system(LABEL), |tx| {
                    note_problem(
                        tx,
                        self.project_id,
                        Some(issue.id),
                        &subject,
                        "The comment in Jira holds pictures, macros or formatting that would be lost; change the text in Jira",
                    )
                })?;

                continue;
            };

            match self.client.edit_comment(&issue.key, &remote_id, &body) {
                Ok(answer) => {
                    sent = true;
                    app.write(Actor::system(LABEL), |tx| {
                        tx.execute(
                            "UPDATE jira_item SET remote_updated = ?1, body_digest = ?2 WHERE issue_id = ?3 AND kind = 'comment' AND remote_id = ?4",
                            (&answer.updated, body_digest(&comment.text), issue.id, &remote_id),
                        )?;
                        clear_problem(tx, self.project_id, Some(issue.id), &subject)
                    })?;
                }
                Err(error) if about_this(error.code) => {
                    app.write(Actor::system(LABEL), |tx| note_problem(tx, self.project_id, Some(issue.id), &subject, &error.message))?
                }
                Err(error) => return Err(error),
            }
        }

        Ok(sent)
    }

    fn send_worklogs(&self, app: &App, issue: &Outgoing) -> ApiResult<bool> {
        let mut sent = false;

        for worklog in app.read(|connection| unsent_worklogs(connection, issue.id))? {
            let text = if self.is_own(app, worklog.user_id)? { worklog.note.clone() } else { signed(&worklog.author, &worklog.note) };
            let started = chrono::DateTime::parse_from_rfc3339(&worklog.started)
                .map(|at| at.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string())
                .map_err(|_| ApiError::internal("a work log without a start"))?;
            let mut body = json!({ "timeSpentSeconds": worklog.minutes * 60, "started": started });

            if !text.trim().is_empty() {
                body["comment"] = app.read(|connection| document(connection, self.project_id, &text))?;
            }

            let sent_as = work_fingerprint(worklog.minutes * 60, &worklog.started, body.get("comment"));

            sent |= self.send_once(app, issue.id, "worklog", worklog.id, &sent_as, Some(sent_as.clone()), || {
                Ok((self.client.add_worklog(&issue.key, &body)?.id, None))
            })?;
        }

        Ok(sent)
    }

    fn send_attachments(&self, app: &App, issue: &Outgoing) -> ApiResult<bool> {
        let mut sent = false;

        for (id, filename, path) in app.read(|connection| unsent_attachments(connection, issue.id))? {
            let bytes = match std::fs::read(app.config.attachments_dir().join(&path)) {
                Ok(bytes) => bytes,
                Err(_) => {
                    app.write(Actor::system(LABEL), |tx| {
                        note_problem(
                            tx,
                            self.project_id,
                            Some(issue.id),
                            &format!("attachment:{id}"),
                            &format!("The file “{filename}” could not be read"),
                        )
                    })?;

                    continue;
                }
            };

            let sent_as = file_fingerprint(&file_name(&filename), bytes.len() as i64);

            sent |=
                self.send_once(app, issue.id, "attachment", id, &sent_as, None, || Ok((self.client.attach(&issue.key, &filename, &bytes)?, None)))?;
        }

        Ok(sent)
    }

    fn link_name(&mut self, kind: LinkType) -> ApiResult<Option<String>> {
        if self.link_types.is_none() {
            self.link_types = Some(self.client.link_types()?);
        }

        Ok(self.link_types.iter().flatten().find(|name| link_kind(name) == (kind, true)).cloned())
    }

    fn send_links(&mut self, app: &App, issue: &Outgoing, theirs: &RemoteIssue) -> ApiResult<bool> {
        let mut sent = false;
        let (added, removed) = app.read(|connection| Ok((unsent_links(connection, issue.id)?, dropped_links(connection, issue.id)?)))?;

        for link in added {
            let subject = format!("link:{}:{}:{}", link.source_id, link.target_id, link.kind);
            let kind = LinkType::parse(&link.kind).unwrap_or(LinkType::Relates);
            let outcome = match self.link_name(kind)? {
                Some(name) => self.client.add_link(&name, &link.target, &link.source),
                None => Err(ApiError::conflict("Jira has no link type that stands for this one")),
            };

            match outcome {
                Ok(()) => {
                    sent = true;
                    app.write(Actor::system(LABEL), |tx| {
                        tx.execute(
                            "INSERT OR IGNORE INTO jira_link (source_id, target_id, type) VALUES (?1, ?2, ?3)",
                            (link.source_id, link.target_id, &link.kind),
                        )?;
                        clear_problem(tx, self.project_id, Some(issue.id), &subject)
                    })?;
                }
                Err(error) if about_this(error.code) => {
                    app.write(Actor::system(LABEL), |tx| note_problem(tx, self.project_id, Some(issue.id), &subject, &error.message))?
                }
                Err(error) => return Err(error),
            }
        }

        for link in removed {
            let subject = format!("link:{}:{}:{}", link.source_id, link.target_id, link.kind);
            let outward = link.source_id == issue.id;
            let other = if outward { &link.target } else { &link.source };
            let mut outcome = Ok(());

            for known in theirs.links.iter().filter(|known| {
                let kind = link_kind(&known.type_name);

                // One of a type that only counts as the other here is not taken away for it.
                kind.1 && kind.0.as_str() == link.kind && known.other_key == *other && (kind.0 == LinkType::Relates || known.outward == outward)
            }) {
                outcome = self.client.delete_link(&known.id);

                if outcome.is_err() {
                    break;
                }

                sent = true;
            }

            // Still there under a type of Jira's own: remembered, so that it does not come back.
            let other_type = theirs.links.iter().find(|known| {
                let kind = link_kind(&known.type_name);

                !kind.1 && kind.0.as_str() == link.kind && known.other_key == *other && (kind.0 == LinkType::Relates || known.outward == outward)
            });

            if let (Ok(()), Some(known)) = (&outcome, other_type) {
                app.write(Actor::system(LABEL), |tx| {
                    note_problem(
                        tx,
                        self.project_id,
                        Some(issue.id),
                        &subject,
                        &format!("The link to {other} is of the type “{}”, which only Jira has; remove it in Jira", known.type_name),
                    )
                })?;

                continue;
            }

            match outcome {
                Err(error) if error.code != crate::client::NOT_THERE => {
                    if !about_this(error.code) {
                        return Err(error);
                    }

                    app.write(Actor::system(LABEL), |tx| note_problem(tx, self.project_id, Some(issue.id), &subject, &error.message))?;
                }
                _ => app.write(Actor::system(LABEL), |tx| {
                    tx.execute(
                        "DELETE FROM jira_link WHERE source_id = ?1 AND target_id = ?2 AND type = ?3",
                        (link.source_id, link.target_id, &link.kind),
                    )?;
                    clear_problem(tx, self.project_id, Some(issue.id), &subject)
                })?,
            }
        }

        Ok(sent)
    }

    /// Puts the issue in Jira's order where it is here: before the next one, or after the last.
    fn send_rank(&self, app: &App, issue: &Outgoing) -> ApiResult<()> {
        let neighbour = |comparison: &str, order: &str| -> ApiResult<Option<String>> {
            app.read(|connection| {
                query_one(
                    connection,
                    &format!(
                        "SELECT j.remote_key FROM issue i JOIN jira_issue j ON j.issue_id = i.id JOIN issue mine ON mine.id = ?1
                         WHERE i.project_id = mine.project_id AND i.rank {comparison} mine.rank ORDER BY i.rank {order} LIMIT 1"
                    ),
                    [issue.id],
                    |row| row.get(0),
                )
            })
        };
        let (before, after) = (neighbour(">", "ASC")?, neighbour("<", "DESC")?);
        let outcome = self.client.rank(&issue.key, before.as_deref(), after.as_deref());

        match outcome {
            Ok(()) => app.write(Actor::system(LABEL), |tx| clear_problem(tx, self.project_id, Some(issue.id), "rank")),
            Err(error) if about_this(error.code) => {
                app.write(Actor::system(LABEL), |tx| note_problem(tx, self.project_id, Some(issue.id), "rank", &error.message))
            }
            Err(error) => Err(error),
        }
    }

    /// Moves the issue onto Jira's board, or to its backlog. Answers whether Jira did something.
    fn send_place(&self, app: &App, issue_id: Id, key: &str) -> ApiResult<bool> {
        let Some(request) = app.read(|connection| placement::to_send(connection, self.project_id, issue_id))? else { return Ok(false) };

        if !request.is_needed() {
            app.write(Actor::system(LABEL), |tx| {
                placement::done(tx, issue_id, &request)?;
                clear_problem(tx, self.project_id, Some(issue_id), "board")
            })?;

            return Ok(false);
        }

        // Jira has just answered for the issue: whatever stands in the way is about the move, and
        // holds up nothing else. Made all the same, the next read of the board shows it.
        let outcome = self.client.place(&request.board, key, request.on_board);

        app.write(Actor::system(LABEL), |tx| match &outcome {
            Ok(()) => {
                placement::sent(tx, issue_id, &request)?;
                clear_problem(tx, self.project_id, Some(issue_id), "board")
            }
            Err(error) => {
                placement::take_back(tx, self.project_id, issue_id, &request, error)?;
                note_problem(tx, self.project_id, Some(issue_id), "board", &error.message)
            }
        })?;

        Ok(outcome.is_ok())
    }

    /// Brings one issue of both sides together: what Jira changed comes here, what changed here
    /// goes there.
    pub fn sync(&mut self, app: &App, issue_id: Id, rank: bool, placed: bool) -> ApiResult<()> {
        let Some(key): Option<String> = app.read(|connection| remote_key(connection, issue_id))? else { return Ok(()) };

        if !rank && !placed && !app.read(|connection| has_something(connection, issue_id))? {
            return Ok(());
        }

        let Some((raw, mut before)) = self.fetch(&key)? else {
            return app.write(Actor::system(LABEL), |tx| {
                note_problem(
                    tx,
                    self.project_id,
                    Some(issue_id),
                    "issue",
                    "Jira no longer has the issue under this key, or does not show it to the account",
                )
            });
        };

        self.importer.put(app, &self.client, &before, HashMap::new(), &[])?;

        // What was on its way and is not there did not arrive.
        app.write(Actor::system(LABEL), |tx| {
            tx.execute("DELETE FROM jira_item WHERE issue_id = ?1 AND remote_id LIKE 'sending:%'", [issue_id])?;
            clear_problem(tx, self.project_id, Some(issue_id), "issue")
        })?;

        let (fields, outgoing) = app.read(|connection| {
            let state = snapshot(connection, issue_id)?;
            let base = Synced::load(connection, issue_id)?.unwrap_or_default();

            Ok((ahead(connection, issue_id)?, Outgoing { id: issue_id, key: key.clone(), state, base }))
        })?;

        app.write(Actor::system(LABEL), |tx| drop_stale_problems(tx, issue_id))?;

        // Put on a board, the issue may start over in its first column: before the status it is to
        // have is sent, and as a change of Jira's, not one from here.
        let mut sent = placed && self.send_place(app, issue_id, &key)?;

        if sent {
            if let Some((_, moved)) = self.fetch(&key)? {
                let known: HashSet<i64> = before.history.iter().map(|entry| entry.id).collect();

                before.history.extend(moved.history.into_iter().filter(|entry| !known.contains(&entry.id) && self.is_mine(entry.author.as_ref())));
            }
        }

        let agreed = self.send_fields(app, &outgoing, &fields, &raw, &before)?;

        sent |= !agreed.is_empty();
        sent |= self.send_comments(app, &outgoing, &before)?;
        sent |= self.send_worklogs(app, &outgoing)?;
        sent |= self.send_attachments(app, &outgoing)?;
        sent |= self.send_links(app, &outgoing, &before)?;

        if rank {
            self.send_rank(app, &outgoing)?;
        }

        if !sent {
            return Ok(());
        }

        let Some((_, after)) = self.fetch(&key)? else { return Ok(()) };

        self.settle(app, issue_id, &before, &after, agreed)
    }

    /// Whether the account that writes to Jira did it.
    fn is_mine(&self, author: Option<&crate::remote::RemoteUser>) -> bool {
        author.map(|author| &author.account) == self.client.account.as_ref()
    }

    /// Writes down what became of what was sent. What somebody else changed in Jira at the same
    /// time is neither taken for ours nor lost.
    fn settle(&mut self, app: &App, issue_id: Id, before: &RemoteIssue, after: &RemoteIssue, mut agreed: HashMap<String, Value>) -> ApiResult<()> {
        let seen: HashSet<i64> = before.history.iter().map(|entry| entry.id).collect();
        let fresh: Vec<_> = after.history.iter().filter(|entry| !seen.contains(&entry.id)).collect();
        let own: Vec<i64> = fresh.iter().filter(|entry| self.is_mine(entry.author.as_ref())).map(|entry| entry.id).collect();
        // Who changed each field last, and whether somebody else did at all.
        let mut changes: HashMap<&'static str, Vec<(i64, bool)>> = HashMap::new();

        for entry in &fresh {
            for field in entry.items.iter().filter_map(|change| field_of(&change.field, &self.fields)) {
                changes.entry(field).or_default().push((entry.id, self.is_mine(entry.author.as_ref())));
            }
        }

        let (mut overwritten, mut contested) = (Vec::new(), Vec::new());

        for (field, mut entries) in changes {
            entries.sort_unstable();

            if entries.iter().all(|(_, own)| *own) || !agreed.contains_key(field) {
                continue;
            }

            if entries.last().is_some_and(|(_, own)| *own) {
                overwritten.push(field);
            } else {
                agreed.remove(field);
                contested.push(field);
            }
        }

        overwritten.sort_unstable();

        // Changed there over what was sent: sent once more, it might go on for ever.
        if !contested.is_empty() {
            app.write(Actor::system(LABEL), |tx| {
                let mut base = Synced::load(tx, issue_id)?.unwrap_or_default();

                for field in &contested {
                    base.remote.insert(field.to_string(), json!({ "unknown": true }));
                }

                base.store(tx, issue_id)
            })?;
        }

        if !overwritten.is_empty() {
            app.write(Actor::system(LABEL), |tx| {
                note_problem(
                    tx,
                    self.project_id,
                    Some(issue_id),
                    "overwritten",
                    &format!(
                        "Somebody changed it in Jira at the same moment; the value from here was written over theirs ({})",
                        overwritten.join(", ")
                    ),
                )
            })?;
        }

        self.importer.put(app, &self.client, after, agreed, &own)
    }
}

/// The field here that an entry of Jira's changelog is about.
fn field_of(name: &str, fields: &Fields) -> Option<&'static str> {
    if fields.points.iter().any(|id| id == name) {
        return Some("points");
    }

    Some(match fold(name).as_str() {
        "summary" => "summary",
        "description" => "description",
        "status" => "status",
        "priority" => "priority",
        "issuetype" => "type",
        "assignee" => "assignee",
        "reporter" => "reporter",
        "duedate" => "due",
        "labels" => "labels",
        "component" => "components",
        "fix version" => "version",
        "sprint" => "sprint",
        "timeoriginalestimate" => "estimate",
        "parent" | "epic link" | "issueparentassociation" => "parent",
        "story points" | "story point estimate" => "points",
        _ => return None,
    })
}

pub fn remote_key(connection: &Connection, issue_id: Id) -> ApiResult<Option<String>> {
    query_one(connection, "SELECT remote_key FROM jira_issue WHERE issue_id = ?1", [issue_id], |row| row.get(0))
}

struct Comment {
    id: Id,
    author_id: Option<Id>,
    author: String,
    text: String,
}

const COMMENT_COLUMNS: &str = "c.id, c.author_id, coalesce(u.name, c.author_label, 'TeamHub'), c.body";

fn comment(row: &rusqlite::Row) -> rusqlite::Result<Comment> {
    Ok(Comment { id: row.get(0)?, author_id: row.get(1)?, author: row.get(2)?, text: row.get(3)? })
}

fn unsent_comments(connection: &Connection, issue_id: Id) -> ApiResult<Vec<Comment>> {
    query_all(
        connection,
        &format!(
            "SELECT {COMMENT_COLUMNS} FROM comment c LEFT JOIN user u ON u.id = c.author_id WHERE c.issue_id = ?1
               AND NOT EXISTS (SELECT 1 FROM jira_item t WHERE t.issue_id = c.issue_id AND t.kind = 'comment' AND t.local_id = c.id)
               AND c.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'comment') ORDER BY c.id"
        ),
        [issue_id],
        comment,
    )
}

/// Comments that were sent or brought and were changed here since, with Jira's id of each.
fn edited_comments(connection: &Connection, issue_id: Id) -> ApiResult<Vec<(Comment, String)>> {
    let rows: Vec<(Comment, String, String)> = query_all(
        connection,
        &format!(
            "SELECT {COMMENT_COLUMNS}, t.remote_id, t.body_digest FROM comment c JOIN jira_item t
               ON t.issue_id = c.issue_id AND t.kind = 'comment' AND t.local_id = c.id LEFT JOIN user u ON u.id = c.author_id
             WHERE c.issue_id = ?1 AND t.body_digest IS NOT NULL AND t.remote_id NOT LIKE 'sending:%'
               AND NOT EXISTS (SELECT 1 FROM jira_conflict f WHERE f.issue_id = c.issue_id AND f.field = 'comment:' || c.id) ORDER BY c.id"
        ),
        [issue_id],
        |row| Ok((comment(row)?, row.get(4)?, row.get(5)?)),
    )?;

    Ok(rows.into_iter().filter(|(comment, _, digest)| body_digest(&comment.text) != *digest).map(|(comment, id, _)| (comment, id)).collect())
}

struct Worklog {
    id: Id,
    user_id: Option<Id>,
    author: String,
    minutes: i64,
    started: String,
    note: String,
}

fn unsent_worklogs(connection: &Connection, issue_id: Id) -> ApiResult<Vec<Worklog>> {
    query_all(
        connection,
        "SELECT w.id, w.user_id, coalesce(u.name, 'TeamHub'), w.minutes, w.started_at, w.note FROM worklog w LEFT JOIN user u ON u.id = w.user_id
         WHERE w.issue_id = ?1
           AND NOT EXISTS (SELECT 1 FROM jira_item t WHERE t.issue_id = w.issue_id AND t.kind = 'worklog' AND t.local_id = w.id)
           AND w.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'worklog') ORDER BY w.id",
        [issue_id],
        |row| {
            Ok(Worklog { id: row.get(0)?, user_id: row.get(1)?, author: row.get(2)?, minutes: row.get(3)?, started: row.get(4)?, note: row.get(5)? })
        },
    )
}

fn unsent_attachments(connection: &Connection, issue_id: Id) -> ApiResult<Vec<(Id, String, String)>> {
    query_all(
        connection,
        "SELECT a.id, a.filename, a.path FROM attachment a WHERE a.issue_id = ?1
           AND NOT EXISTS (SELECT 1 FROM jira_item t WHERE t.issue_id = a.issue_id AND t.kind = 'attachment' AND t.local_id = a.id)
           AND a.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'attachment') ORDER BY a.id",
        [issue_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

struct Link {
    source_id: Id,
    target_id: Id,
    kind: String,
    source: String,
    target: String,
}

fn links(connection: &Connection, sql: &str, issue_id: Id) -> ApiResult<Vec<Link>> {
    query_all(connection, sql, [issue_id], |row| {
        Ok(Link { source_id: row.get(0)?, target_id: row.get(1)?, kind: row.get(2)?, source: row.get(3)?, target: row.get(4)? })
    })
}

/// Links here that Jira does not have, between issues it has.
fn unsent_links(connection: &Connection, issue_id: Id) -> ApiResult<Vec<Link>> {
    links(
        connection,
        "SELECT l.source_id, l.target_id, l.type, s.remote_key, t.remote_key FROM issue_link l
           JOIN jira_issue s ON s.issue_id = l.source_id JOIN jira_issue t ON t.issue_id = l.target_id
         WHERE (l.source_id = ?1 OR l.target_id = ?1) AND l.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'link')
           AND NOT EXISTS (SELECT 1 FROM jira_link k WHERE k.type = l.type AND ((k.source_id = l.source_id AND k.target_id = l.target_id)
             OR (l.type = 'relates' AND k.source_id = l.target_id AND k.target_id = l.source_id)))",
        issue_id,
    )
}

/// Links both sides had that are no longer here.
fn dropped_links(connection: &Connection, issue_id: Id) -> ApiResult<Vec<Link>> {
    links(
        connection,
        "SELECT k.source_id, k.target_id, k.type, s.remote_key, t.remote_key FROM jira_link k
           JOIN jira_issue s ON s.issue_id = k.source_id JOIN jira_issue t ON t.issue_id = k.target_id
         WHERE (k.source_id = ?1 OR k.target_id = ?1)
           AND NOT EXISTS (SELECT 1 FROM issue_link l WHERE l.type = k.type AND ((k.source_id = l.source_id AND k.target_id = l.target_id)
             OR (l.type = 'relates' AND k.source_id = l.target_id AND k.target_id = l.source_id)))",
        issue_id,
    )
}

/// Whether an issue has anything for Jira, or something of it is to be read there again.
fn has_something(connection: &Connection, issue_id: Id) -> ApiResult<bool> {
    let unread: Option<bool> =
        query_one(connection, "SELECT remote_updated IS NULL OR synced IS NULL FROM jira_issue WHERE issue_id = ?1", [issue_id], |row| row.get(0))?;

    Ok(match unread {
        None => false,
        Some(true) => true,
        Some(false) => {
            !left(connection, issue_id)?.is_empty()
                || query_one(connection, "SELECT 1 FROM jira_item WHERE issue_id = ?1 AND remote_id LIKE 'sending:%'", [issue_id], |row| {
                    row.get::<_, i64>(0)
                })?
                .is_some()
        }
    })
}

/// What an issue has for Jira, each by the subject a problem with it is noted under.
fn left(connection: &Connection, issue_id: Id) -> ApiResult<HashSet<String>> {
    let mut subjects: HashSet<String> = ahead(connection, issue_id)?.into_iter().collect();

    subjects.extend(unsent_comments(connection, issue_id)?.iter().map(|comment| format!("comment:{}", comment.id)));
    subjects.extend(edited_comments(connection, issue_id)?.iter().map(|(comment, _)| format!("comment:{}", comment.id)));
    subjects.extend(unsent_worklogs(connection, issue_id)?.iter().map(|worklog| format!("worklog:{}", worklog.id)));
    subjects.extend(unsent_attachments(connection, issue_id)?.iter().map(|(id, _, _)| format!("attachment:{id}")));
    subjects.extend(
        unsent_links(connection, issue_id)?
            .iter()
            .chain(&dropped_links(connection, issue_id)?)
            .map(|link| format!("link:{}:{}:{}", link.source_id, link.target_id, link.kind)),
    );

    Ok(subjects)
}

fn refused(connection: &Connection, issue_id: Id) -> ApiResult<HashSet<String>> {
    Ok(query_all(connection, "SELECT subject FROM jira_problem WHERE issue_id = ?1", [issue_id], |row| row.get(0))?.into_iter().collect())
}

/// Forgets what Jira would not take of an issue and is no longer to be sent.
fn drop_stale_problems(connection: &Connection, issue_id: Id) -> ApiResult<()> {
    let left = left(connection, issue_id)?;

    for subject in refused(connection, issue_id)? {
        // These are not about one thing to send.
        if !left.contains(&subject) && !["issue", "overwritten", "rank", "board"].contains(&subject.as_str()) {
            connection.execute("DELETE FROM jira_problem WHERE issue_id = ?1 AND subject = ?2", (issue_id, &subject))?;
        }
    }

    Ok(())
}

/// Marks the issues that have something for Jira and that no event spoke of: those a sprint's
/// end moved, or a change whose event was lost. What Jira refused waits until somebody changes
/// the issue, or asks to try again.
fn sweep(connection: &Connection, project_id: Id) -> ApiResult<()> {
    let candidates: Vec<Id> = query_all(
        connection,
        "SELECT i.id FROM issue i JOIN jira_issue j ON j.issue_id = i.id
         WHERE i.project_id = ?1 AND i.id NOT IN (SELECT issue_id FROM jira_dirty)
           AND j.synced IS NOT NULL AND (
             json_extract(j.synced, '$.local.type') IS NOT i.type_id OR json_extract(j.synced, '$.local.status') IS NOT i.status_id
             OR json_extract(j.synced, '$.local.priority') IS NOT i.priority OR json_extract(j.synced, '$.local.summary') IS NOT i.summary
             OR json_extract(j.synced, '$.local.description') IS NOT i.description
             OR json_extract(j.synced, '$.local.assignee') IS NOT i.assignee_id OR json_extract(j.synced, '$.local.parent') IS NOT i.parent_id
             OR json_extract(j.synced, '$.local.sprint') IS NOT i.sprint_id OR json_extract(j.synced, '$.local.version') IS NOT i.version_id
             OR json_extract(j.synced, '$.local.points') IS NOT i.points OR json_extract(j.synced, '$.local.due') IS NOT i.due_date
             OR json_extract(j.synced, '$.local.estimate') IS NOT i.estimate_minutes
             OR (SELECT count(*) FROM issue_label WHERE issue_id = i.id) != json_array_length(j.synced, '$.local.labels')
             OR (SELECT count(*) FROM issue_component WHERE issue_id = i.id) != json_array_length(j.synced, '$.local.components')
             OR EXISTS (SELECT 1 FROM comment c WHERE c.issue_id = i.id AND c.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'comment')
               AND NOT EXISTS (SELECT 1 FROM jira_item t WHERE t.issue_id = i.id AND t.kind = 'comment' AND t.local_id = c.id))
             OR EXISTS (SELECT 1 FROM worklog w WHERE w.issue_id = i.id AND w.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'worklog')
               AND NOT EXISTS (SELECT 1 FROM jira_item t WHERE t.issue_id = i.id AND t.kind = 'worklog' AND t.local_id = w.id))
             OR EXISTS (SELECT 1 FROM attachment a WHERE a.issue_id = i.id AND a.id NOT IN (SELECT local_id FROM jira_local WHERE kind = 'attachment')
               AND NOT EXISTS (SELECT 1 FROM jira_item t WHERE t.issue_id = i.id AND t.kind = 'attachment' AND t.local_id = a.id)))",
        [project_id],
        |row| row.get(0),
    )?;

    for issue_id in candidates {
        let refused = refused(connection, issue_id)?;

        if !refused.contains("issue") && left(connection, issue_id)?.iter().any(|subject| !refused.contains(subject)) {
            write_back::mark(connection, issue_id, false)?;
        }
    }

    Ok(())
}

/// Sends what a project has for Jira. `session` is kept for the next time, as long as it is good.
pub fn sync_project(app: &App, project_id: Id, remote_key: &str, session: &mut Option<Session>) -> ApiResult<()> {
    let _exclusive = write_back::exclusive();

    send_all(app, project_id, remote_key, session)?;

    // A sprint that only waited for its issues.
    if app.read(|connection| structure::pending(connection, project_id))? {
        send_all(app, project_id, remote_key, session)?;
    }

    app.write(Actor::system(LABEL), |tx| structure::note_held(tx, project_id))
}

fn send_all(app: &App, project_id: Id, remote_key: &str, session: &mut Option<Session>) -> ApiResult<()> {
    app.db.write(|tx| sweep(tx, project_id))?;

    let (waiting, structural) = app.read(|connection| {
        let waiting: Vec<(Id, i64, bool, bool)> = query_all(
            connection,
            "SELECT d.issue_id, d.serial, d.rank, d.placed FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.project_id = ?1 ORDER BY d.tried_at, d.since, d.issue_id",
            [project_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let mut sending = Vec::new();

        for (id, serial, rank, placed) in waiting {
            if rank || placed || has_something(connection, id)? {
                sending.push((id, serial, rank, placed));
            }
        }

        Ok((sending, structure::pending(connection, project_id)?))
    })?;

    // What turned out to have nothing for Jira. What changes from here on is marked again.
    app.db.write(|tx| {
        let marked: Vec<(Id, i64)> = query_all(
            tx,
            "SELECT d.issue_id, d.serial FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.project_id = ?1",
            [project_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        for (id, _) in marked {
            if !waiting.iter().any(|(sending, ..)| *sending == id) && !has_something(tx, id)? {
                tx.execute("DELETE FROM jira_dirty WHERE issue_id = ?1 AND rank = 0 AND placed = 0", [id])?;
                drop_stale_problems(tx, id)?;
            }
        }

        Ok(())
    })?;

    if waiting.is_empty() && !structural {
        return Ok(());
    }

    // A session kept from an earlier round is not used once the organization reaches its Jira
    // another way: connected to Atlassian since, say, or given another token.
    if structural || session.as_ref().is_some_and(|open| !open.client.still_current(app, open.org_id).unwrap_or(false)) {
        *session = None;
    }

    if session.is_none() {
        *session = Some(Session::open(app, project_id, remote_key)?);
    }

    let Some(open) = session.as_mut() else { return Ok(()) };
    let outcome = send(app, open, &waiting, structural);

    if outcome.is_err() {
        *session = None;
    }

    outcome
}

/// Sends the issues `waiting` one after another, and what is `structural` around them. Nothing more
/// goes to Jira once that is over (`refuse_if_over`: the organization, or the account of whoever
/// switched sending on, suspended meanwhile): what was not sent waits, marked as it was.
fn send(app: &App, session: &mut Session, waiting: &[(Id, i64, bool, bool)], structural: bool) -> ApiResult<()> {
    if structural {
        structure::push(app, &session.client, session.project_id, &mut session.structure)?;
    }

    for (issue_id, serial, rank, placed) in waiting {
        app.read(|connection| refuse_if_over(connection, session.project_id))?;

        match session.sync(app, *issue_id, *rank, *placed) {
            Ok(()) => {
                app.db.write(|tx| {
                    tx.execute("DELETE FROM jira_dirty WHERE issue_id = ?1 AND serial = ?2", (issue_id, serial))?;

                    Ok(())
                })?;
            }
            Err(error) => {
                let tried = hub_app::db::now_iso();

                app.db.write(|tx| {
                    tx.execute("UPDATE jira_dirty SET tried_at = ?2 WHERE issue_id = ?1", (issue_id, &tried))?;

                    Ok(())
                })?;

                // Something here went wrong with the one issue; the others are not held up by it.
                if about_this(error.code) {
                    app.write(Actor::system(LABEL), |tx| note_problem(tx, session.project_id, Some(*issue_id), "issue", &error.message))?;
                    continue;
                }

                return Err(error);
            }
        }
    }

    if structural {
        structure::push_completed(app, &session.client, session.project_id, &mut session.structure)?;
    }

    Ok(())
}

/// Brings what changed in Jira since the last import.
pub fn pull(app: &App, project_id: Id, remote_key: &str) -> ApiResult<()> {
    let request = request(app, project_id, remote_key)?;
    import::run_unattended(app, &request)?;

    let mut client = client::connect(app, request.admin.org)?;

    client.detect()?;
    pull_rest(app, &client, project_id, remote_key)
}

/// Brings what changed in Jira since the last import into a project whose changes do not go there
/// (TEAM-57), in the name of `reader`, as an import of it would: what is edited here is kept, and
/// so is the order of its issues. Only read: nothing here is ever sent, and nothing is read from
/// another site than the one it was imported from, whose project of that key is another one.
/// Whether it was read: not while an import of it waits or runs, nor once it was let go of.
pub fn pull_only(app: &App, project_id: Id, remote_key: &str) -> ApiResult<bool> {
    // An import of it that waits or runs reads it anyway, and the two would write over each other.
    // Asked while nothing can start reading it: an import that starts once this read is under way
    // waits for it (`import::spawn_then`), and one queued before it was asked keeps it from starting.
    let mut importing = false;
    // Let go of meanwhile: not tied to Jira again by this read.
    let still_tied = || {
        app.read(|connection| {
            importing = query_one(
                connection,
                "SELECT 1 FROM jira_job WHERE state IN ('queued', 'running') AND org_id = (SELECT org_id FROM project WHERE id = ?1)
                    AND (project_id = ?1 OR project_id IS NULL AND project_key = ?2 COLLATE NOCASE) LIMIT 1",
                (project_id, remote_key),
                |row| row.get::<_, i64>(0),
            )?
            .is_some();

            Ok(!importing
                && query_one(connection, "SELECT 1 FROM jira_project WHERE project_id = ?1 AND write_back = 0", [project_id], |row| row.get::<_, i64>(0))?.is_some())
        })
    };
    let reading = write_back::start_reading(project_id, still_tied)?;

    // It may have read past what a delivery spoke of: the round after asks again.
    if importing {
        app.db.write(|tx| Ok(tx.execute("UPDATE jira_project SET pull_wanted = 1 WHERE project_id = ?1", [project_id])?))?;

        return Ok(false);
    }

    let Some(_reading) = reading else { return Ok(false) };
    let (admin, came_from) = app.read(|connection| Ok((reader(connection, project_id)?, write_back::came_from(connection, project_id)?)))?;
    let mut client = client::connect(app, admin.org)?;

    client.detect()?;

    let came_from = came_from.trim().trim_end_matches('/');

    if came_from.is_empty() {
        return Err(ApiError::conflict("This project came from a file, so it is not read from Jira"));
    }

    if client::origin(came_from) != client::origin(client.site()) {
        let site = client.site();

        return Err(ApiError::conflict(format!("This project came from {came_from}, and the organization's Jira is now {site}; it is not read from another site")));
    }

    // Through the client whose site was checked. Not the order of the issues, which an import
    // leaves as it is here; the board and the backlog follow Jira only while changes go there.
    import::run_unattended_on(app, &request_as(admin, remote_key), &client)?;

    Ok(true)
}

/// What an import does not bring: the order of the issues, and the board and the backlog.
fn pull_rest(app: &App, client: &Client, project_id: Id, remote_key: &str) -> ApiResult<()> {
    // A Jira without ranks has no order to bring.
    match order::pull(app, client, project_id, remote_key) {
        Err(error) if about_this(error.code) => {}
        outcome => outcome?,
    }

    // Whatever Jira makes of that question, everything else is in step.
    let outcome = placement::pull(app, client, project_id, remote_key);

    match &outcome {
        // Nothing is wrong with the board: the organization's data can only be read by now.
        Err(error) if error.code == FROZEN => return outcome,
        Err(error) => tracing::warn!("the board and the backlog of {remote_key} could not be read from Jira: {}", error.message),
        Ok(()) => {}
    }

    app.write(Actor::system(LABEL), |tx| match &outcome {
        Ok(()) => clear_problem(tx, project_id, None, "board"),
        Err(error) => note_problem(tx, project_id, None, "board", &error.message),
    })
}

/// One round for every project whose changes go to Jira: what changed here goes there and, with
/// `pulling`, what changed there comes here. A tied project whose changes do not go to Jira is only
/// read, with `pulling` (TEAM-57). What stands in the way is written down.
pub fn round(app: &App, sessions: &mut HashMap<Id, Option<Session>>, pulling: &dyn Fn(Id) -> bool) -> ApiResult<()> {
    for (project_id, _, remote_key) in app.read(|connection| write_back::projects(app, connection))? {
        step(app, sessions, project_id, &remote_key, pulling(project_id))?;
    }

    for (project_id, _, remote_key) in app.read(|connection| write_back::read_only(app, connection))? {
        if pulling(project_id) {
            sessions.remove(&project_id);

            // What was not read leaves what the last read came to as it is.
            match pull_only(app, project_id, &remote_key) {
                Ok(false) => {}
                outcome => noted(app, project_id, outcome.map(|_| ()))?,
            }
        }
    }

    Ok(())
}

/// The same round for these projects only, reading Jira: one organization's own, when it asks
/// for one now. The changes of every other project wait for the worker.
pub fn round_of(app: &App, sessions: &mut HashMap<Id, Option<Session>>, project_ids: &[Id]) -> ApiResult<()> {
    for (project_id, _, remote_key) in app.read(|connection| write_back::projects(app, connection))? {
        if project_ids.contains(&project_id) {
            step(app, sessions, project_id, &remote_key, true)?;
        }
    }

    Ok(())
}

fn step(app: &App, sessions: &mut HashMap<Id, Option<Session>>, project_id: Id, remote_key: &str, pulls: bool) -> ApiResult<()> {
    let outcome = (if pulls { pull(app, project_id, remote_key) } else { Ok(()) })
        .and_then(|()| sync_project(app, project_id, remote_key, sessions.entry(project_id).or_default()));

    // All is well again only once Jira was read.
    if outcome.is_ok() && !pulls {
        return Ok(());
    }

    noted(app, project_id, outcome)
}

/// Writes down what a round that read the project from Jira came to: why it failed, or nothing. A
/// round that stopped because the organization's data can only be read now leaves no trace: nothing is
/// wrong with the project, which is read again once the organization works.
fn noted(app: &App, project_id: Id, outcome: ApiResult<()>) -> ApiResult<()> {
    let error = match outcome {
        Err(error) if error.code == FROZEN => return Ok(()),
        outcome => outcome.err().map(|error| error.message),
    };

    app.db.write(|tx| {
        tx.execute("UPDATE jira_project SET write_back_error = ?1 WHERE project_id = ?2 AND write_back_error IS NOT ?1", (&error, project_id))?;

        Ok(())
    })
}

/// The state both sides agree on of an issue just created in Jira from here: what it was created
/// with, `description` being the one sent as Jira's comes back. What was left empty here is
/// Jira's to fill, and the rest is yet to be sent.
pub fn created(connection: &Connection, issue_id: Id, fields: &[String], description: &str) -> ApiResult<Synced> {
    let first_status: Option<Id> = query_one(
        connection,
        "SELECT s.id FROM status s JOIN issue i ON i.project_id = s.project_id WHERE i.id = ?1 ORDER BY s.position, s.id LIMIT 1",
        [issue_id],
        |row| row.get(0),
    )?;
    let mut created = Synced::default();

    for (field, value) in snapshot(connection, issue_id)? {
        let empty = value.is_null() || value.as_array().is_some_and(Vec::is_empty) || (field == "status" && value.as_i64() == first_status);

        if fields.contains(&field) {
            let there = if field == "description" { json!(description) } else { value.clone() };

            created.remote.insert(field.clone(), there);
            created.local.insert(field, value);
        } else if empty || field == "priority" {
            // These have some value there from the first; the others have none, unless Jira gives one.
            let there = if ["status", "priority"].contains(&field.as_str()) { synced::initial() } else { value.clone() };

            created.remote.insert(field.clone(), there);
            created.local.insert(field, value);
        }
    }

    Ok(created)
}
