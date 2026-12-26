//! What ties a wiki space to its space in Confluence (TEAM-65). A space created from Confluence in
//! the New space dialog is either copied once or kept in sync:
//!
//! - **Copied once** (`mode: copy`): once the pages are stored, the tie is let go of in the same
//!   transaction, so the space and its pages are ordinary ones here and nothing is ever read from
//!   Confluence or sent there again. A copy that left pages out (`failed`) keeps the tie, since only
//!   a sync can bring them; an owner lets go of it by hand afterwards.
//! - **Kept in sync** (`mode: sync`): two-way sync is on from the start, so that the pages open for
//!   editing as soon as they are stored, switched on in the name of whoever asked for it and written
//!   to the audit log as the switch by hand writes it.
//!
//! An owner can also let go of the tie of a space imported earlier (`POST /imports/{key}/release`),
//! refused while a page holds edits not sent to Confluence, waits to be created there or to be moved
//! to its trash (TEAM-58), or the space is being synced. Letting go is written to the
//! organization's audit log (TEAM-63) with the space in Confluence it was tied to.
//! An import without a mode leaves the space a mirror, as it always did, and nothing lets go of the
//! spaces imported before this by itself.
//!
//! An organization that is to be deleted (TEAM-63) or suspended (TEAM-178) can only be read: its
//! owners' requests to import, sync or let go are refused with 423 `org_frozen`, and an import or
//! sync that was under way when it became frozen stores nothing (`import::store_pages`) and sends
//! nothing more to Confluence (`push`). The spaces being imported or synced (`running`) are noted in
//! this process only, so they never hold up the deletion.

use hub_app::db::{query_all, query_one};
use hub_app::services::audit::{self, Target};
use hub_app::services::org_deletion;
use hub_app::{auth, Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::{AuditKind, Id};
use hub_mod_wiki::store::{self, SpaceRecord};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::convert;
use crate::import::{self, ImportConfig, SOURCE};
use crate::locked;
use crate::push;
use crate::running;
use crate::types::{ConfluenceImportMode, ConfluenceImportReport, ConfluenceTie};

/// An import from the New space dialog: into a new space, ending the way `mode` asks, for `requester`.
#[derive(Debug, Clone)]
pub struct Start {
    pub mode: ConfluenceImportMode,
    pub requester: AuthUser,
}

/// Where the Confluence settings of the organization are in its audit log.
pub(crate) fn audit_target() -> Target {
    Target::new("settings", None, "confluence")
}

/// Refuses an import into a new space whose key is taken.
pub(crate) fn taken(key: &str) -> ApiError {
    ApiError::conflict(format!("The space {key} already exists; choose another key for the new space"))
}

/// Checked first in the transaction that stores the import: whoever asked for it still owns the
/// organization (an import of a large space takes a while), and the space is still new.
pub(crate) fn check_start(tx: &Tx, start: &Start, org_id: Id, target_key: &str) -> ApiResult<()> {
    auth::refreshed(tx.app(), tx, &start.requester)?
        .filter(AuthUser::is_owner)
        .ok_or_else(|| ApiError::conflict("Whoever started the import no longer owns the organization"))?;

    match store::space_by_key(tx, org_id, target_key)? {
        Some(space) => Err(taken(&space.key)),
        None => Ok(()),
    }
}

/// Right after the space of an import kept in sync is created: two-way sync on, in the name of the
/// requester, as the switch by hand records it.
pub(crate) fn begin_two_way(tx: &Tx, space: &SpaceRecord, start: &Start) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO confluence_import (space_id, last_run_at, last_report, two_way) VALUES (?1, ?2, '{}', 1)
         ON CONFLICT (space_id) DO UPDATE SET two_way = 1",
        (space.id, &tx.now),
    )?;

    import::audit_two_way(tx, &start.requester.actor(), space.org_id, &space.key, false, true)
}

