//! The storage of each mirrored page's locked elements (see `convert.rs`), kept as Confluence
//! wrote it, by the hash the page's Markdown names it with. Written with the page's body when
//! the import stores a new version of it, and the only place a locked element is written back
//! to Confluence from: whatever the Markdown says, a locked element is honoured only if it is
//! one of its page's.

use std::collections::BTreeMap;

use hub_app::db::query_all;
use hub_app::{ApiResult, Tx};
use hub_core::Id;
use rusqlite::Connection;

/// The locked elements of a page, by hash.
pub fn of_page(connection: &Connection, page_id: Id) -> ApiResult<BTreeMap<String, String>> {
    let rows = query_all(connection, "SELECT hash, storage FROM confluence_locked WHERE page_id = ?1", [page_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    Ok(rows.into_iter().collect())
}

/// Replaces the locked elements of a page with those of the version just stored.
pub(crate) fn replace(tx: &Tx, page_id: Id, locked: &BTreeMap<String, String>) -> ApiResult<()> {
    tx.execute("DELETE FROM confluence_locked WHERE page_id = ?1", [page_id])?;

    for (hash, storage) in locked {
        tx.execute("INSERT INTO confluence_locked (page_id, hash, storage) VALUES (?1, ?2, ?3)", (page_id, hash, storage))?;
    }

    Ok(())
}
