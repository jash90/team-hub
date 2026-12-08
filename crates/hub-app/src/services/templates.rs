//! A project started from a built-in template (TEAM-65): the template's issue types, statuses
//! and board mode instead of the defaults, then its sample issues, sprints and versions, made
//! through the same services as everything else and written down in `project_example`, so that
//! they can later be told from what people write.

use hub_core::demo::DemoLanguage;
use hub_core::templates::{find_template, ProjectTemplate, ProjectTemplateSummary, TEMPLATES};
use hub_core::workflow::looks_like_review;
use hub_core::{Id, IssuePatch, NewIssue};
use rusqlite::Connection;

use crate::access::project_access;
use crate::app::Tx;
use crate::auth::AuthUser;
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};
use crate::services::issues::create_issue;
use crate::services::sprints::{create_sprint, SprintInput};
use crate::services::versions::{create_version, VersionInput};

/// The kinds of example a project can hold, as `project_example.kind` writes them.
pub const EXAMPLE_ISSUE: &str = "issue";
pub const EXAMPLE_SPRINT: &str = "sprint";
pub const EXAMPLE_VERSION: &str = "version";

/// The language a template is written out in: the one asked for, or else the one the person's
/// browser last told the server, or else English.
pub fn template_language(connection: &Connection, user_id: Id, requested: Option<&str>) -> ApiResult<DemoLanguage> {
    match requested.map(str::trim).filter(|code| !code.is_empty()) {
        Some(code) => DemoLanguage::parse(code).ok_or_else(|| ApiError::bad_request("The language has to be pl or en")),
        None => {
            let stored: String = query_one(connection, "SELECT language FROM user WHERE id = ?1", [user_id], |row| row.get(0))?.unwrap_or_default();

            Ok(DemoLanguage::parse(&stored).unwrap_or(DemoLanguage::En))
        }
    }
}

pub fn template_by_id(id: &str) -> ApiResult<&'static ProjectTemplate> {
    find_template(id.trim()).ok_or_else(|| ApiError::bad_request("There is no such project template"))
}

pub fn list_templates(language: DemoLanguage) -> Vec<ProjectTemplateSummary> {
    TEMPLATES.iter().map(|template| template.summary(language)).collect()
}

/// The template's issue types and statuses, for a project that has none yet.
pub(crate) fn add_workflow(tx: &Tx, project_id: Id, template: &ProjectTemplate, language: DemoLanguage) -> ApiResult<()> {
    for (position, kind) in template.types.iter().enumerate() {
        tx.execute(
            "INSERT INTO issue_type (project_id, name, level, icon, position) VALUES (?1, ?2, ?3, ?4, ?5)",
            (project_id, kind.name.pick(language), kind.level.as_str(), kind.icon, position as i64),
        )?;
    }

    for (position, status) in template.statuses.iter().enumerate() {
        let name = status.name.pick(language);

        tx.execute(
            "INSERT INTO status (project_id, name, category, position, on_board, review_after_merge) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (project_id, name, status.category.as_str(), position as i64, status.on_board, looks_like_review(name)),
        )?;
    }

    Ok(())
}

fn mark_example(tx: &Tx, project_id: Id, kind: &str, item_id: Id) -> ApiResult<()> {
    tx.execute("INSERT INTO project_example (project_id, kind, item_id) VALUES (?1, ?2, ?3)", (project_id, kind, item_id))?;

    Ok(())
}

/// The id of the project's type or status called `name`.
fn named(tx: &Tx, table: &str, project_id: Id, name: &str) -> ApiResult<Id> {
    query_one(tx, &format!("SELECT id FROM {table} WHERE project_id = ?1 AND name = ?2"), (project_id, name), |row| row.get(0))?
        .ok_or_else(|| ApiError::internal(format!("the template refers to the {table} \"{name}\", which the project does not have")))
}

/// The template's sprints, versions and sample issues, with nobody assigned, in the project
/// `key` that `add_workflow` has just set up; each one is written down as an example.
pub(crate) fn add_samples(tx: &Tx, user: &AuthUser, key: &str, template: &ProjectTemplate, language: DemoLanguage) -> ApiResult<()> {
    let access = project_access(tx, user, key)?;
    let mut sprints = Vec::new();
    let mut versions = Vec::new();
    let mut keys: Vec<String> = Vec::new();

    for goal in template.sprints {
        // Named like any new sprint of the project: "WEB Sprint 1".
        let sprint = create_sprint(tx, &access, &SprintInput { goal: Some(goal.pick(language).to_string()), ..Default::default() })?;
        mark_example(tx, access.id, EXAMPLE_SPRINT, sprint.id)?;
        sprints.push(sprint.id);
    }

    for version in template.versions {
        let input = VersionInput { name: Some(version.name.to_string()), description: Some(version.description.pick(language).to_string()), ..Default::default() };
        let version = create_version(tx, &access, &input)?;
        mark_example(tx, access.id, EXAMPLE_VERSION, version.id)?;
        versions.push(version.id);
    }

    for sample in template.samples {
        let kind = template.types.iter().find(|kind| kind.name.en == sample.kind).ok_or_else(|| ApiError::internal(format!("no type {}", sample.kind)))?;
        let status =
            template.statuses.iter().find(|status| status.name.en == sample.status).ok_or_else(|| ApiError::internal(format!("no status {}", sample.status)))?;
        let new = NewIssue {
            project_key: access.key.clone(),
            fields: IssuePatch {
                summary: Some(sample.summary.pick(language).to_string()),
                description: Some(sample.description.pick(language).to_string()),
                type_id: Some(named(tx, "issue_type", access.id, kind.name.pick(language))?),
                status_id: Some(named(tx, "status", access.id, status.name.pick(language))?),
                priority: Some(sample.priority),
                assignee_id: Some(None),
                parent_key: Some(sample.parent.map(|parent| keys[parent].clone())),
                // Left out, a subtask goes to its parent's sprint.
                sprint_id: sample.sprint.map(|sprint| Some(sprints[sprint])),
                version_id: Some(sample.version.map(|version| versions[version])),
                points: Some(sample.points),
                labels: Some(sample.labels.iter().map(|label| label.pick(language).to_string()).collect()),
                ..Default::default()
            },
        };
        let issue_id = create_issue(tx, user.org, &new)?;
        mark_example(tx, access.id, EXAMPLE_ISSUE, issue_id)?;
        keys.push(tx.query_row("SELECT key FROM issue WHERE id = ?1", [issue_id], |row| row.get(0))?);
    }

    Ok(())
}