/// Last in the transaction that stores the import: a copy lets go of the tie unless pages were left
/// out. The report says what became of the tie.
pub(crate) fn finish(tx: &Tx, space: &SpaceRecord, start: &Start, report: &mut ConfluenceImportReport) -> ApiResult<()> {
    report.tie = Some(match start.mode {
        ConfluenceImportMode::Sync => ConfluenceTie::TwoWay,
        ConfluenceImportMode::Copy if !report.failed.is_empty() => ConfluenceTie::Kept,
        ConfluenceImportMode::Copy => {
            release(tx, space, &start.requester.actor())?;
            ConfluenceTie::Released
        }
    });

    Ok(())
}

/// Refuses while a page of the space holds edits that are not in Confluence, waits to be created
/// there, or waits to be moved to its trash: letting go would leave them here only, with nobody
/// told. Each refusal names a page and the way out.
fn require_nothing_unsent(connection: &Connection, space: &SpaceRecord) -> ApiResult<()> {
    let held: Option<(i64, String, String)> = query_one(
        connection,
        "SELECT (SELECT count(*) FROM confluence_push h JOIN wiki_page p ON p.id = h.page_id WHERE p.space_id = ?1), p.title, h.reason
         FROM confluence_push h JOIN wiki_page p ON p.id = h.page_id WHERE p.space_id = ?1 ORDER BY p.title COLLATE NOCASE, p.id LIMIT 1",
        [space.id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;

    // With two-way sync off a sync sends nothing, so it clears neither kind of page.
    let two_way = push::is_two_way(connection, space.id)?;

    if let Some((count, title, reason)) = held {
        return Err(ApiError::conflict(if two_way {
            format!(
                "Pages whose edits Confluence did not take: {count} ({title} among them: {reason}). Put them right and sync the space, or detach those pages, before letting go of Confluence"
            )
        } else {
            format!(
                "Pages whose edits Confluence did not take: {count} ({title} among them: {reason}). Put them right, switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence"
            )
        }));
    }

    let unsent = store::unsent_pages(connection, space.id)?;

    if let Some(first) = unsent.iter().min_by_key(|page| (page.title.to_lowercase(), page.id)) {
        let (count, title) = (unsent.len(), &first.title);

        return Err(ApiError::conflict(if two_way {
            format!("Pages with edits not sent to Confluence yet: {count} ({title} among them). Sync the space, or detach those pages, before letting go of Confluence")
        } else {
            format!(
                "Pages with edits not sent to Confluence yet: {count} ({title} among them). Switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence"
            )
        }));
    }

    // Pages made here that Confluence does not have yet (TEAM-58): letting go would leave them
    // waiting for a sync that never comes.
    let queued: Option<(i64, String)> = query_one(
        connection,
        "SELECT (SELECT count(*) FROM confluence_create c JOIN wiki_page p ON p.id = c.page_id WHERE p.space_id = ?1), p.title
         FROM confluence_create c JOIN wiki_page p ON p.id = c.page_id WHERE p.space_id = ?1 ORDER BY p.title COLLATE NOCASE, p.id LIMIT 1",
        [space.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    if let Some((count, title)) = queued {
        return Err(ApiError::conflict(if two_way {
            format!(
                "Pages made here that wait to be created in Confluence: {count} ({title} among them). Sync the space, moving or renaming those it does not create, or delete those pages here, before letting go of Confluence"
            )
        } else {
            format!(
                "Pages made here that wait to be created in Confluence: {count} ({title} among them). Switch two-way sync on and sync the space, moving or renaming those it does not create, or delete those pages here, before letting go of Confluence"
            )
        }));
    }

    // Pages deleted here with the trash asked for, which only a space synced both ways keeps
    // (switching it off makes them deletes made here only, as letting go does).
    if two_way {
        let trashes = store::trash_requests(connection, space.id)?;

        if let Some(first) = trashes.iter().min_by_key(|request| (request.title.to_lowercase(), request.source_id.clone())) {
            let (count, title) = (trashes.len(), &first.title);

            return Err(ApiError::conflict(format!(
                "Pages deleted here that wait to be moved to the Confluence trash: {count} ({title} among them). Sync the space, or switch two-way sync off to keep them deleted here only, before letting go of Confluence"
            )));
        }
    }

    Ok(())
}

/// Lets go of the tie between `space` and Confluence on behalf of `actor`: the space and its pages
/// stay as ordinary ones, open for editing, and what only a mirror needs goes (the import's
/// configuration and last report, two-way sync, the storage of locked elements, the pages detached
/// earlier, the pages deleted here only). A page that names locked elements gets a new version in which each reads as what it
/// says ([`convert::unlock`]), since nothing keeps them in Confluence any more. Refused while a
/// page holds edits not sent, waits to be created in Confluence or to be moved to its trash; whoever calls this has made sure that the space is not being synced.
/// It cannot be undone, so the audit log says who let go, and of which space in Confluence.
pub(crate) fn release(tx: &Tx, space: &SpaceRecord, actor: &Actor) -> ApiResult<()> {
    require_nothing_unsent(tx, space)?;

    let remote = ImportConfig::of(space).map(|config| config.space_key).filter(|key| !key.is_empty());
    let mut changes = Map::new();
    changes.insert("confluenceSpace".to_string(), audit::change(remote.clone(), Value::Null));

    if push::is_two_way(tx, space.id)? {
        changes.insert("twoWay".to_string(), audit::change(true, false));
    }

    audit::record(tx, actor, space.org_id, AuditKind::SettingsChanged, audit_target(), json!({ "space": space.key, "changes": changes }))?;

    let marked: Vec<(Id, String)> = query_all(
        tx,
        "SELECT id, body FROM wiki_page WHERE space_id = ?1 AND instr(body, ?2) > 0",
        (space.id, format!("{}:", convert::LOCKED)),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut unlocked = Vec::new();

    for (page_id, body) in marked {
        let readable = convert::unlock(&body, &locked::of_page(tx, page_id)?);

        if readable != body {
            store::rewrite_body(tx, page_id, &readable, "Elements kept from Confluence made ordinary text on letting go of Confluence")?;
            unlocked.push(page_id);
        }
    }

    store::refresh_links(tx, &unlocked)?;
    tx.execute("DELETE FROM confluence_locked WHERE page_id IN (SELECT id FROM wiki_page WHERE space_id = ?1)", [space.id])?;
    tx.execute("DELETE FROM confluence_import WHERE space_id = ?1", [space.id])?;
    // The pages lose their source here, which takes whatever `confluence_push` held of them too
    // (trigger `confluence_push_detached`), and the pages deleted here only are forgotten; nothing
    // is held or waits to be created or trashed, or this was refused above. With
    // `confluence_import` gone, a page made in the space later is not queued for Confluence
    // (trigger `confluence_create_queued`).
    store::release_space(tx, space.id)?;
    tx.emit_in(space.org_id, "confluence.released", space.project_id, json!({ "wikiSpaceKey": space.key, "spaceKey": remote }))?;

    Ok(())
}

/// An owner lets go of the tie of the space `wiki_space_key` of their organization. A space of
/// another organization is as missing as one that is not a Confluence import.
pub fn release_by_owner(app: &App, user: &AuthUser, wiki_space_key: &str) -> ApiResult<()> {
    let space = app
        .read(|connection| store::space_by_key(connection, user.org, wiki_space_key))?
        .filter(|space| space.source == SOURCE)
        .ok_or_else(|| ApiError::not_found("Import"))?;

    running::unless_running(app, user.org, &space.key, || {
        app.write(user.actor(), |tx| {
            // The organization may have become frozen since the request came (TEAM-63).
            org_deletion::refuse_if_frozen(tx, user.org)?;

            // Read again where it is written: it may have been let go of meanwhile.
            let space = store::space_by_key(tx, user.org, &space.key)?.filter(|space| space.source == SOURCE).ok_or_else(|| ApiError::not_found("Import"))?;

            release(tx, &space, &user.actor())
        })
    })
}
