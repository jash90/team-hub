use hub_core::keys::is_project_key;
use hub_core::workflow::{looks_like_review, DEFAULT_TYPES, KANBAN_STATUSES, SCRUM_STATUSES};
use hub_core::{
    AuditKind, BoardMode, Component, Id, IssueType, Project, ProjectMember, ProjectRole, ProjectSummary, Status, StatusCategory, Transition,
    TypeLevel,
};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::access::{self, visible_projects, ProjectAccess};
use crate::app::{get_setting, set_setting, App, Tx};
use crate::auth::AuthUser;
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::history::{record_change, FieldChange};
use crate::services::{limits, orgs, sprints, templates, versions};

fn map_summary(row: &rusqlite::Row) -> rusqlite::Result<ProjectSummary> {
    let mode: String = row.get(5)?;
    let disabled: Option<String> = row.get(11)?;

    Ok(ProjectSummary {
        id: row.get(0)?,
        key: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        lead_id: row.get(4)?,
        board_mode: BoardMode::parse(&mode).unwrap_or(BoardMode::Scrum),
        kanban_backlog: row.get(6)?,
        is_private: row.get(7)?,
        archived: row.get(8)?,
        role: None,
        issue_count: row.get(9)?,
        open_count: row.get(10)?,
        disabled_modules: disabled.map(|ids| ids.split(',').map(String::from).collect()).unwrap_or_default(),
    })
}

const SUMMARY_SELECT: &str = "SELECT p.id, p.key, p.name, p.description, p.lead_id, p.board_mode, p.kanban_backlog, p.is_private, p.archived,
        (SELECT count(*) FROM issue WHERE project_id = p.id),
        (SELECT count(*) FROM issue i JOIN status s ON s.id = i.status_id WHERE i.project_id = p.id AND s.category != 'done'),
        (SELECT group_concat(module_id) FROM (SELECT module_id FROM project_module_off WHERE project_id = p.id ORDER BY module_id))
    FROM project p";

pub fn list_projects(connection: &Connection, user: &AuthUser) -> ApiResult<Vec<ProjectSummary>> {
    let (condition, params) = visible_projects(user, "p.id");
    let mut projects = query_all(
        connection,
        &format!("{SUMMARY_SELECT} WHERE {condition} ORDER BY p.archived, p.name COLLATE NOCASE"),
        rusqlite::params_from_iter(params),
        map_summary,
    )?;

    for project in &mut projects {
        project.role = Some(access::project_access_by_id(connection, user, project.id)?.role);
    }

    Ok(projects)
}

pub fn load_statuses(connection: &Connection, project_id: Id) -> ApiResult<Vec<Status>> {
    query_all(
        connection,
        "SELECT id, project_id, name, category, position, on_board, wip_limit, review_after_merge, require_version FROM status WHERE project_id = ?1 ORDER BY position, id",
        [project_id],
        |row| {
            let category: String = row.get(3)?;

            Ok(Status {
                id: row.get(0)?,
                project_id: row.get(1)?,
                name: row.get(2)?,
                category: StatusCategory::parse(&category).unwrap_or(StatusCategory::Todo),
                position: row.get(4)?,
                on_board: row.get(5)?,
                wip_limit: row.get(6)?,
                review_after_merge: row.get(7)?,
                require_version: row.get(8)?,
            })
        },
    )
}

pub fn load_types(connection: &Connection, project_id: Id) -> ApiResult<Vec<IssueType>> {
    query_all(
        connection,
        "SELECT id, project_id, name, level, icon, position FROM issue_type WHERE project_id = ?1 ORDER BY position, id",
        [project_id],
        |row| {
            let level: String = row.get(3)?;

            Ok(IssueType {
                id: row.get(0)?,
                project_id: row.get(1)?,
                name: row.get(2)?,
                level: TypeLevel::parse(&level).unwrap_or(TypeLevel::Standard),
                icon: row.get(4)?,
                position: row.get(5)?,
            })
        },
    )
}

pub fn load_transitions(connection: &Connection, project_id: Id) -> ApiResult<Vec<Transition>> {
    query_all(connection, "SELECT id, from_status_id, to_status_id, name FROM transition WHERE project_id = ?1 ORDER BY id", [project_id], |row| {
        Ok(Transition { id: row.get(0)?, from_status_id: row.get(1)?, to_status_id: row.get(2)?, name: row.get(3)? })
    })
}

pub fn load_components(connection: &Connection, project_id: Id) -> ApiResult<Vec<Component>> {
    query_all(
        connection,
        "SELECT id, project_id, name, description, lead_id FROM component WHERE project_id = ?1 ORDER BY name COLLATE NOCASE",
        [project_id],
        |row| Ok(Component { id: row.get(0)?, project_id: row.get(1)?, name: row.get(2)?, description: row.get(3)?, lead_id: row.get(4)? }),
    )
}

