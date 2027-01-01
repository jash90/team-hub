//! The knowledge base: spaces of Markdown pages in a tree, with history, search, and links
//! to the issues the pages talk about. `README.md` lists the routes.

mod examples;
mod links;
mod pages;
mod routes;
mod search;
mod seed;
mod spaces;
pub mod store;
mod templates;
mod tools;
pub mod types;

use axum::Router;
use hub_app::db::query_all;
use hub_app::access::ProjectAccess;
use hub_app::services::org_deletion;
use hub_app::services::retention::Removed;
use hub_app::{ApiResult, App, AuthUser, Event, Module, ModuleMeta, ToolSpec, Tx};
use hub_app::services::exports::OrgTable;
use hub_core::templates::ProjectTemplate;
use hub_core::{DemoLanguage, Id, IssueRow, QuickHit};
use rusqlite::types::Value;
use rusqlite::Connection;

use crate::links::DOCUMENTS;
use crate::spaces::visible_spaces;
use crate::types::{WikiIssuePage, WikiIssuePanel};

pub struct WikiModule;

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE wiki_space (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    project_id INTEGER REFERENCES project (id) ON DELETE SET NULL,
    source TEXT NOT NULL DEFAULT 'local',
    source_ref TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE wiki_page (
    id INTEGER PRIMARY KEY,
    space_id INTEGER NOT NULL REFERENCES wiki_space (id) ON DELETE CASCADE,
    parent_id INTEGER REFERENCES wiki_page (id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    position INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    author_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    updated_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    source_id TEXT,
    source_version INTEGER,
    source_url TEXT,
    locked INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX wiki_page_by_parent ON wiki_page (space_id, parent_id, position);
CREATE INDEX wiki_page_by_parent_only ON wiki_page (parent_id);
CREATE UNIQUE INDEX wiki_page_by_source ON wiki_page (space_id, source_id) WHERE source_id IS NOT NULL;

CREATE TABLE wiki_revision (
    id INTEGER PRIMARY KEY,
    page_id INTEGER NOT NULL REFERENCES wiki_page (id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    author_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    author_label TEXT,
    message TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    UNIQUE (page_id, version)
);

-- Imported pages that were detached: the importer skips their source from then on.
CREATE TABLE wiki_detached (
    space_id INTEGER NOT NULL REFERENCES wiki_space (id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    page_id INTEGER NOT NULL REFERENCES wiki_page (id) ON DELETE CASCADE,
    PRIMARY KEY (space_id, source_id)
);

-- Holds folded text (hub_core::text::fold); rowid is the page id.
CREATE VIRTUAL TABLE wiki_fts USING fts5 (title, body, tokenize = 'unicode61');
"#,
r#"
-- Organizations (TEAM-54): what was here belongs to organization 1. No default, so that a write
-- which forgets the organization cannot land in the first one.
ALTER TABLE wiki_space ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE wiki_space SET org_id = 1;
"#,
    r#"
-- Organizations (TEAM-54), second step. A version from before organizations may have run on this
-- database after the first step, during a rollback: what it wrote gets organization 1 here. From
-- now on a row without an organization is refused.
UPDATE wiki_space SET org_id = 1 WHERE org_id IS NULL;
CREATE TRIGGER wiki_space_needs_org BEFORE INSERT ON wiki_space WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'wiki_space needs an organization'); END;
CREATE TRIGGER wiki_space_keeps_org BEFORE UPDATE OF org_id ON wiki_space WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'wiki_space needs an organization'); END;
"#,
    r#"
-- foreign_keys: off
-- Space keys are unique within an organization (TEAM-61): two companies can each have space WEB.
-- The table is made again and its rows copied with their ids, so pages stay in their spaces; its
-- triggers come back by themselves (`Db::migrate`). The organization becomes NOT NULL, in place of
-- the trigger `wiki_space_needs_org`.
CREATE TABLE wiki_space_next (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    project_id INTEGER REFERENCES project (id) ON DELETE SET NULL,
    source TEXT NOT NULL DEFAULT 'local',
    source_ref TEXT,
    created_at TEXT NOT NULL,
    org_id INTEGER NOT NULL REFERENCES organization (id),
    UNIQUE (org_id, key)
);
INSERT INTO wiki_space_next (id, key, name, description, project_id, source, source_ref, created_at, org_id)
SELECT id, key, name, description, project_id, source, source_ref, created_at, org_id FROM wiki_space;
DROP TABLE wiki_space;
ALTER TABLE wiki_space_next RENAME TO wiki_space;
-- indexes and triggers come back here
DROP TRIGGER wiki_space_needs_org;
"#,
    r#"
-- The sample pages of a project started from a template (TEAM-65) are written down in the core's
-- `project_example`. A row goes with its page, also when the page goes with its space: SQLite gives
-- the id of a deleted row to the next one, and a page somebody writes later must never count as an
-- example. Page ids are unique across projects, so the page alone names the row.
CREATE TRIGGER project_example_page_gone AFTER DELETE ON wiki_page BEGIN
    DELETE FROM project_example WHERE kind = 'page' AND item_id = OLD.id;
END;
"#,
    r#"
-- Two-way sync (TEAM-58). `synced_version` is the version here that matches the page's version in
-- its source (`source_version`): set by the importer when it stores a version, and when the page's
-- edits were sent back to the source. A mirrored page whose version here is newer holds edits that
-- were not sent, and the importer never overwrites it. `locked_reason` says why a locked page
-- cannot be edited here, when there is more to it than that it mirrors its source.
ALTER TABLE wiki_page ADD COLUMN synced_version INTEGER;
UPDATE wiki_page SET synced_version = version WHERE source_id IS NOT NULL;
ALTER TABLE wiki_page ADD COLUMN locked_reason TEXT;
"#,
    r#"
-- Mirrored pages deleted here from a space synced both ways (TEAM-58), by their id in the source,
-- so that a sync does not bring them back. `trash` asks for the page to be moved to the source's
-- trash at the next sync; such a row goes once it is there, so that a page restored from that
-- trash comes back. The others stay: the page was deleted here only.
CREATE TABLE wiki_deleted (
    space_id INTEGER NOT NULL REFERENCES wiki_space (id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    title TEXT NOT NULL,
    trash INTEGER NOT NULL DEFAULT 0,
    deleted_at TEXT NOT NULL,
    by_user INTEGER REFERENCES user (id) ON DELETE SET NULL,
    PRIMARY KEY (space_id, source_id)
);
"#];

impl Module for WikiModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: "wiki",
            name: "Knowledge base",
            description: "Spaces of Markdown pages with history and search, linked to the issues they describe.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        let spaces = "SELECT id FROM wiki_space WHERE org_id = ?1";
        let pages = format!("SELECT id FROM wiki_page WHERE space_id IN ({spaces})");

        vec![
            OrgTable::of_org("wiki_space"),
            OrgTable::rows("wiki_page", format!("SELECT * FROM wiki_page WHERE space_id IN ({spaces})")),
            OrgTable::rows("wiki_revision", format!("SELECT * FROM wiki_revision WHERE page_id IN ({pages})")),
            OrgTable::rows("wiki_detached", format!("SELECT * FROM wiki_detached WHERE space_id IN ({spaces})")),
            OrgTable::rows("wiki_deleted", format!("SELECT * FROM wiki_deleted WHERE space_id IN ({spaces})")),
            OrgTable::left("wiki_fts", "the search index, made from the pages"),
        ]
    }

    fn org_link_ends(&self) -> Vec<(&'static str, String)> {
        vec![("page", "SELECT CAST(id AS TEXT) FROM wiki_page WHERE space_id IN (SELECT id FROM wiki_space WHERE org_id = ?1)".to_string())]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::router())
    }

    /// The project's spaces go with it: without it they would be open to everybody.
    fn project_deleting(&self, tx: &Tx, project_id: Id) -> ApiResult<()> {
        for space in spaces::of_project(tx, project_id)? {
            spaces::delete_space(tx, &space)?;
        }

        Ok(())
    }

    /// Every space of an organization that is being deleted (TEAM-63), its projects' too: the pages
    /// a batch at a time, with their entries of the search index and the links that name them,
    /// which no foreign key takes with them, then each space.
    fn org_deleting(&self, app: &App, org_id: Id) -> ApiResult<Vec<Removed>> {
        let pages = org_deletion::in_batches(app, |tx| {
            let batch = "SELECT p.id FROM wiki_page p JOIN wiki_space s ON s.id = p.space_id WHERE s.org_id = ?1 ORDER BY p.id LIMIT 200";
            let ids: Vec<Id> = query_all(tx, batch, [org_id], |row| row.get(0))?;

            if ids.is_empty() {
                return Ok(0);
            }

            let ids_json = serde_json::to_string(&ids)?;
            let pages = "SELECT value AS id FROM json_each(?1)";
            links::forget_pages(tx, pages, [&ids_json])?;
            tx.execute(&format!("DELETE FROM wiki_fts WHERE rowid IN ({pages})"), [&ids_json])?;
            tx.execute(&format!("DELETE FROM wiki_page WHERE id IN ({pages})"), [&ids_json])?;

            Ok(ids.len())
        })?;
        let spaces = org_deletion::in_batches(app, |tx| {
            let Some(space) = spaces::of_org(tx, org_id)?.into_iter().next() else { return Ok(0) };
            spaces::delete_space(tx, &space)?;

            Ok(1)
        })?;

        Ok(vec![Removed::rows("wiki pages", pages), Removed::rows("wiki spaces", spaces)])
    }

    /// A project started from a template gets a space of its own with the template's pages.
    fn template_applied(&self, tx: &Tx, project: &ProjectAccess, template: &ProjectTemplate, language: DemoLanguage) -> ApiResult<()> {
        examples::add_pages(tx, project, template, language)
    }

    fn examples_removing(&self, tx: &Tx, project_id: Id) -> ApiResult<()> {
        examples::remove_pages(tx, project_id)
    }

    fn on_event(&self, app: &App, event: &Event) {
        if event.kind != "issue.deleted" {
            return;
        }

        if let Err(error) = app.db.write(|tx| links::forget_deleted_issues(tx)) {
            tracing::warn!("could not drop page links of a deleted issue: {}", error.message);
        }
    }

    fn tools(&self) -> Vec<ToolSpec> {
        tools::specs()
    }

    fn call_tool(&self, app: &App, user: &AuthUser, name: &str, arguments: &serde_json::Value) -> Option<ApiResult<serde_json::Value>> {
        tools::call(app, user, name, arguments)
    }

    fn seed_demo(&self, app: &App, language: DemoLanguage) -> ApiResult<()> {
        seed::seed_demo(app, language)
    }

    fn search_fields(&self) -> &dyn hub_app::module::SearchFields {
        self
    }

    fn issue_presentation(&self) -> &dyn hub_app::module::IssuePresentation {
        self
    }
}

impl hub_app::module::SearchFields for WikiModule {
    fn quick_search(&self, connection: &Connection, viewer: &AuthUser, text: &str) -> ApiResult<Vec<QuickHit>> {
        search::quick_hits(connection, viewer, text)
    }
}

impl hub_app::module::IssuePresentation for WikiModule {
    /// The pages that mention or document the issue, newest first.
    fn issue_panel(&self, _app: &App, connection: &Connection, issue: &IssueRow, viewer: &AuthUser) -> ApiResult<Option<serde_json::Value>> {
        let (visible, mut params) = visible_spaces(viewer, "s");
        params.insert(0, Value::Text(issue.id.to_string()));

        let mut pages: Vec<WikiIssuePage> = Vec::new();
        let rows = query_all(
            connection,
            &format!(
                "SELECT p.id, s.key, p.title, l.relation, p.updated_at FROM link l
                 JOIN wiki_page p ON p.id = CAST(l.from_id AS INTEGER) JOIN wiki_space s ON s.id = p.space_id
                 WHERE l.to_kind = 'issue' AND l.to_id = ? AND l.from_kind = 'page' AND l.relation IN ('mentions', 'documents') AND {visible}
                 ORDER BY p.updated_at DESC, p.id"
            ),
            rusqlite::params_from_iter(params),
            |row| {
                Ok(WikiIssuePage { page_id: row.get(0)?, space_key: row.get(1)?, title: row.get(2)?, relation: row.get(3)?, updated_at: row.get(4)? })
            },
        )?;

        // A page that both mentions and documents the issue is listed once, as documenting it.
        for row in rows {
            match pages.iter_mut().find(|page| page.page_id == row.page_id) {
                Some(page) if row.relation == DOCUMENTS => page.relation = row.relation,
                Some(_) => {}
                None => pages.push(row),
            }
        }

        Ok(Some(serde_json::to_value(WikiIssuePanel { pages })?))
    }
}
