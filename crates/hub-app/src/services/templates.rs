//! A project started from a built-in template (TEAM-65): the template's issue types, statuses
//! and board mode instead of the defaults, then its sample issues, sprints and versions, made
//! through the same services as everything else and written down in `project_example`, so that
//! they can later be told from what people write. The modules switched on for the project add
//! theirs (the wiki: sample pages, `Module::template_applied`), and "Remove examples" takes all of
//! them away again in one go (`remove_examples`).

use std::collections::{HashMap, HashSet};

use hub_core::demo::DemoLanguage;
use hub_core::templates::{find_template, ExamplesRemoved, ProjectTemplate, ProjectTemplateSummary, TEMPLATES};
use hub_core::workflow::looks_like_review;
use hub_core::{Id, IssuePatch, NewIssue};
use rusqlite::Connection;

use crate::access::{project_access, ProjectAccess};
use crate::app::Tx;
use crate::auth::AuthUser;
use crate::db::{query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::issues::{create_issue, delete_issue};
use crate::services::project_modules::disabled_modules;
use crate::services::sprints::{create_sprint, delete_sprint, SprintInput};
use crate::services::versions::{create_version, delete_version, VersionInput};

/// The kinds of example a project can hold, as `project_example.kind` writes them.
pub const EXAMPLE_ISSUE: &str = "issue";
pub const EXAMPLE_SPRINT: &str = "sprint";
pub const EXAMPLE_VERSION: &str = "version";
/// A sample page of the knowledge base (`item_id` is a `wiki_page`), made and removed by the
/// wiki module.
pub const EXAMPLE_PAGE: &str = "page";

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

/// Writes down `item_id` as an example of the project, of `kind`.
pub fn mark_example(tx: &Tx, project_id: Id, kind: &str, item_id: Id) -> ApiResult<()> {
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

/// What the modules switched on for the project make of the template (`Module::template_applied`).
/// A new project has none switched off, but its id may be a deleted one's.
pub(crate) fn add_module_samples(tx: &Tx, user: &AuthUser, key: &str, template: &ProjectTemplate, language: DemoLanguage) -> ApiResult<()> {
    let access = project_access(tx, user, key)?;
    let off = disabled_modules(tx, access.id)?;

    for module in tx.app().enabled_modules().filter(|module| !off.iter().any(|id| id == module.meta().id)) {
        module.template_applied(tx, &access, template, language)?;
    }

    Ok(())
}

/// How many examples the project holds.
pub fn example_count(connection: &Connection, project_id: Id) -> ApiResult<i64> {
    Ok(connection.query_row("SELECT count(*) FROM project_example WHERE project_id = ?1", [project_id], |row| row.get(0))?)
}

fn counts_by_kind(connection: &Connection, project_id: Id) -> ApiResult<HashMap<String, i64>> {
    Ok(query_all(connection, "SELECT kind, count(*) FROM project_example WHERE project_id = ?1 GROUP BY kind", [project_id], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .into_iter()
    .collect())
}

/// Of `marked`, the items nothing outside them hangs on: an item with a child (`children`, as
/// (child, parent)) that is not going itself stays, and so then does its own parent.
pub fn removable(mut marked: HashSet<Id>, children: &[(Id, Id)]) -> HashSet<Id> {
    loop {
        let staying: Vec<Id> = children.iter().filter(|(child, parent)| marked.contains(parent) && !marked.contains(child)).map(|(_, parent)| *parent).collect();

        if staying.is_empty() {
            return marked;
        }

        for parent in staying {
            marked.remove(&parent);
        }
    }
}

/// Removes the examples of a project started from a template, in the caller's transaction: the
/// modules' (sample pages), then the sample issues, then the sample sprints and versions, and
/// nothing else. The types, statuses and labels stay, and so do the issues and pages people made:
/// an example people built on (an issue or page of theirs under it, an issue of theirs in its
/// sprint or version, a sprint they completed) is kept and stops being an example. A sample issue
/// that goes takes its comments, worklogs, attachments and links with it, whoever wrote them. With no
/// examples left, nothing happens. Answers with what went, and the files of the attachments of
/// the issues that went, which the caller removes once this has committed.
pub fn remove_examples(tx: &Tx, user: &AuthUser, access: &ProjectAccess) -> ApiResult<(ExamplesRemoved, Vec<String>)> {
    access.require_admin()?;

    let before = counts_by_kind(tx, access.id)?;

    if before.is_empty() {
        return Ok((ExamplesRemoved::default(), Vec::new()));
    }

    // Switched off for the project or the instance, a module still takes away what it made.
    for module in &tx.app().modules {
        module.examples_removing(tx, access.id)?;
    }

    let marked: HashSet<Id> = query_all(
        tx,
        "SELECT i.id FROM project_example e JOIN issue i ON i.id = e.item_id AND i.project_id = e.project_id WHERE e.project_id = ?1 AND e.kind = ?2",
        (access.id, EXAMPLE_ISSUE),
        |row| row.get(0),
    )?
    .into_iter()
    .collect();
    let children: Vec<(Id, Id)> = query_all(
        tx,
        "SELECT c.id, c.parent_id FROM issue c WHERE c.parent_id IN (SELECT item_id FROM project_example WHERE project_id = ?1 AND kind = ?2)",
        (access.id, EXAMPLE_ISSUE),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut doomed: Vec<Id> = removable(marked, &children).into_iter().collect();
    doomed.sort_unstable();
    let mut files = Vec::new();

    for issue_id in doomed {
        files.extend(delete_issue(tx, issue_id)?);
    }

    // A sprint or version goes once none of its issues is left; a completed sprint is history.
    let sprints: Vec<Id> = query_all(
        tx,
        "SELECT s.id FROM project_example e JOIN sprint s ON s.id = e.item_id AND s.project_id = e.project_id
         WHERE e.project_id = ?1 AND e.kind = ?2 AND s.state != 'closed' AND NOT EXISTS (SELECT 1 FROM issue WHERE sprint_id = s.id) ORDER BY s.id",
        (access.id, EXAMPLE_SPRINT),
        |row| row.get(0),
    )?;

    for sprint_id in sprints {
        delete_sprint(tx, user, sprint_id)?;
    }

    let versions: Vec<Id> = query_all(
        tx,
        "SELECT v.id FROM project_example e JOIN version v ON v.id = e.item_id AND v.project_id = e.project_id
         WHERE e.project_id = ?1 AND e.kind = ?2 AND NOT EXISTS (SELECT 1 FROM issue WHERE version_id = v.id) ORDER BY v.id",
        (access.id, EXAMPLE_VERSION),
        |row| row.get(0),
    )?;

    for version_id in versions {
        delete_version(tx, user, version_id)?;
    }

    // What is left was kept: it is theirs now.
    let left = counts_by_kind(tx, access.id)?;
    tx.execute("DELETE FROM project_example WHERE project_id = ?1", [access.id])?;

    let gone = |kind: &str| before.get(kind).copied().unwrap_or(0) - left.get(kind).copied().unwrap_or(0);
    let removed = ExamplesRemoved {
        issues: gone(EXAMPLE_ISSUE),
        pages: gone(EXAMPLE_PAGE),
        sprints: gone(EXAMPLE_SPRINT),
        versions: gone(EXAMPLE_VERSION),
        kept: left.values().sum(),
    };
    tx.emit("project.examples_removed", Some(access.id), None, serde_json::to_value(&removed)?)?;

    Ok((removed, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(items: &[Id]) -> HashSet<Id> {
        items.iter().copied().collect()
    }

    #[test]
    fn what_hangs_on_an_example_keeps_every_example_above_it() {
        // 9 is somebody's, under 3: 3 stays, and so do 2 above it and 1 above that.
        assert_eq!(removable(ids(&[1, 2, 3]), &[(2, 1), (3, 2), (9, 3)]), ids(&[]));
        // 9 is under 2: 2 and 1 stay, while 3 and 4 beside them go.
        assert_eq!(removable(ids(&[1, 2, 3, 4]), &[(2, 1), (9, 2), (4, 3)]), ids(&[3, 4]));
        // Nothing of anybody's under them: all go.
        assert_eq!(removable(ids(&[1, 2, 3, 4]), &[(2, 1), (4, 3)]), ids(&[1, 2, 3, 4]));
    }
}