pub fn project_labels(connection: &Connection, project_id: Id) -> ApiResult<Vec<String>> {
    query_all(
        connection,
        "SELECT DISTINCT l.label FROM issue_label l JOIN issue i ON i.id = l.issue_id WHERE i.project_id = ?1 ORDER BY l.label COLLATE NOCASE",
        [project_id],
        |row| row.get(0),
    )
}

/// The project's branch name pattern, empty for the default one.
pub fn branch_pattern(connection: &Connection, project_id: Id) -> ApiResult<String> {
    Ok(connection.query_row("SELECT branch_pattern FROM project WHERE id = ?1", [project_id], |row| row.get(0))?)
}

pub fn strict_workflow(connection: &Connection, project_id: Id) -> ApiResult<bool> {
    Ok(connection.query_row("SELECT strict_workflow FROM project WHERE id = ?1", [project_id], |row| row.get(0))?)
}

pub fn get_project(connection: &Connection, user: &AuthUser, key: &str) -> ApiResult<Project> {
    let access = access::project_access(connection, user, key)?;
    let mut summary = query_one(connection, &format!("{SUMMARY_SELECT} WHERE p.id = ?1"), [access.id], map_summary)?
        .ok_or_else(|| ApiError::not_found("Project"))?;
    summary.role = Some(access.role);

    let members = query_all(connection, "SELECT user_id, role FROM project_member WHERE project_id = ?1", [access.id], |row| {
        let role: String = row.get(1)?;

        Ok(ProjectMember { user_id: row.get(0)?, role: ProjectRole::parse(&role).unwrap_or(ProjectRole::Member) })
    })?;

    Ok(Project {
        strict_workflow: strict_workflow(connection, access.id)?,
        branch_pattern: branch_pattern(connection, access.id)?,
        statuses: load_statuses(connection, access.id)?,
        types: load_types(connection, access.id)?,
        transitions: load_transitions(connection, access.id)?,
        components: load_components(connection, access.id)?,
        versions: versions::load_versions(connection, access.id)?,
        sprints: sprints::load_sprints(connection, access.id)?,
        members,
        labels: project_labels(connection, access.id)?,
        example_count: templates::example_count(connection, access.id)?,
        summary,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProject {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub board_mode: Option<BoardMode>,
    #[serde(default)]
    pub is_private: bool,
    pub lead_id: Option<Id>,
    /// A built-in template to start from (`hub_core::templates`): its types, statuses and board
    /// mode instead of the defaults and of `board_mode`, and its sample issues. None: an empty project.
    #[serde(default)]
    pub template: Option<String>,
    /// `en` or `pl`, the language the template is written out in; none: the person's own.
    #[serde(default)]
    pub language: Option<String>,
}

/// The issue types and statuses of an empty project.
fn add_default_workflow(tx: &Tx, project_id: Id, mode: BoardMode) -> ApiResult<()> {
    for (position, template) in DEFAULT_TYPES.iter().enumerate() {
        tx.execute(
            "INSERT INTO issue_type (project_id, name, level, icon, position) VALUES (?1, ?2, ?3, ?4, ?5)",
            (project_id, template.name, template.level.as_str(), template.icon, position as i64),
        )?;
    }

    let statuses: &[_] = if mode == BoardMode::Kanban { &KANBAN_STATUSES } else { &SCRUM_STATUSES };

    for (position, template) in statuses.iter().enumerate() {
        tx.execute(
            "INSERT INTO status (project_id, name, category, position, on_board, review_after_merge) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (project_id, template.name, template.category.as_str(), position as i64, template.on_board, looks_like_review(template.name)),
        )?;
    }

    Ok(())
}

/// The highest id a deleted project had.
const LAST_DELETED: &str = "projects.lastDeleted";

pub fn create_project(tx: &Tx, user: &AuthUser, new: &NewProject) -> ApiResult<Project> {
    let key = new.key.trim().to_uppercase();
    let name = new.name.trim();

    if !is_project_key(&key) {
        return Err(ApiError::bad_request("A project key is 2 to 10 letters and digits, starting with a letter"));
    }

    if name.is_empty() {
        return Err(ApiError::bad_request("The project needs a name"));
    }

    let taken: Option<Id> = query_one(tx, "SELECT id FROM project WHERE key = ?1 AND org_id = ?2", (&key, user.org), |row| row.get(0))?;

    if taken.is_some() {
        return Err(ApiError::conflict(format!("The key {key} is already taken")));
    }

    limits::refuse_if_projects_full(tx, user.org)?;

    let template = new.template.as_deref().filter(|id| !id.trim().is_empty()).map(templates::template_by_id).transpose()?;
    let language = templates::template_language(tx, user.id, new.language.as_deref())?;
    let mode = template.map(|template| template.board_mode).unwrap_or(new.board_mode.unwrap_or(BoardMode::Scrum));

    if let Some(lead_id) = new.lead_id {
        orgs::require_member(tx, user.org, lead_id)?;
    }

    // Never the id of a deleted project: what still holds that id is not about this one.
    let last: Id = tx.query_row("SELECT coalesce(max(id), 0) FROM project", [], |row| row.get(0))?;
    let project_id = last.max(get_setting(tx, LAST_DELETED)?.unwrap_or(0)) + 1;

    tx.execute(
        "INSERT INTO project (id, key, name, description, lead_id, board_mode, is_private, created_at, org_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        (project_id, &key, name, new.description.trim(), new.lead_id.unwrap_or(user.id), mode.as_str(), new.is_private, &tx.now, user.org),
    )?;

    match template {
        Some(template) => templates::add_workflow(tx, project_id, template, language)?,
        None => add_default_workflow(tx, project_id, mode)?,
    }

    tx.execute("INSERT INTO project_member (project_id, user_id, role) VALUES (?1, ?2, 'admin')", (project_id, user.id))?;
    tx.emit("project.created", Some(project_id), None, json!({ "key": key, "name": name }))?;

    if let Some(template) = template {
        templates::add_samples(tx, user, &key, template, language)?;
        templates::add_module_samples(tx, user, &key, template, language)?;
    }

    get_project(tx, user, &key)
}

/// Deletes a project with everything in it. Answers with the files of its attachments, which
/// the caller removes once this has committed. `confirmed` is the key as the person typed it.
pub fn delete_project(app: &App, tx: &Tx, access: &ProjectAccess, confirmed: &str) -> ApiResult<Vec<String>> {
    access.require_admin()?;

    if confirmed.trim() != access.key {
        return Err(ApiError::bad_request("Type the project's key to delete it"));
    }

    // The numbers of the events must go on rising, so this one is there before the others go.
    // It is about no project: nobody may see this one any more, and everybody is to ask again.
    tx.emit_in(orgs::project_org(tx, access.id)?, "project.deleted", None, json!({}))?;
    // The log outlives the project: it keeps its key and name.
    let name: String = tx.query_row("SELECT name FROM project WHERE id = ?1", [access.id], |row| row.get(0))?;
    tx.audit_project(access, AuditKind::ProjectDeleted, Target::project(access.id, &access.key), json!({ "name": name }))?;

    let files = remove_project(app, tx, access.id)?;
    tracing::info!("the project {} was deleted", access.key);

    Ok(files)
}

/// Deletes project `project_id` with everything still in it, with nobody asked and nothing said:
/// what `delete_project` does once it has checked, announced and logged the deletion, and what
/// deleting an organization does to each of its projects (`org_deletion`), whose issues it has
/// mostly deleted already, a few at a time. Each module hears of it first (`project_deleting`).
/// Answers the files of the attachments that went, for the caller to remove once this has
/// committed.
pub fn remove_project(app: &App, tx: &Tx, project_id: Id) -> ApiResult<Vec<String>> {
    for module in &app.modules {
        module.project_deleting(tx, project_id)?;
    }

    let files: Vec<String> =
        query_all(tx, "SELECT path FROM attachment WHERE issue_id IN (SELECT id FROM issue WHERE project_id = ?1)", [project_id], |row| row.get(0))?;
    let last: Id = get_setting(tx, LAST_DELETED)?.unwrap_or(0);
    set_setting(tx, LAST_DELETED, &last.max(project_id))?;

    let mine = "(SELECT id FROM issue WHERE project_id = ?1)";
    let mine_as_text = "(SELECT CAST(id AS TEXT) FROM issue WHERE project_id = ?1)";

    tx.execute("DELETE FROM event WHERE project_id = ?1", [project_id])?;
    tx.execute(&format!("UPDATE event SET issue_id = NULL WHERE issue_id IN {mine}"), [project_id])?;
    tx.execute(&format!("DELETE FROM link WHERE from_kind = 'issue' AND from_id IN {mine_as_text}"), [project_id])?;
    tx.execute(&format!("DELETE FROM link WHERE to_kind = 'issue' AND to_id IN {mine_as_text}"), [project_id])?;
    tx.execute(&format!("DELETE FROM issue_fts WHERE rowid IN {mine}"), [project_id])?;
    tx.execute("DELETE FROM project WHERE id = ?1", [project_id])?;

    Ok(files)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub lead_id: Option<Id>,
    pub board_mode: Option<BoardMode>,
    pub kanban_backlog: Option<bool>,
    pub is_private: Option<bool>,
    pub archived: Option<bool>,
    pub strict_workflow: Option<bool>,
    pub branch_pattern: Option<String>,
}

/// What an owner adds to a project in its settings, for the audit log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Status,
    Type,
    Component,
}

impl Part {
    /// Its kinds of entry (added, changed, deleted), what an entry calls it, and how it is read.
    fn audited(self) -> ([AuditKind; 3], &'static str, &'static str) {
        match self {
            Part::Status => ([AuditKind::ProjectStatusAdded, AuditKind::ProjectStatusChanged, AuditKind::ProjectStatusDeleted], "status", STATUS_FIELDS),
            Part::Type => ([AuditKind::ProjectTypeAdded, AuditKind::ProjectTypeChanged, AuditKind::ProjectTypeDeleted], "type", TYPE_FIELDS),
            Part::Component => {
                ([AuditKind::ProjectComponentAdded, AuditKind::ProjectComponentChanged, AuditKind::ProjectComponentDeleted], "component", COMPONENT_FIELDS)
            }
        }
    }
}

/// The audit log's entry for a part an owner added to a project in its settings. The routes write
/// the entries about parts, not `add_status` and the rest: a Jira import and the example data add,
/// change and delete parts through them too, and those are no owner's change of a project's
/// settings.
pub fn audit_added(tx: &Tx, access: &ProjectAccess, part: Part, id: Id) -> ApiResult<()> {
    let ([added, _, _], target, sql) = part.audited();
    let fields = audit::row(tx, sql, id)?;
    let label = fields["name"].as_str().unwrap_or_default().to_string();

    tx.audit_project(access, added, Target::in_project(access, target, Some(id), label), fields)
}

/// Runs `change` on the part `id` of a project and writes what it did to the audit log: the
/// fields that differ afterwards, or that the part is gone, with what it was. Nothing when
/// nothing changed.
pub fn audit_change(tx: &Tx, access: &ProjectAccess, part: Part, id: Id, change: impl FnOnce() -> ApiResult<()>) -> ApiResult<()> {
    let ([_, changed, deleted], target, sql) = part.audited();
    let before = audit::row(tx, sql, id)?;
    change()?;
    let after = audit::row(tx, sql, id)?;
    let name = |fields: &serde_json::Value| fields["name"].as_str().unwrap_or_default().to_string();

    if after.is_null() {
        if before.is_null() {
            return Ok(());
        }

        return tx.audit_project(access, deleted, Target::in_project(access, target, Some(id), name(&before)), before);
    }

    let changes = audit::differences(&before, &after);

    if changes.is_empty() {
        return Ok(());
    }

    tx.audit_project(access, changed, Target::in_project(access, target, Some(id), name(&after)), json!({ "changes": changes }))
}

/// The audit log's entry for a project an owner created; the route writes it, as with `audit_added`.
pub fn audit_created(tx: &Tx, user: &AuthUser, project: &Project, template: Option<&str>) -> ApiResult<()> {
    let template = template.map(str::trim).filter(|id| !id.is_empty());

    tx.audit(user.org, AuditKind::ProjectCreated, Target::project(project.summary.id, &project.summary.key), json!({ "name": project.summary.name, "template": template }))
}

/// A project's own fields, as the audit log compares them before and after a change.
const PROJECT_FIELDS: &str = "SELECT json_object('name', name, 'description', description, 'lead', (SELECT u.name FROM user u WHERE u.id = lead_id),
    'boardMode', board_mode, 'kanbanBacklog', kanban_backlog, 'private', is_private, 'archived', archived, 'strictWorkflow', strict_workflow,
    'branchPattern', branch_pattern) FROM project WHERE id = ?1";

pub fn update_project(tx: &Tx, access: &ProjectAccess, patch: &ProjectPatch) -> ApiResult<()> {
    access.require_admin()?;
    let before = audit::row(tx, PROJECT_FIELDS, access.id)?;

    if let Some(name) = patch.name.as_deref().map(str::trim) {
        if name.is_empty() {
            return Err(ApiError::bad_request("The project needs a name"));
        }

        tx.execute("UPDATE project SET name = ?1 WHERE id = ?2", (name, access.id))?;
    }

    if let Some(description) = &patch.description {
        tx.execute("UPDATE project SET description = ?1 WHERE id = ?2", (description.trim(), access.id))?;
    }

    if let Some(lead_id) = patch.lead_id {
        require_person(tx, access, lead_id)?;
        tx.execute("UPDATE project SET lead_id = ?1 WHERE id = ?2", (lead_id, access.id))?;
    }

    if let Some(mode) = patch.board_mode {
        tx.execute("UPDATE project SET board_mode = ?1 WHERE id = ?2", (mode.as_str(), access.id))?;
    }

    if let Some(backlog) = patch.kanban_backlog {
        let switched = tx.execute("UPDATE project SET kanban_backlog = ?1 WHERE id = ?2 AND kanban_backlog != ?1", (backlog, access.id))? > 0;

        // Nobody has put anything on the board yet: it starts with what was begun, in a part of it at least.
        if switched && backlog {
            tx.execute(
                "UPDATE issue SET on_board = 1
                 WHERE project_id = ?1 AND type_id IN (SELECT id FROM issue_type WHERE level = 'standard')
                   AND NOT EXISTS (SELECT 1 FROM issue i JOIN issue_type t ON t.id = i.type_id
                       WHERE i.project_id = ?1 AND i.on_board = 1 AND t.level = 'standard')
                   AND EXISTS (SELECT 1 FROM issue part JOIN status s ON s.id = part.status_id
                       WHERE (part.id = issue.id OR part.parent_id = issue.id) AND s.category != 'todo')",
                [access.id],
            )?;
        }

        // For the pages that show the board and the backlog.
        if switched {
            tx.emit("issue.placed", Some(access.id), None, json!({ "key": access.key }))?;
        }
    }

    if let Some(is_private) = patch.is_private {
        tx.execute("UPDATE project SET is_private = ?1 WHERE id = ?2", (is_private, access.id))?;
    }

    if let Some(archived) = patch.archived {
        tx.execute("UPDATE project SET archived = ?1 WHERE id = ?2", (archived, access.id))?;
    }

    if let Some(strict) = patch.strict_workflow {
        tx.execute("UPDATE project SET strict_workflow = ?1 WHERE id = ?2", (strict, access.id))?;
    }

    if let Some(pattern) = patch.branch_pattern.as_deref().map(str::trim) {
        if let Some(problem) = hub_core::keys::branch_pattern_problem(pattern) {
            return Err(ApiError::bad_request(problem));
        }

        // The default one is kept as empty, so it is the default wherever that later goes.
        let stored = if pattern == hub_core::keys::DEFAULT_BRANCH_PATTERN { "" } else { pattern };
        tx.execute("UPDATE project SET branch_pattern = ?1 WHERE id = ?2", (stored, access.id))?;
    }

    let changes = audit::differences(&before, &audit::row(tx, PROJECT_FIELDS, access.id)?);

    if !changes.is_empty() {
        tx.audit_project(access, AuditKind::ProjectUpdated, Target::project(access.id, &access.key), json!({ "changes": changes }))?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}

/// Refuses a person who is not in the project's organization, as if there were nobody by that id.
fn require_person(connection: &Connection, access: &ProjectAccess, user_id: Id) -> ApiResult<()> {
    orgs::require_member(connection, orgs::project_org(connection, access.id)?, user_id)
}

pub fn clean_label(name: &str, what: &str) -> ApiResult<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");

    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::bad_request(format!("{what} needs a name of 1 to 60 characters")));
    }

    Ok(name)
}

