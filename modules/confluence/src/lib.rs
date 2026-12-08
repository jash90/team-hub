//! Imports Confluence spaces (Cloud and Server/Data Center) into the knowledge base as a
//! read-only mirror, and brings them up to date on request. `README.md` lists the routes.

mod client;
pub mod convert;
mod import;
pub mod locked;
mod routes;
pub mod to_storage;
pub mod types;

use axum::Router;
use hub_app::{App, Module, ModuleMeta};

pub struct ConfluenceModule;

const MIGRATIONS: &[&str] = &[
    r#"
-- The outcome of the last run of each import; the configuration itself lives on the space.
CREATE TABLE confluence_import (
    space_id INTEGER PRIMARY KEY REFERENCES wiki_space (id) ON DELETE CASCADE,
    last_run_at TEXT NOT NULL,
    last_report TEXT NOT NULL
);
"#,
    r#"
-- The storage of the elements of a mirrored page that its Markdown only names (locked elements:
-- macros, mentions, attachments and the like), exactly as Confluence wrote them, by the hash the
-- Markdown names them with. Replaced whenever the import stores a new version of the page.
CREATE TABLE confluence_locked (
    page_id INTEGER NOT NULL REFERENCES wiki_page (id) ON DELETE CASCADE,
    hash TEXT NOT NULL,
    storage TEXT NOT NULL,
    PRIMARY KEY (page_id, hash)
);
"#,
    r#"
-- Pages mirrored before locked elements were kept hold Markdown in which macros, mentions and
-- attachments were flattened to text, and have no locked elements. A version no page has makes
-- the next sync convert each of them again (NULL would read as version 0, which a page can have).
UPDATE wiki_page SET source_version = -1
WHERE source_id IS NOT NULL AND space_id IN (SELECT id FROM wiki_space WHERE source = 'confluence');
"#,
];

impl Module for ConfluenceModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: "confluence",
            name: "Confluence import",
            description: "Imports Confluence spaces into the knowledge base and keeps the copy up to date.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &["wiki"],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        MIGRATIONS
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::router())
    }
}
