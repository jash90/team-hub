//! What importing modules may do to the knowledge base. A module that mirrors another
//! system (Confluence) writes spaces and pages through these functions, never by hand, so
//! history, search and links stay right.
//!
//! An import runs in three steps: `upsert_space`, then `upsert_imported_page` for every page
//! with parents before their children, then `refresh_links` once for the pages written.
//!
//! A module that also writes pages back to their source (two-way sync) reads the pages edited
//! here since with `unsent_pages`, and says what the source took with `mark_sent`; a page made
//! here that the source took becomes a mirrored page with `mark_created` (`created_for_deleted`
//! when it was deleted here before the source answered). The importer never
//! overwrites a page with edits that were not sent. A mirrored page deleted here from such a
//! space is remembered (`deleted_sources`), and moved to the source's trash when the person
//! deleting it asked for that (`trash_requests`, `trashed`). When a page was changed on both
//! sides, the module may store the source's version in place of the edits made here
//! (`take_source_version`), which stay in the page's history.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use hub_app::db::query_all;
use hub_app::{ApiError, ApiResult, Tx};
use hub_core::text::truncate;
use hub_core::Id;
use rusqlite::Connection;

use crate::links::{self, Resolver};
use crate::pages::{self, Source};
use crate::spaces::{clean_key, create_space, NewSpace};
pub use crate::pages::page_access;
pub use crate::spaces::{access_to, space_access, space_by_key, spaces_by_source, SpaceAccess, SpaceRecord};

const MAX_TITLE: usize = 255;

pub struct ImportedSpace<'a> {
    /// The organization the import runs for.
    pub org_id: Id,
    pub key: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    /// The system the space mirrors, e.g. `confluence`.
    pub source: &'a str,
    /// Whatever the importer needs to run the same import again.
    pub source_ref: &'a serde_json::Value,
}

/// Whether `key` could be the key of a space.
pub fn is_space_key(key: &str) -> bool {
    clean_key(key).is_ok()
}

/// The space an import writes into: created on the first run, and on later runs given the
/// new `source_ref`. A space that exists but mirrors something else, or nothing, is refused.
pub fn upsert_space(tx: &Tx, space: &ImportedSpace) -> ApiResult<SpaceRecord> {
    let Some(existing) = space_by_key(tx, space.org_id, space.key)? else {
        return create_space(
            tx,
            &NewSpace {
                org_id: space.org_id,
                key: space.key,
                name: space.name,
                description: space.description,
                project_id: None,
                source: space.source,
                source_ref: Some(space.source_ref),
            },
        );
    };

    if existing.source != space.source {
        return Err(ApiError::conflict(format!(
            "The space {} already exists and is not a {} import; choose another key",
            existing.key, space.source
        )));
    }

    tx.execute("UPDATE wiki_space SET source_ref = ?1 WHERE id = ?2", (space.source_ref.to_string(), existing.id))?;

    Ok(SpaceRecord { source_ref: Some(space.source_ref.clone()), ..existing })
}

/// What is already here from the source: the stored version of each mirrored page, by its
/// id in the source. An importer uses it to skip converting pages that have not changed.
pub fn imported_versions(connection: &Connection, space_id: Id) -> ApiResult<HashMap<String, i64>> {
    let rows = query_all(
        connection,
        "SELECT source_id, coalesce(source_version, 0) FROM wiki_page WHERE space_id = ?1 AND source_id IS NOT NULL",
        [space_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    )?;

    Ok(rows.into_iter().collect())
}

/// Source ids of pages that were detached and now live their own life, with the page each became.
pub fn detached_sources(connection: &Connection, space_id: Id) -> ApiResult<HashMap<String, Id>> {
    let rows = query_all(connection, "SELECT source_id, page_id FROM wiki_detached WHERE space_id = ?1", [space_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Id>(1)?))
    })?;

    Ok(rows.into_iter().collect())
}