fn next_position(connection: &Connection, table: &str, project_id: Id) -> ApiResult<i64> {
    Ok(connection.query_row(&format!("SELECT coalesce(max(position), -1) + 1 FROM {table} WHERE project_id = ?1"), [project_id], |row| row.get(0))?)
}

fn owned_by(connection: &Connection, table: &str, id: Id, project_id: Id, what: &str) -> ApiResult<()> {
    let found: Option<Id> =
        query_one(connection, &format!("SELECT id FROM {table} WHERE id = ?1 AND project_id = ?2"), (id, project_id), |row| row.get(0))?;

    found.map(|_| ()).ok_or_else(|| ApiError::not_found(what))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatusInput {
    pub name: Option<String>,
    pub category: Option<StatusCategory>,
    pub on_board: Option<bool>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub wip_limit: Option<Option<i64>>,
    /// Merged work waits in it for review or QA; guessed from the name when left out.
    pub review_after_merge: Option<bool>,
    pub require_version: Option<bool>,
    /// Where to put it among the project's statuses, counted from zero.
    pub position: Option<i64>,
}

fn reposition(connection: &Connection, table: &str, project_id: Id, id: Id, position: i64) -> ApiResult<()> {
    let mut ids: Vec<Id> = query_all(
        connection,
        &format!("SELECT id FROM {table} WHERE project_id = ?1 AND id != ?2 ORDER BY position, id"),
        (project_id, id),
        |row| row.get(0),
    )?;
    let index = (position.max(0) as usize).min(ids.len());
    ids.insert(index, id);

    for (position, id) in ids.into_iter().enumerate() {
        connection.execute(&format!("UPDATE {table} SET position = ?1 WHERE id = ?2"), (position as i64, id))?;
    }

    Ok(())
}

/// An entry rule. Existing issues stay editable when an administrator enables it.
pub(super) fn check_status_version(db: &Connection, status: Id, version: Option<Id>) -> ApiResult<()> {
    if version.is_none() && db.query_row("SELECT require_version FROM status WHERE id = ?1", [status], |row| row.get::<_, bool>(0))? {
        return Err(ApiError::bad_request("Choose a fix version before entering this status"));
    }
    Ok(())
}

pub fn add_status(tx: &Tx, access: &ProjectAccess, input: &StatusInput) -> ApiResult<Id> {
    access.require_admin()?;
    let name = clean_label(input.name.as_deref().unwrap_or(""), "A status")?;

    tx.execute(
        "INSERT INTO status (project_id, name, category, position, on_board, wip_limit, review_after_merge, require_version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            access.id,
            &name,
            input.category.unwrap_or(StatusCategory::InProgress).as_str(),
            next_position(tx, "status", access.id)?,
            input.on_board.unwrap_or(true),
            input.wip_limit.flatten(),
            input.review_after_merge.unwrap_or_else(|| looks_like_review(&name)),
            input.require_version.unwrap_or(false),
        ),
    )?;
    let id = tx.last_insert_rowid();

    if let Some(position) = input.position {
        reposition(tx, "status", access.id, id, position)?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))?;

    Ok(id)
}

