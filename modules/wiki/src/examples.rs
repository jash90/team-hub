//! The sample pages of a project started from a built-in template (TEAM-65): written into a space
//! of the project's own when the project is made, each one recorded in the core's
//! `project_example`, and taken away again by "Remove examples".

use std::collections::HashSet;

use hub_app::access::ProjectAccess;
use hub_app::db::query_all;
use hub_app::services::orgs;
use hub_app::services::templates::{mark_example, removable, EXAMPLE_PAGE};
use hub_app::{ApiError, ApiResult, Tx};
use hub_core::demo::DemoLanguage;
use hub_core::templates::ProjectTemplate;
use hub_core::Id;
use serde_json::json;

use crate::links;
use crate::pages;
use crate::spaces::{self, NewSpace};

/// The longest a space key may be (`hub_core::keys::is_project_key`).
const MAX_KEY: usize = 10;

/// The project's key when its organization has no space of that key yet, or else the key with
/// the first number that makes it free (`WEB2`, `WEB3`, …), cut to fit.
fn free_space_key(tx: &Tx, org_id: Id, key: &str) -> ApiResult<String> {
    if spaces::space_by_key(tx, org_id, key)?.is_none() {
        return Ok(key.to_string());
    }

    for number in 2..100 {
        let suffix = number.to_string();
        let candidate = format!("{}{suffix}", &key[..key.len().min(MAX_KEY - suffix.len())]);

        if spaces::space_by_key(tx, org_id, &candidate)?.is_none() {
            return Ok(candidate);
        }
    }

    Err(ApiError::conflict(format!("The space key {key} is already taken")))
}

/// A space for the project, named like it (cut to the longest name a space may have), with the
/// template's pages in `language`.
pub fn add_pages(tx: &Tx, project: &ProjectAccess, template: &ProjectTemplate, language: DemoLanguage) -> ApiResult<()> {
    if template.pages.is_empty() {
        return Ok(());
    }

    let org_id = orgs::project_org(tx, project.id)?;
    let name: String = tx.query_row("SELECT name FROM project WHERE id = ?1", [project.id], |row| row.get(0))?;
    let name: String = name.chars().take(spaces::MAX_NAME).collect();
    let key = free_space_key(tx, org_id, &project.key)?;
    let space = spaces::create_space(
        tx,
        &NewSpace { org_id, key: &key, name: &name, description: "", project_id: Some(project.id), source: "local", source_ref: None },
    )?;
    let mut made: Vec<Id> = Vec::with_capacity(template.pages.len());

    for page in template.pages {
        let parent = page.parent.map(|parent| made[parent]);
        let id = pages::create_page(tx, &space, page.title.pick(language), page.body.pick(language), parent)?;
        mark_example(tx, project.id, EXAMPLE_PAGE, id)?;
        made.push(id);
    }

    Ok(())
}

/// Deletes the project's sample pages that are still in one of its spaces and have no page of
/// somebody's under them, with their history, search entries and links.
pub fn remove_pages(tx: &Tx, project_id: Id) -> ApiResult<()> {
    let marked: HashSet<Id> = query_all(
        tx,
        "SELECT p.id FROM project_example e JOIN wiki_page p ON p.id = e.item_id JOIN wiki_space s ON s.id = p.space_id
         WHERE e.project_id = ?1 AND e.kind = ?2 AND s.project_id = ?1",
        (project_id, EXAMPLE_PAGE),
        |row| row.get(0),
    )?
    .into_iter()
    .collect();
    let children: Vec<(Id, Id)> = query_all(
        tx,
        "SELECT c.id, c.parent_id FROM wiki_page c WHERE c.parent_id IN (SELECT item_id FROM project_example WHERE project_id = ?1 AND kind = ?2)",
        (project_id, EXAMPLE_PAGE),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut doomed: Vec<Id> = removable(marked, &children).into_iter().collect();
    doomed.sort_unstable();

    for id in doomed {
        let page = pages::load_page(tx, id)?;
        let space = spaces::space_by_id(tx, page.space_id)?.ok_or_else(|| ApiError::not_found("Space"))?;

        links::forget_pages(tx, "SELECT ?1 AS id", [id])?;
        tx.execute("DELETE FROM wiki_fts WHERE rowid = ?1", [id])?;
        tx.execute("DELETE FROM wiki_page WHERE id = ?1", [id])?;
        tx.emit_in(space.org_id, "page.deleted", space.project_id, json!({ "pageId": id, "spaceKey": space.key, "title": page.title, "pages": 1 }))?;
    }

    Ok(())
}
