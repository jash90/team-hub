//! Reading and saving rules. A save checks what it was given against the project as it is now,
//! and makes whoever saves the person the rule acts with the rights of.

use axum::http::StatusCode;
use hub_app::access::{project_access_by_id, ProjectAccess};
use hub_app::db::{query_all, query_one};
use hub_app::services::audit::{self, Target};
use hub_app::services::issues::{clean_labels, clean_priority, require_user, status_category};
use hub_app::services::search;
use hub_app::{ApiError, ApiResult, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use rusqlite::types::Type;
use rusqlite::{Connection, Row};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::types::{AutomationAction, AutomationRule, AutomationRuleInput, AutomationRun, AutomationRunState, AutomationTrigger};

const MAX_NAME: usize = 100;
/// Each change in a project is looked at by each of its rules.
const MAX_RULES: i64 = 50;
/// How much of a rule's log is shown, newest first.
const RUNS_SHOWN: i64 = 100;

const RULE_COLUMNS: &str =
    "id, project_id, name, enabled, trigger, trigger_config, condition, actions, run_as, failures, off_reason, created_at, updated_at";

fn parsed<T: DeserializeOwned>(column: usize, value: Value) -> rusqlite::Result<T> {
    serde_json::from_value(value).map_err(|error| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error)))
}

fn json_at(row: &Row, column: usize) -> rusqlite::Result<Value> {
    let text: String = row.get(column)?;

    serde_json::from_str(&text).map_err(|error| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error)))
}