/// A status, as the audit log shows and compares it.
const STATUS_FIELDS: &str = "SELECT json_object('name', name, 'category', category, 'onBoard', on_board, 'wipLimit', wip_limit,
    'reviewAfterMerge', review_after_merge, 'requireVersion', require_version, 'position', position) FROM status WHERE id = ?1";

pub fn update_status(tx: &Tx, access: &ProjectAccess, id: Id, input: &StatusInput) -> ApiResult<()> {
    access.require_admin()?;
    owned_by(tx, "status", id, access.id, "Status")?;

    if let Some(name) = &input.name {
        tx.execute("UPDATE status SET name = ?1 WHERE id = ?2", (clean_label(name, "A status")?, id))?;
    }

    if let Some(category) = input.category {
        tx.execute("UPDATE status SET category = ?1 WHERE id = ?2", (category.as_str(), id))?;

        // Issues already in this status follow its new meaning.
        if category == StatusCategory::Done {
            tx.execute("UPDATE issue SET resolved_at = ?1 WHERE status_id = ?2 AND resolved_at IS NULL", (&tx.now, id))?;
        } else {
            tx.execute("UPDATE issue SET resolved_at = NULL WHERE status_id = ?1", [id])?;
        }
    }

    if let Some(on_board) = input.on_board {
        tx.execute("UPDATE status SET on_board = ?1 WHERE id = ?2", (on_board, id))?;
    }

    if let Some(limit) = input.wip_limit {
        tx.execute("UPDATE status SET wip_limit = ?1 WHERE id = ?2", (limit.filter(|limit| *limit > 0), id))?;
    }

    if let Some(required) = input.require_version {
        tx.execute("UPDATE status SET require_version = ?1 WHERE id = ?2", (required, id))?;
    }

    if let Some(review) = input.review_after_merge {
        tx.execute("UPDATE status SET review_after_merge = ?1 WHERE id = ?2", (review, id))?;
    }

    if let Some(position) = input.position {
        reposition(tx, "status", access.id, id, position)?;
    }

    // `statusMeaning`: what the status says about its issues changed, so modules that judge
    // issues by it (the GitHub module's drift) look at the project again.
    let meaning = input.category.is_some() || input.review_after_merge.is_some();
    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key, "statusMeaning": meaning }))
}