/// The mirrored pages of a space as (page id, source id, title).
pub fn imported_pages(connection: &Connection, space_id: Id) -> ApiResult<Vec<(Id, String, String)>> {
    query_all(
        connection,
        "SELECT id, source_id, title FROM wiki_page WHERE space_id = ?1 AND source_id IS NOT NULL ORDER BY title COLLATE NOCASE, id",
        [space_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

pub struct ImportedPage<'a> {
    pub source_id: &'a str,
    pub source_version: i64,
    pub source_url: Option<&'a str>,
    pub title: &'a str,
    /// Markdown. Not read when the stored version equals `source_version`.
    pub body: &'a str,
    /// The page (in this space) the page sits under.
    pub parent_id: Option<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    /// New here: stored locked, as version 1.
    Created,
    /// The source has a newer version: stored as a new revision.
    Updated,
    /// Same version as stored: content and history are not touched. Only its place in the
    /// tree follows the source, which can move a page without giving it a new version.
    Unchanged,
    /// Detached here earlier: not touched, and never will be.
    Detached,
    /// Edited here since the version it was last stored or sent as, and not sent: not touched,
    /// whatever the source has, so that no edit made here is lost. Its place still follows the
    /// source. `changed` says the source has another version than the one the edit started from.
    Unsent { changed: bool },
}

fn imported_title(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");

    if title.is_empty() {
        "Untitled".to_string()
    } else {
        truncate(&title, MAX_TITLE)
    }
}

/// Whether a mirrored page (`wiki_page`) holds edits not sent to its source: a person saved a
/// version of it after the one that matches the source. A version the importer stored is the
/// source's even when `synced_version` was not moved, as a binary from before two-way sync does
/// when it runs on this database again (a rollback).
const UNSENT: &str = "EXISTS (SELECT 1 FROM wiki_revision r WHERE r.page_id = wiki_page.id
    AND r.version > coalesce(wiki_page.synced_version, wiki_page.version) AND r.author_id IS NOT NULL)";

/// Stores one page of a mirrored space, matched by its id in the source, and says what
/// happened. The revision is signed with the transaction's actor (`Actor::system("Confluence")`).
/// The returned id is the local page, so the importer can hang children under it.
pub fn upsert_imported_page(tx: &Tx, space: &SpaceRecord, page: &ImportedPage) -> ApiResult<(Id, ImportOutcome)> {
    let detached: Option<Id> =
        hub_app::db::query_one(tx, "SELECT page_id FROM wiki_detached WHERE space_id = ?1 AND source_id = ?2", (space.id, page.source_id), |row| {
            row.get(0)
        })?;

    if let Some(page_id) = detached {
        return Ok((page_id, ImportOutcome::Detached));
    }

    let existing: Option<(Id, Option<i64>, bool)> = hub_app::db::query_one(
        tx,
        &format!("SELECT id, source_version, {UNSENT} FROM wiki_page WHERE space_id = ?1 AND source_id = ?2"),
        (space.id, page.source_id),
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let title = imported_title(page.title);
    let source = Source { id: page.source_id, version: page.source_version, url: page.source_url };

    let Some((id, stored_version, unsent)) = existing else {
        return Ok((pages::insert_page(tx, space.id, page.parent_id, &title, page.body, Some(&source))?, ImportOutcome::Created));
    };

    if unsent {
        pages::place(tx, space.id, id, page.parent_id)?;

        return Ok((id, ImportOutcome::Unsent { changed: stored_version != Some(page.source_version) }));
    }

    if stored_version == Some(page.source_version) {
        pages::place(tx, space.id, id, page.parent_id)?;

        return Ok((id, ImportOutcome::Unchanged));
    }

    let current = pages::load_page(tx, id)?;

    pages::write_version(tx, &current, &title, page.body, &format!("Version {} from {}", page.source_version, space.source))?;
    tx.execute(
        "UPDATE wiki_page SET source_version = ?1, source_url = ?2, synced_version = ?3 WHERE id = ?4",
        (page.source_version, page.source_url, current.version + 1, id),
    )?;
    pages::place(tx, space.id, id, page.parent_id)?;

    Ok((id, ImportOutcome::Updated))
}

/// Re-reads the issue mentions and `[[Title]]` links of the given pages. Called once after
/// all pages of an import are stored, so links between them resolve whatever their order.
pub fn refresh_links(tx: &Tx, page_ids: &[Id]) -> ApiResult<()> {
    let mut resolvers: HashMap<Id, Resolver> = HashMap::new();

    for page_id in page_ids {
        let (space_id, org_id, body): (Id, Id, String) = tx.query_row(
            "SELECT p.space_id, s.org_id, p.body FROM wiki_page p JOIN wiki_space s ON s.id = p.space_id WHERE p.id = ?1",
            [page_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let resolver = match resolvers.entry(org_id) {
            Entry::Occupied(found) => found.into_mut(),
            Entry::Vacant(slot) => slot.insert(Resolver::new(tx, org_id)?),
        };

        links::sync_page(tx, resolver, *page_id, space_id, &body)?;
    }

    Ok(())
}

/// Locks a mirrored page, with the reason when there is more to say than that it mirrors its
/// source, or opens it for editing here (two-way sync); an open page with a reason is one whose
/// edits the source did not take, still open so that they can be put right here.
pub fn set_lock(tx: &Tx, page_id: Id, locked: bool, reason: Option<&str>) -> ApiResult<()> {
    tx.execute(
        "UPDATE wiki_page SET locked = ?1, locked_reason = ?2 WHERE id = ?3 AND source_id IS NOT NULL",
        (locked, reason, page_id),
    )?;

    Ok(())
}

/// Locks every mirrored page of a space again, as a one-way mirror has them.
pub fn lock_all(tx: &Tx, space_id: Id) -> ApiResult<()> {
    tx.execute("UPDATE wiki_page SET locked = 1, locked_reason = NULL WHERE space_id = ?1 AND source_id IS NOT NULL", [space_id])?;

    Ok(())
}

/// Lets go of the source of a mirrored space: the space and every page of it become ordinary ones
/// here, open for editing, and the pages detached or deleted here earlier are no longer remembered,
/// since nothing will be imported into the space again. Whoever calls this has made sure that no
/// deleted page still waits to be moved to the source's trash. The source's own records of the space are the importing
/// module's to delete, in the same transaction.
pub fn release_space(tx: &Tx, space_id: Id) -> ApiResult<()> {
    tx.execute(
        "UPDATE wiki_page SET locked = 0, locked_reason = NULL, source_id = NULL, source_version = NULL, source_url = NULL, synced_version = NULL
         WHERE space_id = ?1 AND source_id IS NOT NULL",
        [space_id],
    )?;
    tx.execute("DELETE FROM wiki_detached WHERE space_id = ?1", [space_id])?;
    tx.execute("DELETE FROM wiki_deleted WHERE space_id = ?1", [space_id])?;
    tx.execute("UPDATE wiki_space SET source = 'local', source_ref = NULL WHERE id = ?1", [space_id])?;

    Ok(())
}

/// Saves `body` as a new version of a page, in the name of the transaction's actor, with the
/// search entry; its links are the caller's to refresh ([`refresh_links`]).
pub fn rewrite_body(tx: &Tx, page_id: Id, body: &str, message: &str) -> ApiResult<()> {
    let page = pages::load_page(tx, page_id)?;

    pages::write_version(tx, &page, &page.title, body, message)
}

/// Forgets which version in the source each mirrored page of a space is, when the space is synced
/// with another server whose pages of the same ids are other pages: each is stored again, and one
/// with edits not sent is held, since its edits started from none of that server's versions.
pub fn forget_source_versions(tx: &Tx, space_id: Id) -> ApiResult<()> {
    tx.execute("UPDATE wiki_page SET source_version = NULL WHERE space_id = ?1 AND source_id IS NOT NULL", [space_id])?;

    Ok(())
}

/// A mirrored page edited here since the version it was last stored or sent as.
#[derive(Debug, Clone, PartialEq)]
pub struct UnsentPage {
    pub id: Id,
    pub source_id: String,
    /// The version in the source the edits started from.
    pub source_version: i64,
    /// The version here that holds the edits.
    pub version: i64,
    pub title: String,
    pub body: String,
    /// Who saved the versions not sent, in the order they first did; the importer and other
    /// systems are not people and are left out.
    pub editors: Vec<String>,
    /// The versions not sent, newest first, as (version, body): the source may already have one
    /// of them, sent by a push whose answer was lost.
    pub revisions: Vec<(i64, String)>,
}

/// The mirrored pages of a space with edits that were not sent to the source.
pub fn unsent_pages(connection: &Connection, space_id: Id) -> ApiResult<Vec<UnsentPage>> {
    let mut pages = query_all(
        connection,
        &format!(
            "SELECT id, source_id, coalesce(source_version, 0), version, title, body, coalesce(synced_version, version) FROM wiki_page
             WHERE space_id = ?1 AND source_id IS NOT NULL AND {UNSENT} ORDER BY id"
        ),
        [space_id],
        |row| {
            Ok((
                UnsentPage {
                    id: row.get(0)?,
                    source_id: row.get(1)?,
                    source_version: row.get(2)?,
                    version: row.get(3)?,
                    title: row.get(4)?,
                    body: row.get(5)?,
                    editors: Vec::new(),
                    revisions: Vec::new(),
                },
                row.get::<_, i64>(6)?,
            ))
        },
    )?;

    for (page, synced) in &mut pages {
        let names: Vec<String> = query_all(
            connection,
            "SELECT u.name FROM wiki_revision r JOIN user u ON u.id = r.author_id WHERE r.page_id = ?1 AND r.version > ?2 ORDER BY r.version",
            (page.id, *synced),
            |row| row.get(0),
        )?;

        for name in names {
            if !page.editors.contains(&name) {
                page.editors.push(name);
            }
        }

        page.revisions = query_all(
            connection,
            "SELECT version, body FROM wiki_revision WHERE page_id = ?1 AND version > ?2 ORDER BY version DESC",
            (page.id, *synced),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
    }

    Ok(pages.into_iter().map(|(page, _)| page).collect())
}

/// Records that the source took version `version` of a page as its version `source_version`.
/// A version saved here meanwhile stays unsent, now against the new version in the source.
/// Nothing happens to a page that was detached meanwhile (its source is no longer `source_id`).
pub fn mark_sent(tx: &Tx, page_id: Id, source_id: &str, version: i64, source_version: i64) -> ApiResult<()> {
    tx.execute(
        "UPDATE wiki_page SET source_version = ?1, synced_version = ?2 WHERE id = ?3 AND source_id = ?4",
        (source_version, version, page_id, source_id),
    )?;

    Ok(())
}

/// Records that the source took page `page_id`, made here, as its page `source_id` at version
/// `source_version` (shown at `source_url`), from version `version` here: the page mirrors it from
/// now on. False, and nothing changes, when the page has a source by now, or when another page of
/// its space already mirrors `source_id`.
pub fn mark_created(tx: &Tx, page_id: Id, source_id: &str, source_version: i64, source_url: &str, version: i64) -> ApiResult<bool> {
    let changed = tx.execute(
        "UPDATE wiki_page SET source_id = ?2, source_version = ?3, source_url = ?4, synced_version = ?5
         WHERE id = ?1 AND source_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM wiki_page other WHERE other.space_id = wiki_page.space_id AND other.source_id = ?2)",
        rusqlite::params![page_id, source_id, source_version, source_url, version],
    )?;

    Ok(changed > 0)
}

/// The source ids of the mirrored pages deleted here from a space: a sync leaves each out, with
/// what is under it in the source.
pub fn deleted_sources(connection: &Connection, space_id: Id) -> ApiResult<HashSet<String>> {
    let rows = query_all(connection, "SELECT source_id FROM wiki_deleted WHERE space_id = ?1", [space_id], |row| row.get::<_, String>(0))?;

    Ok(rows.into_iter().collect())
}

/// Records that the source made its page `source_id` for a page made here and deleted before the
/// source's answer came: a sync leaves it out as a page deleted here, and the source keeps it, as
/// nobody asked for its trash. Nothing changes when a page of the space mirrors `source_id`.
pub fn created_for_deleted(tx: &Tx, space_id: Id, source_id: &str, title: &str) -> ApiResult<()> {
    tx.execute(
        "INSERT OR IGNORE INTO wiki_deleted (space_id, source_id, title, trash, deleted_at, by_user)
         SELECT ?1, ?2, ?3, 0, ?4, NULL WHERE NOT EXISTS (SELECT 1 FROM wiki_page WHERE space_id = ?1 AND source_id = ?2)",
        rusqlite::params![space_id, source_id, title, tx.now],
    )?;

    Ok(())
}

/// A mirrored page deleted here by someone who asked for it to go to the source's trash too.
#[derive(Debug, Clone, PartialEq)]
pub struct TrashRequest {
    pub source_id: String,
    pub title: String,
}

/// The pages of a space waiting to be moved to the source's trash, in the order they were deleted.
pub fn trash_requests(connection: &Connection, space_id: Id) -> ApiResult<Vec<TrashRequest>> {
    query_all(
        connection,
        "SELECT source_id, title FROM wiki_deleted WHERE space_id = ?1 AND trash = 1 ORDER BY deleted_at, source_id",
        [space_id],
        |row| Ok(TrashRequest { source_id: row.get(0)?, title: row.get(1)? }),
    )
}

/// Records that the source has moved the page to its trash: it is forgotten here, so that a sync
/// brings it back once it is restored there.
pub fn trashed(tx: &Tx, space_id: Id, source_id: &str) -> ApiResult<()> {
    tx.execute("DELETE FROM wiki_deleted WHERE space_id = ?1 AND source_id = ?2 AND trash = 1", (space_id, source_id))?;

    Ok(())
}

/// Turns the pages of a space waiting to go to the source's trash into pages deleted here only:
/// a space no longer synced both ways sends nothing, and must not send these should it be again.
pub fn keep_deleted_here(tx: &Tx, space_id: Id) -> ApiResult<()> {
    tx.execute("UPDATE wiki_deleted SET trash = 0 WHERE space_id = ?1", [space_id])?;

    Ok(())
}

/// Stores the source's version `source_version` of a mirrored page as its newest version, in place
/// of the edits made here, which stay in its history as the versions before: the page matches the
/// source again, holds no edits to send, and the importer treats it as any page it stored. The
/// revision is signed with the transaction's actor (`Actor::system("Confluence")`). Answers the
/// new version, or none when the page no longer mirrors `source_id` (detached or deleted).
pub fn take_source_version(tx: &Tx, page_id: Id, page: &ImportedPage, message: &str) -> ApiResult<Option<i64>> {
    let Some(current) = hub_app::db::query_one(tx, "SELECT 1 FROM wiki_page WHERE id = ?1 AND source_id = ?2", (page_id, page.source_id), |row| {
        row.get::<_, i64>(0)
    })?
    .map(|_| pages::load_page(tx, page_id))
    .transpose()?
    else {
        return Ok(None);
    };
    let version = current.version + 1;

    pages::write_version(tx, &current, &imported_title(page.title), page.body, message)?;
    tx.execute(
        "UPDATE wiki_page SET source_version = ?1, source_url = coalesce(?2, source_url), synced_version = ?3 WHERE id = ?4",
        (page.source_version, page.source_url, version, page_id),
    )?;

    Ok(Some(version))
}
