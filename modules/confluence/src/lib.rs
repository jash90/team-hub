//! Imports Confluence spaces (Cloud and Server/Data Center) into the knowledge base as a
//! mirror, and brings them up to date on request. A space an owner switches to two-way sync
//! also sends the edits made in the wiki back to Confluence when it is synced (`push.rs`), with
//! the pages made there and the deleted pages someone asked to move to Confluence's trash; a page
//! changed on both sides is shown with both versions, and an owner chooses which one stays
//! (`conflicts.rs`). A space created from Confluence is copied once or kept in sync, and an owner
//! can let go of the tie of a mirrored space (`link.rs`). `README.md` lists the routes.

mod client;
mod conflicts;
pub mod convert;
mod import;
pub mod link;
pub mod locked;
mod push;
mod routes;
pub mod running;
pub mod to_storage;
pub mod types;

use axum::Router;
use hub_app::{AfterDeletion, ApiResult, App, Module, ModuleMeta, Tx};
use hub_app::services::exports::OrgTable;
use hub_core::{Id, User};
use rusqlite::Connection;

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
    r#"
-- Two-way sync (TEAM-58), off for every space until an owner switches it on.
ALTER TABLE confluence_import ADD COLUMN two_way INTEGER NOT NULL DEFAULT 0;

-- The edits of a mirrored page that could not be sent to Confluence, and why: 'conflict' when
-- Confluence has another version than the one the edit started from (`base_version`; both bodies
-- are kept and neither side is overwritten), 'refused' when the page cannot be written back as
-- it is. Gone once the edits are sent, or once the page no longer holds edits that were not sent.
CREATE TABLE confluence_push (
    page_id INTEGER PRIMARY KEY REFERENCES wiki_page (id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    reason TEXT NOT NULL,
    base_version INTEGER NOT NULL,
    remote_version INTEGER,
    local_body TEXT NOT NULL,
    remote_body TEXT,
    since TEXT NOT NULL,
    by_user INTEGER REFERENCES user (id) ON DELETE SET NULL
);

-- A detached page keeps its edits here as an ordinary page; nothing of it is held any longer.
CREATE TRIGGER confluence_push_detached AFTER UPDATE OF source_id ON wiki_page WHEN NEW.source_id IS NULL BEGIN
    DELETE FROM confluence_push WHERE page_id = NEW.id;
END;
"#,
    r#"
-- Pages made here in a space synced both ways (TEAM-58), waiting to be created in Confluence at
-- the next sync ('created'), under the Confluence page of the page they sit under. Queued as the
-- page is made, whichever way it is made; a page made while the space was synced one way, and a
-- page detached, are not. Gone once Confluence has the page (it then mirrors it), or with the page.
CREATE TABLE confluence_create (
    page_id INTEGER PRIMARY KEY REFERENCES wiki_page (id) ON DELETE CASCADE,
    since TEXT NOT NULL,
    by_user INTEGER REFERENCES user (id) ON DELETE SET NULL
);

CREATE TRIGGER confluence_create_queued AFTER INSERT ON wiki_page
WHEN NEW.source_id IS NULL AND EXISTS (SELECT 1 FROM confluence_import WHERE space_id = NEW.space_id AND two_way = 1) BEGIN
    INSERT INTO confluence_create (page_id, since, by_user) VALUES (NEW.id, NEW.created_at, NEW.author_id);
END;
"#,
    r#"
-- Why the edits of a page held as a conflict could not go on top of Confluence's version either
-- (TEAM-58): what the next sync would refuse them for, were they kept. Then only Confluence's
-- version can be kept. NULL when they could go, and for a page refused rather than in conflict.
ALTER TABLE confluence_push ADD COLUMN edits_refused TEXT;

-- A conflict held before was never checked for that, and may sit next to the body of an older
-- version than the one recorded: its body counts as not read, so nobody chooses until the next
-- sync reads Confluence's version again and checks the edits against it.
UPDATE confluence_push SET remote_body = NULL WHERE state = 'conflict';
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

    /// Who kept Confluence's version of a page is named in the page's history.
    fn account_deleting(&self, tx: &Tx, person: &User) -> ApiResult<Option<AfterDeletion>> {
        conflicts::forget_name(tx, person)?;

        Ok(None)
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        let spaces = "SELECT id FROM wiki_space WHERE org_id = ?1";

        vec![
            OrgTable::rows("confluence_import", format!("SELECT * FROM confluence_import WHERE space_id IN ({spaces})")),
            OrgTable::rows(
                "confluence_locked",
                format!("SELECT * FROM confluence_locked WHERE page_id IN (SELECT id FROM wiki_page WHERE space_id IN ({spaces}))"),
            ),
            OrgTable::rows(
                "confluence_push",
                format!("SELECT * FROM confluence_push WHERE page_id IN (SELECT id FROM wiki_page WHERE space_id IN ({spaces}))"),
            ),
            OrgTable::rows(
                "confluence_create",
                format!("SELECT * FROM confluence_create WHERE page_id IN (SELECT id FROM wiki_page WHERE space_id IN ({spaces}))"),
            ),
        ]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::router())
    }

    /// A space switched to two-way sync sends its changes back to Confluence.
    fn writes_back(&self, connection: &Connection, space_id: Id) -> ApiResult<bool> {
        push::is_two_way(connection, space_id)
    }
}