/// Deletes a status; its issues move to `move_to`.
pub fn delete_status(tx: &Tx, access: &ProjectAccess, id: Id, move_to: Option<Id>) -> ApiResult<()> {
    access.require_admin()?;
    owned_by(tx, "status", id, access.id, "Status")?;

    let in_use: i64 = tx.query_row("SELECT count(*) FROM issue WHERE status_id = ?1", [id], |row| row.get(0))?;

    if in_use > 0 {
        let target =
            move_to.filter(|target| *target != id).ok_or_else(|| ApiError::conflict("Choose a status for the issues that are in this one"))?;
        owned_by(tx, "status", target, access.id, "Status")?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM issue WHERE status_id = ?1 AND version_id IS NULL)", [id], |row| row.get::<_, bool>(0))? {
            check_status_version(tx, target, None)?;
        }
        let done: bool = tx.query_row("SELECT category = 'done' FROM status WHERE id = ?1", [target], |row| row.get(0))?;

        let (old_name, new_name): (String, String) = (
            tx.query_row("SELECT name FROM status WHERE id = ?1", [id], |row| row.get(0))?,
            tx.query_row("SELECT name FROM status WHERE id = ?1", [target], |row| row.get(0))?,
        );
        let moved: Vec<Id> = query_all(tx, "SELECT id FROM issue WHERE status_id = ?1", [id], |row| row.get(0))?;

        for issue_id in moved {
            record_change(tx, issue_id, &FieldChange::reference("status", Some((id, old_name.clone())), Some((target, new_name.clone()))))?;
        }

        tx.execute("UPDATE issue SET status_id = ?1, status_since = ?2, updated_at = ?2 WHERE status_id = ?3", (target, &tx.now, id))?;

        if done {
            tx.execute("UPDATE issue SET resolved_at = ?1 WHERE status_id = ?2 AND resolved_at IS NULL", (&tx.now, target))?;
        } else {
            tx.execute("UPDATE issue SET resolved_at = NULL WHERE status_id = ?1", [target])?;
        }
    }

    let remaining: i64 = tx.query_row("SELECT count(*) FROM status WHERE project_id = ?1", [access.id], |row| row.get(0))?;

    if remaining <= 1 {
        return Err(ApiError::conflict("A project needs at least one status"));
    }

    tx.execute("DELETE FROM status WHERE id = ?1", [id])?;
    // Its issues moved to another status.
    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key, "statusMeaning": true }))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TypeInput {
    pub name: Option<String>,
    pub level: Option<TypeLevel>,
    pub icon: Option<String>,
}

