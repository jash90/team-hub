//! Proposals: what an agent would like to change. They are checked when they arrive, shown
//! to a person with a preview of their effect, and applied, through the ordinary services
//! and as the person who approved, only then.

use hub_app::services::outbox::News;
use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use hub_app::access::{project_access, project_access_by_id};
use hub_app::auth::acting_in;
use hub_app::app::{get_setting, set_setting};
use hub_app::db::{query_all, query_one};
use hub_app::services::account_deletion::{DELETED_NAME, THEIR_ORGS};
use hub_app::services::history::clean_date;
use hub_app::services::{org_deletion, orgs, sso};
use hub_app::services::issues;
use hub_app::services::projects::{load_transitions, strict_workflow};
use hub_app::services::users::user_name;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::diff::diff_lines;
use hub_core::text::{format_duration, parse_duration};
use hub_core::workflow::can_transition;
use hub_core::{double_option, priority_name, Id, IssuePatch, LinkType, NewIssue, TypeLevel, User};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::names;
use crate::runs::{self, RunRow, AI_LABEL};
use crate::types::{
    AgentEventKind, AgentFieldChange, AgentProposal, AgentProposalKind, AgentProposalPreview, AgentProposalState, AgentRunDetail, AgentRunState,
    AgentTrust,
};

const MAX_SUBTASKS: usize = 30;
/// The most issues one description turns into, its epic aside.
const MAX_NEW_ISSUES: usize = 20;
const MAX_NOTE: usize = 4_000;
const MAX_PULL_REQUEST_BODY: usize = 60_000;