fn map_rule(row: &Row) -> rusqlite::Result<AutomationRule> {
    let mut trigger = json_at(row, 5)?;
    trigger["kind"] = json!(row.get::<_, String>(4)?);

    Ok(AutomationRule {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        enabled: row.get(3)?,
        trigger: parsed(4, trigger)?,
        condition: row.get(6)?,
        actions: parsed(7, json_at(row, 7)?)?,
        run_as_id: row.get(8)?,
        failures: row.get(9)?,
        off_reason: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

/// A trigger as the two columns keep it: its kind, and the rest of it.
fn columns(trigger: &AutomationTrigger) -> ApiResult<(String, String)> {
    let mut config = serde_json::to_value(trigger)?;
    let kind = config.as_object_mut().and_then(|config| config.remove("kind"));

    Ok((kind.as_ref().and_then(Value::as_str).unwrap_or_default().to_string(), config.to_string()))
}

pub fn load(connection: &Connection, id: Id) -> ApiResult<AutomationRule> {
    query_one(connection, &format!("SELECT {RULE_COLUMNS} FROM automation_rule WHERE id = ?1"), [id], map_rule)?
        .ok_or_else(|| ApiError::not_found("Rule"))
}

pub fn list(connection: &Connection, project_id: Id) -> ApiResult<Vec<AutomationRule>> {
    query_all(connection, &format!("SELECT {RULE_COLUMNS} FROM automation_rule WHERE project_id = ?1 ORDER BY id"), [project_id], map_rule)
}

/// A rule of a project the caller may see, with their access to it. One of any other project is
/// as missing as none.
pub fn rule_access(connection: &Connection, user: &AuthUser, id: Id) -> ApiResult<(AutomationRule, ProjectAccess)> {
    let rule = load(connection, id)?;
    let access = project_access_by_id(connection, user, rule.project_id).map_err(|_| ApiError::not_found("Rule"))?;

    Ok((rule, access))
}

/// The newest entries of the rule's log. An issue that left the project is not named: whoever
/// reads this may not see where it is now.
pub fn runs(connection: &Connection, rule: &AutomationRule) -> ApiResult<Vec<AutomationRun>> {
    query_all(
        connection,
        "SELECT r.id, r.at, i.key, r.state, r.message FROM automation_run r LEFT JOIN issue i ON i.id = r.issue_id AND i.project_id = ?2
         WHERE r.rule_id = ?1 ORDER BY r.at DESC, r.id DESC LIMIT ?3",
        (rule.id, rule.project_id, RUNS_SHOWN),
        |row| {
            Ok(AutomationRun {
                id: row.get(0)?,
                at: row.get(1)?,
                issue_key: row.get(2)?,
                state: match row.get::<_, String>(3)?.as_str() {
                    "pending" => AutomationRunState::Pending,
                    "done" => AutomationRunState::Done,
                    _ => AutomationRunState::Failed,
                },
                message: row.get(4)?,
            })
        },
    )
}

/// `result`, whose refusal has `part` for its code: the form shows it at that part of the rule.
fn at<T>(part: &'static str, result: ApiResult<T>) -> ApiResult<T> {
    result.map_err(|mut error| {
        if error.status == StatusCode::BAD_REQUEST {
            error.code = part;
        }

        error
    })
}

fn clean_name(name: &str) -> ApiResult<String> {
    let name = name.trim();

    if name.is_empty() {
        return at("rule_name", Err(ApiError::bad_request("The rule needs a name")));
    }

    if name.chars().count() > MAX_NAME {
        return at("rule_name", Err(ApiError::bad_request(format!("The name is longer than {MAX_NAME} characters"))));
    }

    Ok(name.to_string())
}

fn check_trigger(tx: &Tx, project_id: Id, trigger: &AutomationTrigger) -> ApiResult<()> {
    let checked = match trigger {
        AutomationTrigger::StatusChanged { to: Some(to) } => status_category(tx, *to, project_id).map(|_| ()),
        AutomationTrigger::FieldChanged { fields } if fields.is_empty() => Err(ApiError::bad_request("Choose at least one field for the rule to wait for")),
        _ => Ok(()),
    };

    at("rule_trigger", checked)
}

fn check_condition(tx: &Tx, user: &AuthUser, condition: &str) -> ApiResult<()> {
    let compiled = search::compile(tx.app(), tx, user, condition).map(|_| ()).map_err(|error| {
        ApiError::bad_request(format!("The condition cannot be understood at character {}: {}", error.position + 1, error.message))
    });

    at("rule_condition", compiled)
}

/// What an action sets, as the part of the rule a refusal names (`at`): a rule sets each thing once,
/// so that the order of its actions says nothing.
fn target(action: &AutomationAction) -> &'static str {
    match action {
        AutomationAction::SetStatus { .. } => "rule_status",
        AutomationAction::Assign { .. } | AutomationAction::AssignReporter | AutomationAction::Unassign => "rule_assignee",
        AutomationAction::SetPriority { .. } => "rule_priority",
        AutomationAction::AddLabels { .. } => "rule_add_labels",
        AutomationAction::RemoveLabels { .. } => "rule_remove_labels",
        AutomationAction::AddComment { .. } => "rule_comment",
        AutomationAction::Webhook => "rule_webhook",
    }
}

fn some_labels(labels: &[String]) -> ApiResult<Vec<String>> {
    Some(clean_labels(labels)).filter(|labels| !labels.is_empty()).ok_or_else(|| ApiError::bad_request("Name at least one label"))
}

fn clean_action(tx: &Tx, project_id: Id, action: &AutomationAction) -> ApiResult<AutomationAction> {
    Ok(match action {
        AutomationAction::SetStatus { status_id } => {
            status_category(tx, *status_id, project_id)?;

            action.clone()
        }
        AutomationAction::Assign { user_id } => {
            require_user(tx, *user_id, project_id)?;

            action.clone()
        }
        AutomationAction::SetPriority { priority } => AutomationAction::SetPriority { priority: clean_priority(*priority)? },
        AutomationAction::AddLabels { labels } => AutomationAction::AddLabels { labels: some_labels(labels)? },
        AutomationAction::RemoveLabels { labels } => AutomationAction::RemoveLabels { labels: some_labels(labels)? },
        AutomationAction::AddComment { body } if body.trim().is_empty() => return Err(ApiError::bad_request("The comment is empty")),
        AutomationAction::Webhook | AutomationAction::AddComment { .. } | AutomationAction::AssignReporter | AutomationAction::Unassign => action.clone(),
    })
}

fn clean_actions(tx: &Tx, project_id: Id, actions: &[AutomationAction]) -> ApiResult<Vec<AutomationAction>> {
    if actions.is_empty() {
        return at("rule_actions", Err(ApiError::bad_request("The rule needs at least one action")));
    }

    if actions.iter().enumerate().any(|(index, action)| actions[..index].iter().any(|other| target(other) == target(action))) {
        return at("rule_actions", Err(ApiError::bad_request("A rule can set each thing only once")));
    }

    actions.iter().map(|action| at(target(action), clean_action(tx, project_id, action))).collect()
}

/// A rule as the organization's audit log compares it before and after a save.
fn audited(tx: &Tx, id: Id) -> ApiResult<Value> {
    audit::row(
        tx,
        "SELECT json_object('name', name, 'enabled', json(iif(enabled, 'true', 'false')), 'trigger', trigger, 'triggerConfig', json(trigger_config),
                            'condition', condition, 'actions', json(actions)) FROM automation_rule WHERE id = ?1",
        id,
    )
}

fn audit_save(tx: &Tx, access: &ProjectAccess, id: Id, name: &str, before: &Value) -> ApiResult<()> {
    let changes = audit::differences(before, &audited(tx, id)?);

    if changes.is_empty() {
        return Ok(());
    }

    let target = Target::in_project(access, "settings", Some(id), format!("automation: {name}"));

    tx.audit_project(access, AuditKind::SettingsChanged, target, json!({ "changes": changes }))
}

pub fn create(tx: &Tx, user: &AuthUser, access: &ProjectAccess, input: &AutomationRuleInput) -> ApiResult<AutomationRule> {
    access.require_admin()?;

    let rules: i64 = tx.query_row("SELECT count(*) FROM automation_rule WHERE project_id = ?1", [access.id], |row| row.get(0))?;

    if rules >= MAX_RULES {
        return Err(ApiError::conflict(format!("A project has at most {MAX_RULES} rules")));
    }

    let name = clean_name(input.name.as_deref().unwrap_or_default())?;
    let trigger = at("rule_trigger", input.trigger.as_ref().ok_or_else(|| ApiError::bad_request("The rule needs a trigger")))?;
    let condition = input.condition.as_deref().unwrap_or_default().trim();
    let actions = clean_actions(tx, access.id, input.actions.as_deref().unwrap_or_default())?;

    check_trigger(tx, access.id, trigger)?;
    check_condition(tx, user, condition)?;

    let (kind, config) = columns(trigger)?;

    tx.execute(
        "INSERT INTO automation_rule (project_id, name, enabled, trigger, trigger_config, condition, actions, run_as, seen_event, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, (SELECT coalesce(max(id), 0) FROM event), ?9, ?9)",
        (access.id, &name, input.enabled.unwrap_or(true), kind, config, condition, serde_json::to_string(&actions)?, user.id, &tx.now),
    )?;
    let id = tx.last_insert_rowid();
    audit_save(tx, access, id, &name, &Value::Null)?;

    load(tx, id)
}

/// Saves what `input` names. A rule that is switched on, or does something else from now on,
/// acts on what happens after the save, never on what came before it.
pub fn update(tx: &Tx, user: &AuthUser, id: Id, input: &AutomationRuleInput) -> ApiResult<AutomationRule> {
    let (rule, access) = rule_access(tx, user, id)?;
    access.require_admin()?;

    let before = audited(tx, id)?;
    let enabled = input.enabled.unwrap_or(rule.enabled);
    // A rule that comes back on is checked whole: what it names may be gone by now.
    let started = enabled && !rule.enabled;
    let name = input.name.as_deref().map(clean_name).transpose()?.unwrap_or(rule.name);
    let trigger = input.trigger.clone().unwrap_or_else(|| rule.trigger.clone());
    let condition = input.condition.as_deref().map_or_else(|| rule.condition.clone(), |condition| condition.trim().to_string());
    let mut actions = input.actions.clone().unwrap_or_else(|| rule.actions.clone());

    if started || input.trigger.is_some() {
        check_trigger(tx, access.id, &trigger)?;
    }

    if started || input.condition.is_some() {
        check_condition(tx, user, &condition)?;
    }

    if started || input.actions.is_some() {
        actions = clean_actions(tx, access.id, &actions)?;
    }

    let from_now = started || trigger != rule.trigger || condition != rule.condition || actions != rule.actions;
    let (kind, config) = columns(&trigger)?;

    tx.execute(
        "UPDATE automation_rule SET name = ?2, enabled = ?3, trigger = ?4, trigger_config = ?5, condition = ?6, actions = ?7, run_as = ?8, updated_at = ?9,
             seen_event = iif(?10, (SELECT coalesce(max(id), 0) FROM event), seen_event),
             failures = iif(?10, 0, failures), off_reason = iif(?11, NULL, off_reason)
         WHERE id = ?1",
        rusqlite::params![id, &name, enabled, kind, config, &condition, serde_json::to_string(&actions)?, user.id, &tx.now, from_now, started],
    )?;
    audit_save(tx, &access, id, &name, &before)?;

    load(tx, id)
}

pub fn delete(tx: &Tx, user: &AuthUser, id: Id) -> ApiResult<()> {
    let (rule, access) = rule_access(tx, user, id)?;
    access.require_admin()?;

    let before = audited(tx, id)?;
    tx.execute("DELETE FROM automation_rule WHERE id = ?1", [id])?;

    audit_save(tx, &access, id, &rule.name, &before)
}