pub fn add_type(tx: &Tx, access: &ProjectAccess, input: &TypeInput) -> ApiResult<Id> {
    access.require_admin()?;
    let name = clean_label(input.name.as_deref().unwrap_or(""), "An issue type")?;

    tx.execute(
        "INSERT INTO issue_type (project_id, name, level, icon, position) VALUES (?1, ?2, ?3, ?4, ?5)",
        (
            access.id,
            name,
            input.level.unwrap_or(TypeLevel::Standard).as_str(),
            input.icon.as_deref().unwrap_or("task"),
            next_position(tx, "issue_type", access.id)?,
        ),
    )?;
    let id = tx.last_insert_rowid();
    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))?;

    Ok(id)
}

/// An issue type, as the audit log shows and compares it.
const TYPE_FIELDS: &str = "SELECT json_object('name', name, 'level', level, 'icon', icon) FROM issue_type WHERE id = ?1";

pub fn update_type(tx: &Tx, access: &ProjectAccess, id: Id, input: &TypeInput) -> ApiResult<()> {
    access.require_admin()?;
    owned_by(tx, "issue_type", id, access.id, "Issue type")?;

    if let Some(name) = &input.name {
        tx.execute("UPDATE issue_type SET name = ?1 WHERE id = ?2", (clean_label(name, "An issue type")?, id))?;
    }

    if let Some(icon) = &input.icon {
        tx.execute("UPDATE issue_type SET icon = ?1 WHERE id = ?2", (icon, id))?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}

pub fn delete_type(tx: &Tx, access: &ProjectAccess, id: Id, move_to: Option<Id>) -> ApiResult<()> {
    access.require_admin()?;
    owned_by(tx, "issue_type", id, access.id, "Issue type")?;

    let in_use: i64 = tx.query_row("SELECT count(*) FROM issue WHERE type_id = ?1", [id], |row| row.get(0))?;

    if in_use > 0 {
        let target = move_to.filter(|target| *target != id).ok_or_else(|| ApiError::conflict("Choose a type for the issues that have this one"))?;
        owned_by(tx, "issue_type", target, access.id, "Issue type")?;
        tx.execute("UPDATE issue SET type_id = ?1 WHERE type_id = ?2", (target, id))?;
    }

    tx.execute("DELETE FROM issue_type WHERE id = ?1", [id])?;
    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComponentInput {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(deserialize_with = "hub_core::double_option")]
    pub lead_id: Option<Option<Id>>,
}

pub fn add_component(tx: &Tx, access: &ProjectAccess, input: &ComponentInput) -> ApiResult<Id> {
    access.require_admin()?;
    let name = clean_label(input.name.as_deref().unwrap_or(""), "A component")?;

    if let Some(lead_id) = input.lead_id.flatten() {
        require_person(tx, access, lead_id)?;
    }

    tx.execute(
        "INSERT INTO component (project_id, name, description, lead_id) VALUES (?1, ?2, ?3, ?4)",
        (access.id, name, input.description.as_deref().unwrap_or("").trim(), input.lead_id.flatten()),
    )?;
    let id = tx.last_insert_rowid();
    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))?;

    Ok(id)
}