#[derive(Debug, Deserialize, Serialize)]
struct CommentPayload {
    body: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct TransitionPayload {
    status: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct FieldsPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    priority: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    labels: Option<Vec<String>>,
    #[serde(deserialize_with = "double_option", skip_serializing_if = "Option::is_none")]
    points: Option<Option<f64>>,
    #[serde(deserialize_with = "double_option", skip_serializing_if = "Option::is_none")]
    assignee: Option<Option<String>>,
    #[serde(deserialize_with = "double_option", skip_serializing_if = "Option::is_none")]
    due_date: Option<Option<String>>,
}

#[derive(Debug, Deserialize, Serialize)]
struct SubtaskItem {
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct SubtasksPayload {
    items: Vec<SubtaskItem>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct IssuePayload {
    project_key: String,
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    issue_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_key: Option<String>,
}

/// One issue a description turns into, or the epic over them.
#[derive(Debug, Deserialize, Serialize)]
struct NewItem {
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    issue_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    priority: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    points: Option<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct NamedIssue {
    key: String,
    #[serde(default)]
    why: String,
}

/// New issues of the run's project: one, several, or an epic with issues under it. The
/// project is the run's, never the payload's, so that edit access and trust are checked there.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct IssuesPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    epic: Option<NewItem>,
    /// An existing epic of the project the issues go under, instead of a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_key: Option<String>,
    #[serde(default)]
    issues: Vec<NewItem>,
    /// Issues the epic (or the first new issue) is to be linked to as related.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    related: Vec<String>,
    /// Issues that may cover part of the same work, for the person to look at; not applied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    possible_duplicates: Vec<NamedIssue>,
}

#[derive(Debug, Deserialize, Serialize)]
struct PushPayload {
    branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    /// The commit that would be pushed: what the person approves, and no later one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct PullRequestPayload {
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
}

/// A branch name as it is shown: one line, no control characters, of a sane length.
fn branch_name(name: &str) -> ApiResult<String> {
    let name = name.trim();

    if name.is_empty() || name.chars().count() > 250 || name.chars().any(|character| character.is_control() || character.is_whitespace()) {
        return Err(ApiError::bad_request("That is not a branch name"));
    }

    Ok(name.to_string())
}

#[derive(Debug, Deserialize, Serialize)]
struct WorkPayload {
    spent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

fn parse<T: for<'de> Deserialize<'de>>(payload: &Value) -> ApiResult<T> {
    T::deserialize(payload).map_err(|error| ApiError::bad_request(format!("The proposal's payload is not what its kind takes: {error}")))
}

fn filled(text: &str, what: &str) -> ApiResult<String> {
    let text = text.trim();

    if text.is_empty() {
        return Err(ApiError::bad_request(format!("{what} is empty")));
    }

    Ok(text.to_string())
}

fn blank_as_none(text: &Option<Option<String>>) -> Option<Option<&str>> {
    text.as_ref().map(|text| text.as_deref().map(str::trim).filter(|text| !text.is_empty()))
}

/// The key of an epic of the project, as the tracker spells it.
pub fn epic_key(connection: &Connection, project_id: Id, key: &str) -> ApiResult<String> {
    query_one(
        connection,
        "SELECT i.key FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.key = ?1 COLLATE NOCASE AND i.project_id = ?2 AND t.level = 'epic'",
        (key.trim(), project_id),
        |row| row.get(0),
    )?
    .ok_or_else(|| ApiError::bad_request(format!("{} is not an epic of this project", key.trim())))
}

/// The key of an issue the person can see, as the tracker spells it.
/// The key of an issue of the project that the person can see, as the tracker spells it. Only
/// the run's own project: whoever can see the run sees what it names.
pub fn project_issue_key(connection: &Connection, person: &AuthUser, project_id: Id, key: &str) -> ApiResult<String> {
    let key = key.trim();
    let (id, _) = issues::issue_access(connection, person, key).map_err(|_| ApiError::bad_request(format!("{key} does not exist")))?;

    query_one(connection, "SELECT key FROM issue WHERE id = ?1 AND project_id = ?2", (id, project_id), |row| row.get(0))?
        .ok_or_else(|| ApiError::bad_request(format!("{key} is not an issue of this project")))
}

/// A new issue or epic as the tracker would take it: its type of the right level, its
/// priority by name, no blank labels.
fn new_item(connection: &Connection, project_id: Id, mut item: NewItem, epic: bool) -> ApiResult<NewItem> {
    item.summary = filled(&item.summary, if epic { "The epic's summary" } else { "An issue's summary" })?;
    item.description = item.description.map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
    item.labels = item.labels.iter().map(|label| label.trim().to_string()).filter(|label| !label.is_empty()).collect();
    item.labels.dedup();

    if let Some(name) = item.issue_type.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
        let (name, level): (String, String) =
            connection.query_row("SELECT name, level FROM issue_type WHERE id = ?1", [names::type_id(connection, project_id, name)?], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let wanted = if epic { "epic" } else { "standard" };

        if level != wanted {
            let valid: Vec<String> = query_all(
                connection,
                "SELECT name FROM issue_type WHERE project_id = ?1 AND level = ?2 ORDER BY position, id",
                (project_id, wanted),
                |row| row.get(0),
            )?;

            return Err(ApiError::bad_request(if epic {
                format!("{name} is not a type of epic (valid: {})", valid.join(", "))
            } else {
                format!("{name} is not a type of issue that goes under an epic (valid: {})", valid.join(", "))
            }));
        }

        item.issue_type = Some(name);
    } else {
        item.issue_type = None;
    }

    if let Some(priority) = &item.priority {
        item.priority = Some(json!(priority_name(names::priority(priority)?)));
    }

    if item.points.is_some_and(|points| !(0.0..=1000.0).contains(&points)) {
        return Err(ApiError::bad_request("Story points go from 0 to 1000"));
    }

    Ok(item)
}

/// The person a run was requested by, as a caller in the organization of the run's project:
/// proposals are checked against what they may do.
pub fn person(app: &App, connection: &Connection, row: &RunRow) -> ApiResult<AuthUser> {
    // With their role in the project's organization; somebody no longer in it is no longer active
    // there.
    let user = acting_in(connection, row.run.requested_by, orgs::project_org(connection, row.project_id)?)?
        .ok_or_else(|| ApiError::forbidden("The person who asked for this run is no longer active"))?;
    let let_in = format!("SELECT {} FROM agent_run r JOIN project p ON p.id = r.project_id WHERE r.id = ?1", sso::still_lets_in(app, "r", "asked_confined"));

    if row.confined && !connection.query_row(&let_in, [row.run.id], |row| row.get::<_, bool>(0))? {
        return Err(ApiError::forbidden("This run was asked for by somebody signed in through an identity provider that is no longer in use; start it again"));
    }

    Ok(user.through(crate::catalog::OWN_MODULE))
}

fn issue_level(connection: &Connection, issue_id: Id) -> ApiResult<String> {
    Ok(connection.query_row("SELECT t.level FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.id = ?1", [issue_id], |row| row.get(0))?)
}

/// The type a new issue gets when none is named: the one `create_issue` would choose.
fn default_type(connection: &Connection, project_id: Id, level: TypeLevel) -> ApiResult<Option<String>> {
    Ok(issues::default_type(connection, project_id, level)?.map(|(_, name)| name))
}

/// Checks a payload against the issue's project and returns it tidied: names as the tracker
/// spells them, blanks removed. Anything that could not be applied is refused here, with a
/// message the agent can act on.
fn check(app: &App, connection: &Connection, row: &RunRow, kind: AgentProposalKind, payload: &Value) -> ApiResult<Value> {
    Ok(match kind {
        AgentProposalKind::Comment => json!(CommentPayload { body: filled(&parse::<CommentPayload>(payload)?.body, "The comment")? }),
        AgentProposalKind::Transition => {
            let status_id = names::status_id(connection, row.project_id, &parse::<TransitionPayload>(payload)?.status)?;
            let status: String = connection.query_row("SELECT name FROM status WHERE id = ?1", [status_id], |row| row.get(0))?;

            json!(TransitionPayload { status })
        }
        AgentProposalKind::UpdateFields => {
            let mut fields: FieldsPayload = parse(payload)?;

            if let Some(summary) = &fields.summary {
                fields.summary = Some(filled(summary, "The summary")?);
            }

            if let Some(priority) = &fields.priority {
                fields.priority = Some(json!(priority_name(names::priority(priority)?)));
            }

            if let Some(points) = fields.points.flatten() {
                if !(0.0..=1000.0).contains(&points) {
                    return Err(ApiError::bad_request("Story points go from 0 to 1000"));
                }
            }

            let assignee = match blank_as_none(&fields.assignee) {
                Some(Some(name)) => {
                    let requester = person(app, connection, row)?;

                    Some(user_name(connection, Some(names::user_id(connection, &requester, name)?))?)
                }
                Some(None) => Some(None),
                None => None,
            };
            let due_date = blank_as_none(&fields.due_date).map(clean_date).transpose()?;
            fields.assignee = assignee;
            fields.due_date = due_date;

            let value = json!(fields);

            if value.as_object().is_none_or(|fields| fields.is_empty()) {
                return Err(ApiError::bad_request(
                    "The proposal changes no field (it may set summary, description, priority, labels, points, assignee, dueDate)",
                ));
            }

            value
        }
        AgentProposalKind::CreateSubtasks => {
            let mut subtasks: SubtasksPayload = parse(payload)?;

            if subtasks.items.is_empty() || subtasks.items.len() > MAX_SUBTASKS {
                return Err(ApiError::bad_request(format!("A breakdown has 1 to {MAX_SUBTASKS} items")));
            }

            if issue_level(connection, row.issue()?)? == "subtask" {
                return Err(ApiError::bad_request(format!("{} is a subtask itself and cannot have subtasks", row.key()?)));
            }

            for item in &mut subtasks.items {
                item.summary = filled(&item.summary, "A subtask's summary")?;
            }

            json!(subtasks)
        }
        AgentProposalKind::CreateIssue => {
            let mut issue: IssuePayload = parse(payload)?;
            let requester = person(app, connection, row)?;
            let access = project_access(connection, &requester, &issue.project_key)?;
            access.require_edit()?;
            issue.project_key = access.key.clone();
            issue.summary = filled(&issue.summary, "The summary")?;

            if let Some(name) = &issue.issue_type {
                names::type_id(connection, access.id, name)?;
            }

            if let Some(parent) = &issue.parent_key {
                issues::issue_id_by_key(connection, requester.org, parent)?
                    .ok_or_else(|| ApiError::bad_request(format!("{parent} does not exist")))?;
            }

            json!(issue)
        }
        AgentProposalKind::CreateIssues => {
            let wanted: IssuesPayload = parse(payload)?;
            let requester = person(app, connection, row)?;
            project_access_by_id(connection, &requester, row.project_id)?.require_edit()?;

            if wanted.epic.is_some() && wanted.parent_key.is_some() {
                return Err(ApiError::bad_request("Give either a new epic or parentKey, the key of an existing one, not both"));
            }

            if wanted.issues.len() > MAX_NEW_ISSUES || (wanted.issues.is_empty() && wanted.epic.is_none()) {
                return Err(ApiError::bad_request(format!("Propose 1 to {MAX_NEW_ISSUES} issues (none only with a new epic)")));
            }

            let mut related = Vec::new();

            for key in &wanted.related {
                let key = project_issue_key(connection, &requester, row.project_id, key)?;

                if !related.contains(&key) {
                    related.push(key);
                }
            }

            json!(IssuesPayload {
                epic: wanted.epic.map(|epic| new_item(connection, row.project_id, epic, true)).transpose()?,
                parent_key: wanted.parent_key.as_deref().map(|key| epic_key(connection, row.project_id, key)).transpose()?,
                issues: wanted.issues.into_iter().map(|item| new_item(connection, row.project_id, item, false)).collect::<ApiResult<_>>()?,
                related,
                possible_duplicates: wanted
                    .possible_duplicates
                    .into_iter()
                    .map(|named| Ok(NamedIssue {
                        key: project_issue_key(connection, &requester, row.project_id, &named.key)?,
                        why: named.why.trim().to_string()
                    }))
                    .collect::<ApiResult<_>>()?,
            })
        }
        AgentProposalKind::LogWork => {
            let work: WorkPayload = parse(payload)?;
            let minutes = parse_duration(&work.spent)
                .filter(|minutes| *minutes > 0)
                .ok_or_else(|| ApiError::bad_request("Time spent looks like \"1h 30m\""))?;

            json!(WorkPayload { spent: format_duration(minutes), note: work.note })
        }
        AgentProposalKind::Push => {
            let push: PushPayload = parse(payload)?;
            let note = push.note.as_deref().map(str::trim).filter(|note| !note.is_empty());

            if note.is_some_and(|note| note.len() > MAX_NOTE) {
                return Err(ApiError::bad_request("The note is too long"));
            }

            let commit = push.commit.as_deref().map(str::trim).filter(|commit| !commit.is_empty());

            if commit.is_some_and(|commit| !(7..=64).contains(&commit.len()) || !commit.chars().all(|character| character.is_ascii_hexdigit())) {
                return Err(ApiError::bad_request("A commit is named by its hexadecimal id"));
            }

            json!(PushPayload { branch: branch_name(&push.branch)?, note: note.map(String::from), commit: commit.map(String::from) })
        }
        AgentProposalKind::PullRequest => {
            let pull: PullRequestPayload = parse(payload)?;

            if pull.body.len() > MAX_PULL_REQUEST_BODY {
                return Err(ApiError::bad_request("The description of the pull request is too long"));
            }

            json!(PullRequestPayload {
                title: filled(&pull.title, "The title of the pull request")?,
                body: pull.body.trim().to_string(),
                head: pull.head.as_deref().map(branch_name).transpose()?,
                base: pull.base.as_deref().map(branch_name).transpose()?,
            })
        }
    })
}

fn change(field: &str, before: Option<String>, after: Option<String>) -> Option<AgentFieldChange> {
    (before != after).then(|| AgentFieldChange { field: field.to_string(), before, after })
}

/// What the proposal would do to the issue as it is now.
fn preview(connection: &Connection, row: &RunRow, kind: AgentProposalKind, payload: &Value) -> ApiResult<AgentProposalPreview> {
    let mut preview = AgentProposalPreview::default();

    match kind {
        AgentProposalKind::Transition => {
            let wanted: TransitionPayload = parse(payload)?;
            let (current, name): (Id, String) = connection.query_row(
                "SELECT s.id, s.name FROM issue i JOIN status s ON s.id = i.status_id WHERE i.id = ?1",
                [row.issue()?],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let target = names::status_id(connection, row.project_id, &wanted.status)?;

            preview.allowed =
                Some(can_transition(strict_workflow(connection, row.project_id)?, &load_transitions(connection, row.project_id)?, current, target));
            preview.changes.extend(change("status", Some(name), Some(wanted.status)));
        }
        AgentProposalKind::UpdateFields => {
            let fields: FieldsPayload = parse(payload)?;
            let (summary, description, priority, points, assignee, due_date): (String, String, i64, Option<f64>, Option<Id>, Option<String>) =
                connection.query_row(
                    "SELECT summary, description, priority, points, assignee_id, due_date FROM issue WHERE id = ?1",
                    [row.issue()?],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
                )?;
            let labels: Vec<String> =
                query_all(connection, "SELECT label FROM issue_label WHERE issue_id = ?1 ORDER BY label COLLATE NOCASE", [row.issue()?], |row| {
                    row.get(0)
                })?;
            let number = |points: Option<f64>| points.map(|points| points.to_string());

            if let Some(after) = fields.summary {
                preview.changes.extend(change("summary", Some(summary), Some(after)));
            }

            if let Some(after) = fields.priority.as_ref().and_then(Value::as_str) {
                preview.changes.extend(change("priority", Some(priority_name(priority).to_string()), Some(after.to_string())));
            }

            if let Some(after) = fields.labels {
                preview.changes.extend(change(
                    "labels",
                    Some(labels.join(", ")).filter(|text| !text.is_empty()),
                    Some(after.join(", ")).filter(|text| !text.is_empty()),
                ));
            }

            if let Some(after) = fields.points {
                preview.changes.extend(change("points", number(points), number(after)));
            }

            if let Some(after) = fields.assignee {
                preview.changes.extend(change("assignee", user_name(connection, assignee)?, after));
            }

            if let Some(after) = fields.due_date {
                preview.changes.extend(change("dueDate", due_date, after));
            }

            if let Some(after) = fields.description.filter(|after| *after != description) {
                preview.description_diff = Some(diff_lines(&description, &after).into_iter().map(Into::into).collect());
            }
        }
        AgentProposalKind::CreateSubtasks => {
            let level = if issue_level(connection, row.issue()?)? == "epic" { TypeLevel::Standard } else { TypeLevel::Subtask };
            preview.issue_type = default_type(connection, row.project_id, level)?;
        }
        AgentProposalKind::CreateIssue => {
            let issue: IssuePayload = parse(payload)?;
            let project_id: Option<Id> = query_one(
                connection,
                "SELECT id FROM project WHERE key = ?1 COLLATE NOCASE AND org_id = ?2",
                (&issue.project_key, orgs::project_org(connection, row.project_id)?),
                |row| row.get(0),
            )?;

            preview.issue_type = match (issue.issue_type, project_id) {
                (Some(name), _) => Some(name),
                (None, Some(project_id)) => default_type(connection, project_id, TypeLevel::Standard)?,
                (None, None) => None,
            };
        }
        AgentProposalKind::CreateIssues => {
            let wanted: IssuesPayload = parse(payload)?;

            match wanted.epic {
                Some(epic) => {
                    preview.issue_type = match epic.issue_type {
                        Some(name) => Some(name),
                        None => default_type(connection, row.project_id, TypeLevel::Epic)?,
                    };
                    preview.child_type = default_type(connection, row.project_id, TypeLevel::Standard)?;
                }
                None => preview.issue_type = default_type(connection, row.project_id, TypeLevel::Standard)?,
            }
        }
        AgentProposalKind::Comment | AgentProposalKind::LogWork | AgentProposalKind::Push | AgentProposalKind::PullRequest => {}
    }

    Ok(preview)
}

/// Carries a proposal out inside the approver's transaction, and says what came of it.
fn apply(tx: &Tx, approver: &AuthUser, row: &RunRow, kind: AgentProposalKind, payload: &Value) -> ApiResult<Value> {
    // Every kind but create_issue and create_issues acts on the run's issue.
    let issue_id = || row.issue();

    Ok(match kind {
        AgentProposalKind::Comment => json!({ "commentId": issues::add_comment(tx, issue_id()?, &parse::<CommentPayload>(payload)?.body)?.id }),
        AgentProposalKind::Transition => {
            let status_id = names::status_id(tx, row.project_id, &parse::<TransitionPayload>(payload)?.status)?;

            json!({ "changed": issues::update_issue(tx, issue_id()?, &IssuePatch { status_id: Some(status_id), ..Default::default() })? })
        }
        AgentProposalKind::UpdateFields => {
            let fields: FieldsPayload = parse(payload)?;
            let before: String = tx.query_row("SELECT description FROM issue WHERE id = ?1", [issue_id()?], |row| row.get(0))?;
            let patch = IssuePatch {
                summary: fields.summary.clone(),
                description: fields.description.clone(),
                priority: fields.priority.as_ref().map(names::priority).transpose()?,
                labels: fields.labels.clone(),
                points: fields.points,
                assignee_id: match blank_as_none(&fields.assignee) {
                    Some(Some(name)) => Some(Some(names::user_id(tx, approver, name)?)),
                    Some(None) => Some(None),
                    None => None,
                },
                due_date: fields.due_date.clone(),
                ..Default::default()
            };
            let changed = issues::update_issue(tx, issue_id()?, &patch)?;

            // The issue's history keeps only the start of an old description, so the whole
            // text stays here, where it can be read and put back.
            if changed.contains(&"description") {
                json!({ "changed": changed, "previousDescription": before })
            } else {
                json!({ "changed": changed })
            }
        }
        AgentProposalKind::CreateSubtasks => {
            let subtasks: SubtasksPayload = parse(payload)?;
            // Subtasks belong to their parent's sprint, as long as that sprint can still take issues.
            let sprint: Option<Id> = query_one(
                tx,
                "SELECT s.id FROM issue i JOIN sprint s ON s.id = i.sprint_id WHERE i.id = ?1 AND s.state != 'closed'",
                [issue_id()?],
                |row| row.get(0),
            )?;
            let mut keys = Vec::new();

            for item in subtasks.items {
                let fields = IssuePatch {
                    summary: Some(item.summary),
                    description: item.description,
                    parent_key: Some(Some(row.key()?.to_string())),
                    sprint_id: sprint.map(Some),
                    ..Default::default()
                };
                let id =
                    issues::create_issue(tx, orgs::project_org(tx, row.project_id)?, &NewIssue { project_key: row.run.project_key.clone(), fields })?;

                keys.push(tx.query_row("SELECT key FROM issue WHERE id = ?1", [id], |row| row.get::<_, String>(0))?);
            }

            json!({ "keys": keys })
        }
        AgentProposalKind::CreateIssue => {
            let issue: IssuePayload = parse(payload)?;
            let access = project_access(tx, approver, &issue.project_key)?;
            access.require_edit()?;
            let fields = IssuePatch {
                summary: Some(issue.summary),
                description: issue.description,
                type_id: issue.issue_type.as_deref().map(|name| names::type_id(tx, access.id, name)).transpose()?,
                parent_key: issue.parent_key.map(Some),
                ..Default::default()
            };
            let id = issues::create_issue(tx, approver.org, &NewIssue { project_key: access.key, fields })?;

            json!({ "key": tx.query_row("SELECT key FROM issue WHERE id = ?1", [id], |row| row.get::<_, String>(0))? })
        }
        AgentProposalKind::CreateIssues => {
            let wanted: IssuesPayload = parse(payload)?;

            if row.issue_id.is_some() {
                return Err(ApiError::conflict("This run has already made its issues"));
            }

            let create = |item: NewItem, type_id: Option<Id>, parent_key: Option<&str>| -> ApiResult<(Id, String)> {
                let fields = IssuePatch {
                    summary: Some(item.summary),
                    description: item.description,
                    type_id: match type_id {
                        Some(type_id) => Some(type_id),
                        None => item.issue_type.as_deref().map(|name| names::type_id(tx, row.project_id, name)).transpose()?,
                    },
                    priority: item.priority.as_ref().map(names::priority).transpose()?,
                    labels: (!item.labels.is_empty()).then_some(item.labels),
                    points: item.points.map(Some),
                    parent_key: parent_key.map(|key| Some(key.to_string())),
                    ..Default::default()
                };
                let id =
                    issues::create_issue(tx, orgs::project_org(tx, row.project_id)?, &NewIssue { project_key: row.run.project_key.clone(), fields })?;

                Ok((id, tx.query_row("SELECT key FROM issue WHERE id = ?1", [id], |row| row.get(0))?))
            };
            // The epic first: what is made under it names it as its parent.
            let epic = match wanted.epic {
                Some(epic) => {
                    let type_id = match &epic.issue_type {
                        Some(name) => names::type_id(tx, row.project_id, name)?,
                        None => query_one(
                            tx,
                            "SELECT id FROM issue_type WHERE project_id = ?1 AND level = 'epic' ORDER BY position, id LIMIT 1",
                            [row.project_id],
                            |row| row.get(0),
                        )?
                        .ok_or_else(|| ApiError::conflict("The project has no type of epic"))?,
                    };

                    Some(create(epic, Some(type_id), None)?)
                }
                None => None,
            };
            let parent = epic.as_ref().map(|(_, key)| key.clone()).or(wanted.parent_key);
            let mut made = Vec::new();

            for item in wanted.issues {
                made.push(create(item, None, parent.as_deref())?);
            }

            // What is related hangs on the new epic, or on the first new issue.
            if let Some((source, _)) = epic.as_ref().or(made.first()) {
                for key in &wanted.related {
                    issues::add_link(tx, approver, *source, LinkType::Relates, key)?;
                }
            }

            // The run now belongs to what it made: the new epic, the chosen one, or the first issue.
            let pinned = match (&epic, &parent) {
                (Some((id, _)), _) => Some(*id),
                (None, Some(key)) => issues::issue_id_by_key(tx, approver.org, key)?.map(|(id, _)| id),
                (None, None) => made.first().map(|(id, _)| *id),
            };
            tx.execute("UPDATE agent_run SET issue_id = ?1 WHERE id = ?2", (pinned, row.run.id))?;

            let keys: Vec<&String> = made.iter().map(|(_, key)| key).collect();

            match &epic {
                Some((_, key)) => json!({ "keys": keys, "epicKey": key }),
                None => json!({ "keys": keys }),
            }
        }
        AgentProposalKind::LogWork => {
            let work: WorkPayload = parse(payload)?;
            let minutes = parse_duration(&work.spent).ok_or_else(|| ApiError::bad_request("Time spent looks like \"1h 30m\""))?;

            json!({ "worklogId": issues::add_worklog(tx, issue_id()?, minutes, None, work.note.as_deref().unwrap_or(""))?.id })
        }
        AgentProposalKind::Push | AgentProposalKind::PullRequest => {
            return Err(ApiError::conflict("This is decided in the runner's app, where the changes can be looked at first"));
        }
    })
}

struct Stored {
    proposal: AgentProposal,
    preview: Option<String>,
}

fn stored(connection: &Connection, condition: &str, id: Id) -> ApiResult<Vec<Stored>> {
    query_all(
        connection,
        &format!("SELECT id, run_id, kind, payload, state, decided_by, decided_at, note, result, preview FROM agent_proposal WHERE {condition} ORDER BY id"),
        [id],
        |row| {
            let kind: String = row.get(2)?;
            let payload: String = row.get(3)?;
            let state: String = row.get(4)?;
            let result: Option<String> = row.get(8)?;

            Ok(Stored {
                proposal: AgentProposal {
                    id: row.get(0)?,
                    run_id: row.get(1)?,
                    kind: AgentProposalKind::parse(&kind).unwrap_or(AgentProposalKind::Comment),
                    payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                    state: AgentProposalState::parse(&state).unwrap_or(AgentProposalState::Failed),
                    decided_by: row.get(5)?,
                    decided_at: row.get(6)?,
                    note: row.get(7)?,
                    result: result.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null),
                    preview: None,
                },
                preview: row.get(9)?,
            })
        },
    )
}

/// An undecided proposal is previewed against the issue as it is now; a decided one keeps
/// the picture it was decided on.
fn with_preview(connection: &Connection, row: &RunRow, stored: Stored) -> AgentProposal {
    let mut proposal = stored.proposal;
    let kept = stored.preview.and_then(|text| serde_json::from_str(&text).ok());

    proposal.preview = match proposal.state {
        AgentProposalState::Pending => preview(connection, row, proposal.kind, &proposal.payload).ok().or(kept),
        _ => kept,
    };

    proposal
}

pub fn list(connection: &Connection, row: &RunRow) -> ApiResult<Vec<AgentProposal>> {
    Ok(stored(connection, "run_id = ?1", row.run.id)?.into_iter().map(|stored| with_preview(connection, row, stored)).collect())
}

/// Puts `DELETED_NAME` where a proposal to change who an issue is assigned to names `person`, whose
/// account is being deleted: as the one proposed, as the one the issue had, and among the people there
/// were when it could not be applied. Only the name tells whose it is (`THEIR_ORGS`).
pub fn forget_name(tx: &Tx, person: &User) -> ApiResult<()> {
    let found: Vec<(Id, String, Option<String>, Option<String>)> = query_all(
        tx,
        &format!(
            "SELECT a.id, a.payload, a.preview, a.note FROM agent_proposal a JOIN agent_run r ON r.id = a.run_id JOIN project p ON p.id = r.project_id
             WHERE a.kind = 'update_fields' AND p.org_id IN ({THEIR_ORGS}) AND (instr(a.payload, ?2) > 0 OR instr(a.preview, ?2) > 0 OR instr(a.note, ?3) > 0)"
        ),
        (person.id, json!(person.name).to_string(), &person.name),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let rename = |value: Option<&mut Value>| {
        if let Some(value) = value.filter(|value| **value == json!(person.name)) {
            *value = json!(DELETED_NAME);
        }
    };

    for (id, payload, preview, note) in found {
        let mut payload: Value = serde_json::from_str(&payload)?;
        rename(payload.get_mut("assignee"));
        let mut preview: Option<Value> = preview.map(|preview| serde_json::from_str(&preview)).transpose()?;
        let changes = preview.as_mut().and_then(|preview| preview.get_mut("changes")).and_then(Value::as_array_mut);

        for change in changes.into_iter().flatten().filter(|change| change["field"] == "assignee") {
            rename(change.get_mut("before"));
            rename(change.get_mut("after"));
        }

        // What a person wrote about their decision is theirs.
        let note = note.map(|note| if note.starts_with("Unknown person ") { names::rename(&note, &person.name, DELETED_NAME) } else { note });

        tx.execute(
            "UPDATE agent_proposal SET payload = ?2, preview = ?3, note = ?4 WHERE id = ?1",
            (id, payload.to_string(), preview.map(|preview| preview.to_string()), note),
        )?;
    }

    Ok(())
}

pub fn reject_pending(tx: &Tx, run_id: Id, note: &str) -> ApiResult<()> {
    tx.execute(
        "UPDATE agent_proposal SET state = 'rejected', note = ?1, decided_at = ?2 WHERE run_id = ?3 AND state = 'pending'",
        (note, &tx.now, run_id),
    )?;

    Ok(())
}

fn trust_setting(project_id: Id) -> String {
    format!("agents:trust:{project_id}")
}

pub fn forget_trust(connection: &Connection, project_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM setting WHERE key = ?1", [trust_setting(project_id)])?;

    Ok(())
}

/// The proposal kinds this project applies without waiting for a person. None by default.
pub fn trust(connection: &Connection, project_id: Id) -> ApiResult<AgentTrust> {
    let kinds: Vec<String> = get_setting(connection, &trust_setting(project_id))?.unwrap_or_default();

    Ok(AgentTrust { kinds: kinds.iter().filter_map(|kind| AgentProposalKind::parse(kind)).collect() })
}

pub fn set_trust(connection: &Connection, project_id: Id, trust: &AgentTrust) -> ApiResult<()> {
    // What leaves a person's computer, and a whole set of new issues, is never trusted in advance.
    let kinds: Vec<&str> =
        AgentProposalKind::ALL.iter().filter(|kind| trust.kinds.contains(kind) && kind.trustable()).map(|kind| kind.as_str()).collect();

    set_setting(connection, &trust_setting(project_id), &kinds)
}

fn kind_words(kind: AgentProposalKind) -> &'static str {
    match kind {
        AgentProposalKind::Comment => "a comment",
        AgentProposalKind::Transition => "a change of status",
        AgentProposalKind::UpdateFields => "changes to the issue's fields",
        AgentProposalKind::CreateSubtasks => "subtasks",
        AgentProposalKind::CreateIssue => "a new issue",
        AgentProposalKind::CreateIssues => "new issues",
        AgentProposalKind::LogWork => "a work log",
        AgentProposalKind::Push => "pushing the branch",
        AgentProposalKind::PullRequest => "opening a pull request",
    }
}

/// Records a proposal for the run in `tx`. It is refused, with the reason, when it could not
/// be applied as it stands.
pub fn add(tx: &Tx, row: &RunRow, kind: AgentProposalKind, payload: &Value) -> ApiResult<Id> {
    if kind.decided_by_runner() && (row.on_server() || row.run.runner_id.is_none()) {
        return Err(ApiError::bad_request("Only a runner that has the code can propose a push or a pull request"));
    }

    match (kind, row.issue_id) {
        (AgentProposalKind::CreateIssues, Some(_)) => {
            return Err(ApiError::bad_request("New issues from a description are proposed only by a run that has no issue yet"));
        }
        (AgentProposalKind::CreateIssues, None) | (_, Some(_)) => {}
        (_, None) => return Err(ApiError::bad_request("A run without an issue can only propose new issues")),
    }

    let payload = check(tx.app(), tx, row, kind, payload)?;
    let preview = preview(tx, row, kind, &payload)?;

    tx.execute(
        "INSERT INTO agent_proposal (run_id, kind, payload, preview, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        (row.run.id, kind.as_str(), payload.to_string(), serde_json::to_string(&preview)?, &tx.now),
    )?;
    let id = tx.last_insert_rowid();

    // A runner elsewhere now waits for the decision; the server's own run says so when it is through.
    if !row.on_server() && !row.run.state.is_finished() {
        tx.execute("UPDATE agent_run SET state = 'waiting' WHERE id = ?1", [row.run.id])?;
    }

    runs::add_event(tx, row.run.id, AgentEventKind::Tool, &format!("Proposed {}", kind_words(kind)), Some(&json!({ "proposalId": id })), None)?;
    runs::tell_requester(tx, row, &format!("the agent proposes {}", kind_words(kind)), News { topic: "proposes", excerpt: "" })?;
    runs::announce(tx, row.run.id)?;

    Ok(id)
}

/// Records a proposal and, when the project trusts its kind, applies it at once on behalf
/// of the person who asked for the run. In an organization that is to be deleted (TEAM-63) or is
/// suspended (TEAM-178) nothing is applied: the proposal waits for a person, who can decide it only
/// once the deletion is taken back or the organization restored.
pub fn submit(app: &App, actor: Actor, run_id: Id, kind: AgentProposalKind, payload: &Value) -> ApiResult<AgentProposal> {
    let (id, row, trusted) = app.write(actor, |tx| {
        let row = runs::load(tx, run_id)?;
        let id = add(tx, &row, kind, payload)?;
        let org_id: Id = tx.query_row("SELECT org_id FROM project WHERE id = ?1", [row.project_id], |row| row.get(0))?;
        let trusted = kind.trustable()
            && trust(tx, row.project_id)?.kinds.contains(&kind)
            && crate::verification::request(tx, run_id)?.is_none()
            && !org_deletion::is_frozen(tx, org_id)?;

        Ok((id, row, trusted))
    })?;

    if trusted {
        let requester = app.read(|connection| person(app, connection, &row));
        let decision = Decision { approve: true, note: Some("Applied at once: the project trusts this kind of proposal".to_string()), payload: None };

        match requester {
            Ok(requester) => {
                decide(app, &requester, id, &decision)?;
            }
            Err(error) => tracing::warn!("proposal {id} was not applied at once: {}", error.message),
        }
    }

    app.read(|connection| {
        let row = runs::load(connection, run_id)?;

        stored(connection, "id = ?1", id)?.pop().map(|stored| with_preview(connection, &row, stored)).ok_or_else(|| ApiError::not_found("Proposal"))
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Decision {
    pub approve: bool,
    pub note: Option<String>,
    /// The proposal as the person edited it before approving (not in the contract; optional).
    pub payload: Option<Value>,
}

fn decided(
    tx: &Tx,
    row: &RunRow,
    proposal: &AgentProposal,
    state: AgentProposalState,
    note: Option<&str>,
    result: Option<&Value>,
    words: &str,
) -> ApiResult<()> {
    tx.execute(
        "UPDATE agent_proposal SET state = ?1, decided_by = ?2, decided_at = ?3, note = ?4, result = ?5 WHERE id = ?6",
        (state.as_str(), tx.actor.user_id, &tx.now, note, result.map(Value::to_string), proposal.id),
    )?;
    runs::add_event(tx, row.run.id, AgentEventKind::Status, words, Some(&json!({ "proposalId": proposal.id, "state": state })), tx.actor.user_id)?;
    runs::settle(tx, row.run.id)?;

    runs::announce(tx, row.run.id)
}

/// Proposals being decided now, by database. Approving one in a project whose keys another
/// system gives creates its issues there before the decision is stored here; a second decision
/// at the same time would create them there once more, so it is refused until the first is done.
static DECIDING: LazyLock<Mutex<HashSet<(PathBuf, Id)>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// The hold on a proposal while one decision on it is made; let go when dropped.
struct Deciding((PathBuf, Id));

impl Deciding {
    fn hold(app: &App, id: Id) -> ApiResult<Self> {
        let held = (app.config.database_path(), id);

        if !DECIDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(held.clone()) {
            return Err(ApiError::conflict("This proposal is being decided by someone else"));
        }

        Ok(Self(held))
    }
}

impl Drop for Deciding {
    fn drop(&mut self) {
        DECIDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.0);
    }
}

/// A person's decision on a proposal. Approving applies it as that person, labelled as the
/// agent's work in the history; if it cannot be applied, nothing changes and the proposal
/// is marked failed with the reason.
pub fn decide(app: &App, user: &AuthUser, id: Id, decision: &Decision) -> ApiResult<AgentRunDetail> {
    let _held = Deciding::hold(app, id)?;
    let actor = || Actor::user_via(user.id, AI_LABEL);
    let note = decision.note.as_deref().map(str::trim).filter(|note| !note.is_empty());
    let applying = Cell::new(false);
    let found = Cell::new(None);

    let outcome = app.write_creating(actor(), |tx| {
        // The closure runs twice when another system gives the keys; only the last pass counts.
        applying.set(false);
        let proposal = stored(tx, "id = ?1", id)?.pop().ok_or_else(|| ApiError::not_found("Proposal"))?.proposal;
        let (row, access) = runs::run_access(tx, user, proposal.run_id).map_err(|_| ApiError::not_found("Proposal"))?;
        access.require_edit()?;
        found.set(Some(row.run.id));

        if proposal.state != AgentProposalState::Pending {
            return Err(ApiError::conflict("This proposal has already been decided"));
        }

        if row.run.state == AgentRunState::Cancelled {
            return Err(ApiError::conflict("The run was cancelled"));
        }

        if proposal.kind.decided_by_runner() {
            if row.run.runner_interactive {
                return Err(ApiError::conflict("This is decided in the runner's app, where the changes can be looked at first"));
            }

            // Nobody is at this runner: the decision is made here, and the runner carries it
            // out and says how it went (`report`). Nothing is applied on the server.
            if decision.approve {
                let words = format!("Approved: {}; the runner carries it out", kind_words(proposal.kind));

                return decided(tx, &row, &proposal, AgentProposalState::Approved, note, None, &words);
            }
        }

        if !decision.approve {
            return decided(tx, &row, &proposal, AgentProposalState::Rejected, note, None, &format!("Rejected: {}", kind_words(proposal.kind)));
        }

        let payload = match &decision.payload {
            Some(edited) => check(tx.app(), tx, &row, proposal.kind, edited)?,
            None => proposal.payload.clone(),
        };
        let preview = preview(tx, &row, proposal.kind, &payload)?;

        tx.execute(
            "UPDATE agent_proposal SET payload = ?1, preview = ?2 WHERE id = ?3",
            (payload.to_string(), serde_json::to_string(&preview)?, id),
        )?;
        applying.set(true);
        let result = apply(tx, user, &row, proposal.kind, &payload)?;

        decided(tx, &row, &proposal, AgentProposalState::Approved, note, Some(&result), &format!("Approved: {}", kind_words(proposal.kind)))
    });

    match (outcome, found.get()) {
        (Ok(()), Some(run_id)) => app.read(|connection| runs::detail(connection, run_id)),
        // The transaction that tried to apply it was rolled back whole; this one records why.
        (Err(error), Some(run_id)) if applying.get() => app.write(actor(), |tx| {
            let proposal = stored(tx, "id = ?1", id)?.pop().ok_or_else(|| ApiError::not_found("Proposal"))?.proposal;

            // Someone else decided it meanwhile, or the run was cancelled: that stands.
            if proposal.state != AgentProposalState::Pending {
                return Err(error);
            }

            let row = runs::load(tx, run_id)?;

            decided(
                tx,
                &row,
                &proposal,
                AgentProposalState::Failed,
                Some(&error.message),
                None,
                &format!("Could not apply {}: {}", kind_words(proposal.kind), error.message),
            )?;

            runs::detail(tx, run_id)
        }),
        (Err(error), _) => Err(error),
        (Ok(()), None) => Err(ApiError::not_found("Proposal")),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Settlement {
    pub approve: bool,
    pub note: Option<String>,
    /// What came of it: `{ commit }` for a push, `{ url }` for a pull request.
    #[serde(default)]
    pub result: Value,
}

/// The runner says how a proposal it decides itself went: the person looked at the changes
/// in the runner's app and pushed, opened the pull request, or declined. Recorded as that
/// person's decision; nothing is applied here.
pub fn settle(tx: &Tx, user: &AuthUser, id: Id, settlement: &Settlement) -> ApiResult<AgentRunDetail> {
    let proposal = stored(tx, "id = ?1", id)?.pop().ok_or_else(|| ApiError::not_found("Proposal"))?.proposal;
    // Like the run's branch, how it went may be said after the run has ended.
    let row = runs::holder(tx, user, proposal.run_id)?;

    if !row.run.runner_interactive {
        return Err(ApiError::conflict("Nobody is at this runner; its pushes and pull requests are decided on the web"));
    }

    if !proposal.kind.decided_by_runner() {
        return Err(ApiError::bad_request("A person decides this proposal here; a runner cannot settle it"));
    }

    if proposal.state != AgentProposalState::Pending {
        return Err(ApiError::conflict("This proposal has already been decided"));
    }

    if settlement.result.to_string().len() > MAX_NOTE {
        return Err(ApiError::bad_request("The result is too long"));
    }

    let note = settlement.note.as_deref().map(str::trim).filter(|note| !note.is_empty());
    let (state, words) = if settlement.approve {
        (AgentProposalState::Approved, format!("Done in the runner's app: {}", kind_words(proposal.kind)))
    } else {
        (AgentProposalState::Rejected, format!("Declined in the runner's app: {}", kind_words(proposal.kind)))
    };

    decided(tx, &row, &proposal, state, note, settlement.approve.then_some(&settlement.result), &words)?;

    runs::detail(tx, row.run.id)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Report {
    /// What came of it: `{ commit }` for a push, `{ url }` for a pull request.
    #[serde(default)]
    pub result: Value,
    /// Why it could not be done.
    pub error: Option<String>,
}

/// A runner with nobody at it says how a push or a pull request that was approved on the
/// web went. With an error the proposal is marked failed, so the person sees it was not done.
pub fn report(tx: &Tx, user: &AuthUser, id: Id, report: &Report) -> ApiResult<AgentRunDetail> {
    let proposal = stored(tx, "id = ?1", id)?.pop().ok_or_else(|| ApiError::not_found("Proposal"))?.proposal;
    let row = runs::holder(tx, user, proposal.run_id)?;

    if !proposal.kind.decided_by_runner() || row.run.runner_interactive {
        return Err(ApiError::bad_request("Only a push or a pull request approved on the web is reported this way"));
    }

    if proposal.state != AgentProposalState::Approved || !proposal.result.is_null() {
        return Err(ApiError::conflict("This proposal is not waiting to be carried out"));
    }

    let error = report.error.as_deref().map(str::trim).filter(|error| !error.is_empty());

    if report.result.to_string().len() > MAX_NOTE || error.is_some_and(|error| error.len() > MAX_NOTE) {
        return Err(ApiError::bad_request("The result is too long"));
    }

    match error {
        Some(error) => {
            tx.execute("UPDATE agent_proposal SET state = 'failed', note = ?1 WHERE id = ?2", (error, id))?;
            runs::add_event(
                tx,
                row.run.id,
                AgentEventKind::Error,
                &format!("Could not carry out {}: {error}", kind_words(proposal.kind)),
                Some(&json!({ "proposalId": id, "state": "failed" })),
                None,
            )?;
        }
        None if report.result.is_null() => return Err(ApiError::bad_request("Say what came of it, or why it could not be done")),
        None => {
            tx.execute("UPDATE agent_proposal SET result = ?1 WHERE id = ?2", (report.result.to_string(), id))?;

            if let (AgentProposalKind::PullRequest, Some(url)) = (proposal.kind, report.result["url"].as_str()) {
                if url.starts_with("https://") || url.starts_with("http://") {
                    tx.execute("UPDATE agent_run SET pull_request_url = ?1 WHERE id = ?2", (url, row.run.id))?;
                }
            }

            runs::add_event(
                tx,
                row.run.id,
                AgentEventKind::Status,
                &format!("Carried out: {}", kind_words(proposal.kind)),
                Some(&json!({ "proposalId": id, "state": "approved" })),
                None,
            )?;
        }
    }

    runs::announce(tx, row.run.id)?;

    runs::detail(tx, row.run.id)
}