/// A component, as the audit log shows and compares it.
const COMPONENT_FIELDS: &str =
    "SELECT json_object('name', name, 'description', description, 'lead', (SELECT u.name FROM user u WHERE u.id = lead_id)) FROM component WHERE id = ?1";

pub fn update_component(tx: &Tx, access: &ProjectAccess, id: Id, input: &ComponentInput) -> ApiResult<()> {
    access.require_admin()?;
    owned_by(tx, "component", id, access.id, "Component")?;

    if let Some(name) = &input.name {
        tx.execute("UPDATE component SET name = ?1 WHERE id = ?2", (clean_label(name, "A component")?, id))?;
    }

    if let Some(description) = &input.description {
        tx.execute("UPDATE component SET description = ?1 WHERE id = ?2", (description.trim(), id))?;
    }

    if let Some(lead_id) = input.lead_id {
        if let Some(lead_id) = lead_id {
            require_person(tx, access, lead_id)?;
        }

        tx.execute("UPDATE component SET lead_id = ?1 WHERE id = ?2", (lead_id, id))?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}

pub fn delete_component(tx: &Tx, access: &ProjectAccess, id: Id) -> ApiResult<()> {
    access.require_admin()?;
    owned_by(tx, "component", id, access.id, "Component")?;
    tx.execute("DELETE FROM component WHERE id = ?1", [id])?;
    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}

/// Sets a person's role in the project; no role removes them.
pub fn set_member(tx: &Tx, access: &ProjectAccess, user_id: Id, role: Option<ProjectRole>) -> ApiResult<()> {
    access.require_admin()?;
    let before: Option<String> =
        query_one(tx, "SELECT role FROM project_member WHERE project_id = ?1 AND user_id = ?2", (access.id, user_id), |row| row.get(0))?;

    match role {
        Some(role) => {
            require_person(tx, access, user_id)?;
            tx.execute(
                "INSERT INTO project_member (project_id, user_id, role) VALUES (?1, ?2, ?3)
                 ON CONFLICT (project_id, user_id) DO UPDATE SET role = ?3",
                (access.id, user_id, role.as_str()),
            )?;
        }
        None => {
            tx.execute("DELETE FROM project_member WHERE project_id = ?1 AND user_id = ?2", (access.id, user_id))?;
        }
    }

    let after = role.map(ProjectRole::as_str);

    if before.as_deref() != after {
        let target = Target { project: Some(access.key.clone()), ..Target::user(tx, user_id)? };
        let kind = if after.is_some() { AuditKind::ProjectMemberSet } else { AuditKind::ProjectMemberRemoved };
        tx.audit_project(access, kind, target, json!({ "role": audit::change(before, after) }))?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionInput {
    pub from_status_id: Option<Id>,
    pub to_status_id: Id,
    #[serde(default)]
    pub name: String,
}

/// A project's transitions, each as "From → To (name)", as the audit log compares them.
fn transition_lines(connection: &Connection, project_id: Id) -> ApiResult<Vec<String>> {
    query_all(
        connection,
        "SELECT coalesce(f.name, '*') || ' → ' || s.name || CASE WHEN t.name = '' THEN '' ELSE ' (' || t.name || ')' END
         FROM transition t JOIN status s ON s.id = t.to_status_id LEFT JOIN status f ON f.id = t.from_status_id
         WHERE t.project_id = ?1 ORDER BY 1",
        [project_id],
        |row| row.get(0),
    )
}

/// Replaces the project's whole list of allowed transitions.
pub fn replace_transitions(tx: &Tx, access: &ProjectAccess, transitions: &[TransitionInput]) -> ApiResult<()> {
    access.require_admin()?;
    let before = transition_lines(tx, access.id)?;
    tx.execute("DELETE FROM transition WHERE project_id = ?1", [access.id])?;

    for transition in transitions {
        owned_by(tx, "status", transition.to_status_id, access.id, "Status")?;

        if let Some(from) = transition.from_status_id {
            owned_by(tx, "status", from, access.id, "Status")?;
        }

        tx.execute(
            "INSERT INTO transition (project_id, from_status_id, to_status_id, name) VALUES (?1, ?2, ?3, ?4)",
            (access.id, transition.from_status_id, transition.to_status_id, transition.name.trim()),
        )?;
    }

    let after = transition_lines(tx, access.id)?;

    if before != after {
        let target = Target::in_project(access, "project", Some(access.id), access.key.clone());
        tx.audit_project(access, AuditKind::ProjectTransitionsChanged, target, json!({ "transitions": audit::change(before, after) }))?;
    }

    tx.emit("project.updated", Some(access.id), None, json!({ "key": access.key }))
}
