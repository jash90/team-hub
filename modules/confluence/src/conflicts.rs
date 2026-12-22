//! Resolving the conflicts of two-way sync (TEAM-58). A page edited here that Confluence changed
//! too since the version the edits started from is held, with both versions, and locked
//! (`push::hold`). Whoever may see the page can compare them; an owner of the organization
//! decides which one stays:
//!
//! - Confluence's: the version Confluence has at that moment is read, as a sync reads it, and
//!   stored as the page's newest version with its locked elements; the edits made here stay in the
//!   page's history as the versions before it, so nothing is lost. The page matches Confluence
//!   again and is open or locked as a sync would leave it.
//! - team-hub's: the edits go to Confluence with the next sync, on top of the version that was
//!   shown. A sync checks the version as it does for every edit: if Confluence changed the page
//!   again since, nothing is written and the page is held again. Refused when that sync would
//!   refuse the edits anyway (Confluence's version has elements the copy here cannot keep, say),
//!   as found when the conflict was recorded: the conflict then stays, for Confluence's version.
//!
//! Either needs the comparison that was shown to be the one still recorded, and each is written to
//! the organization's audit log (TEAM-63) under the name of the owner who resolved it. Neither is
//! done while the space is being imported or synced, and none of those starts while a conflict in
//! it is being resolved (`running.rs`): a sync holds the pages it read when it began, and would
//! hold the page again over the resolution. An organization that is to be deleted or suspended
//! resolves nothing (423, by the request's extractor and again where the resolution is written).
//! Letting go of the space is refused anyway while a page of it is held (`link.rs`), and takes the
//! conflicts with it.

use hub_app::db::{query_all, query_one};
use hub_app::services::account_deletion::{DELETED_NAME, THEIR_ORGS};
use hub_app::services::audit::{self, Target};
use hub_app::services::org_deletion;
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::diff::{diff_lines, DiffLine};
use hub_core::{AuditKind, Id, User};
use hub_mod_wiki::store::{self, ImportedPage, SpaceRecord};
use hub_mod_wiki::types::WikiPage;
use rusqlite::Connection;
use serde_json::json;

use crate::client;
use crate::convert::convert_storage;
use crate::import::{self, SOURCE};
use crate::locked;
use crate::push::{self, NO_BODY};
use crate::running;
use crate::types::{ConfluenceConflict, ConfluenceKeep, ConfluenceResolution, ConfluenceResolved};

pub const NO_CONFLICT: &str = "This page has no conflict with Confluence to resolve";
pub const CHANGED: &str = "The conflict changed since it was shown, as a sync read Confluence again; look at both versions again";
pub const UNREAD: &str = "Confluence's version of this page could not be read; sync the space again to compare both versions";
pub const ONE_WAY: &str =
    "This space is not synced both ways with Confluence, so the edits made here cannot go there; switch two-way sync on first, or keep Confluence's version";
pub const OTHER_SITE: &str = "The organization now reaches another Confluence site than the one this page came from; sync the space first";
pub const UNCONVERTIBLE: &str = "Confluence's version of this page could not be converted to Markdown; detach the page to keep the edits made here";

/// Who writes Confluence's version into the page, as the import does.
const LABEL: &str = "Confluence";

/// What is recorded about a page held as a conflict.
#[derive(Debug, Clone)]
struct Held {
    base_version: i64,
    remote_version: Option<i64>,
    remote_body: Option<String>,
    since: String,
    found_by: Option<String>,
    edits_refused: Option<String>,
}

fn held(connection: &Connection, page_id: Id) -> ApiResult<Option<Held>> {
    query_one(
        connection,
        "SELECT h.base_version, h.remote_version, h.remote_body, h.since, u.name, h.edits_refused FROM confluence_push h LEFT JOIN user u ON u.id = h.by_user
         WHERE h.page_id = ?1 AND h.state = 'conflict'",
        [page_id],
        |row| {
            Ok(Held {
                base_version: row.get(0)?,
                remote_version: row.get(1)?,
                remote_body: row.get(2)?,
                since: row.get(3)?,
                found_by: row.get(4)?,
                edits_refused: row.get(5)?,
            })
        },
    )
}

/// The page `user` may see through the wiki: one of a project that switched the wiki off is
/// missing here too, as under the wiki's own routes.
fn visible_page(connection: &Connection, user: &AuthUser, page_id: Id) -> ApiResult<(WikiPage, store::SpaceAccess)> {
    store::page_access(connection, &user.through("wiki"), page_id)
}

/// The page `user` may see, with its space, and what is recorded about its conflict; a page of a
/// space that is not a Confluence import has none.
fn page_and_conflict(connection: &Connection, user: &AuthUser, page_id: Id) -> ApiResult<(WikiPage, SpaceRecord, Option<Held>)> {
    let (page, access) = visible_page(connection, user, page_id)?;
    let conflict = if access.space.source == SOURCE && page.source_id.is_some() { held(connection, page_id)? } else { None };

    Ok((page, access.space, conflict))
}

/// Refuses to resolve a conflict other than the one shown: Confluence's version `shown`. A
/// version whose body could not be read was shown to nobody.
fn require_shown(held: Option<Held>, shown: i64) -> ApiResult<Held> {
    let held = held.ok_or_else(|| ApiError::conflict(NO_CONFLICT))?;

    match (held.remote_version, &held.remote_body) {
        (None, _) | (_, None) => Err(ApiError::conflict(UNREAD)),
        (Some(version), _) if version != shown => Err(ApiError::conflict(CHANGED)),
        (Some(_), Some(_)) => Ok(held),
    }
}

/// Who saved the edits of a page not sent to Confluence, in the order they first did.
fn editors(connection: &Connection, page_id: Id) -> ApiResult<Vec<String>> {
    let names: Vec<String> = query_all(
        connection,
        "SELECT u.name FROM wiki_revision r JOIN wiki_page p ON p.id = r.page_id JOIN user u ON u.id = r.author_id
         WHERE r.page_id = ?1 AND r.version > coalesce(p.synced_version, p.version) ORDER BY r.version",
        [page_id],
        |row| row.get(0),
    )?;
    let mut unique: Vec<String> = Vec::new();

    for name in names {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }

    Ok(unique)
}

/// What the edits made here change in Confluence's version, line by line; nothing when that version
/// could not be read: compared with no body, every line would read as only here, as if Confluence's
/// page were empty.
fn lines(held: &Held, local_body: &str) -> Vec<DiffLine> {
    match (held.remote_version, held.remote_body.as_deref()) {
        (Some(_), Some(remote_body)) => diff_lines(remote_body, local_body),
        _ => Vec::new(),
    }
}

/// The conflict of a page the viewer may see, with both versions; none when the page has none.
pub fn conflict(connection: &Connection, user: &AuthUser, page_id: Id) -> ApiResult<Option<ConfluenceConflict>> {
    let (page, space, held) = page_and_conflict(connection, user, page_id)?;
    let Some(held) = held else {
        return Ok(None);
    };

    Ok(Some(ConfluenceConflict {
        page_id,
        title: page.title,
        wiki_space_key: space.key,
        base_version: held.base_version,
        local_version: page.version,
        lines: lines(&held, &page.body),
        local_body: page.body,
        remote_version: held.remote_version,
        remote_body: held.remote_body,
        editors: editors(connection, page_id)?,
        since: held.since,
        found_by: held.found_by,
        source_url: page.source_url,
        two_way: push::is_two_way(connection, space.id)?,
        edits_refused: held.edits_refused,
        can_resolve: user.is_owner(),
    }))
}

/// Writes a resolution to the organization's audit log, under the name of the owner who resolved it.
fn audit_resolution(tx: &Tx, user: &AuthUser, space: &SpaceRecord, title: &str, kept: ConfluenceKeep, confluence_version: i64) -> ApiResult<()> {
    let kept = match kept {
        ConfluenceKeep::Confluence => "Confluence",
        ConfluenceKeep::TeamHub => "team-hub",
    };

    audit::record(
        tx,
        &user.actor(),
        space.org_id,
        AuditKind::SettingsChanged,
        Target::new("settings", None, SOURCE),
        json!({ "space": space.key, "page": title, "conflictKept": kept, "confluenceVersion": confluence_version }),
    )
}

fn announce(tx: &Tx, space: &SpaceRecord, page_id: Id, title: &str) -> ApiResult<()> {
    tx.emit_in(space.org_id, "page.updated", space.project_id, json!({ "pageId": page_id, "spaceKey": space.key, "title": title, "change": "conflict-resolved" }))
}

/// Keeps the edits made here: they go to Confluence with the next sync, on top of Confluence's
/// version `shown`. Nothing is sent now, so nothing can be overwritten: the sync checks the version.
fn keep_team_hub(app: &App, user: &AuthUser, page_id: Id, shown: i64) -> ApiResult<ConfluenceResolved> {
    app.write(user.actor(), |tx| {
        // The organization may have become frozen since the request came (TEAM-63).
        org_deletion::refuse_if_frozen(tx, user.org)?;

        let (page, space, held) = page_and_conflict(tx, user, page_id)?;
        let held = require_shown(held, shown)?;

        if !push::is_two_way(tx, space.id)? {
            return Err(ApiError::conflict(ONE_WAY));
        }

        // The sync would refuse the edits on top of the version shown, and the conflict would be
        // gone with Confluence's version: it stays, for that version to be kept.
        if let Some(reason) = held.edits_refused {
            return Err(ApiError::conflict(reason));
        }

        // The edits stay unsent (`synced_version` is not moved), now on top of the version shown.
        tx.execute("UPDATE wiki_page SET source_version = ?1 WHERE id = ?2 AND source_id IS NOT NULL", (shown, page_id))?;
        push::release(tx, page_id)?;
        store::set_lock(tx, page_id, false, None)?;
        audit_resolution(tx, user, &space, &page.title, ConfluenceKeep::TeamHub, shown)?;
        announce(tx, &space, page_id, &page.title)?;

        Ok(ConfluenceResolved { page_id, kept: ConfluenceKeep::TeamHub, version: page.version, edits_version: page.version, source_version: shown })
    })
}

/// Keeps Confluence's version: reads it from Confluence, as a sync does, and stores it in place of
/// the edits made here, which stay in the page's history.
async fn keep_confluence(app: &App, user: &AuthUser, page_id: Id, shown: i64) -> ApiResult<ConfluenceResolved> {
    let viewer = user.clone();
    let (page, space) = app
        .run(move |app| {
            app.read(|connection| {
                let (page, space, held) = page_and_conflict(connection, &viewer, page_id)?;
                require_shown(held, shown)?;

                Ok((page, space))
            })
        })
        .await?;
    let org_id = user.org;
    // Outside any read: through the Atlassian connection the token may be renewed first.
    let client = app.run_blocking(move |app| client::connect(app, org_id)).await?;
    let site = client.site().to_string();
    let checked = space.clone();

    app.run(move |app| {
        app.read(|connection| {
            import::require_same_site(connection, &checked, &site)?;

            // Synced one way, the space follows the site reached now, whose page of this id is
            // another page until a sync has stored it.
            if import::moved(&checked, &site) {
                return Err(ApiError::conflict(OTHER_SITE));
            }

            Ok(())
        })
    })
    .await?;

    let source_id = page.source_id.clone().ok_or_else(|| ApiError::conflict(NO_CONFLICT))?;
    let remote = tokio::task::spawn_blocking(move || client.page(&source_id))
        .await
        .map_err(|error| ApiError::internal(format!("the request to Confluence stopped: {error}")))??;
    let storage = remote.storage.clone().ok_or_else(|| ApiError::conflict(NO_BODY))?;
    let converted = std::panic::catch_unwind(|| convert_storage(&storage)).map_err(|_| ApiError::conflict(UNCONVERTIBLE))?;
    let reason = push::lock_reason(&storage);
    let user = user.clone();

    app.run(move |app| {
        app.write(Actor::system(LABEL), |tx| {
            // The organization may have become frozen while Confluence was read (TEAM-63).
            org_deletion::refuse_if_frozen(tx, user.org)?;

            let (_, _, held) = page_and_conflict(tx, &user, page_id)?;
            require_shown(held, shown)?;

            let message = format!("Version {} from Confluence, kept by {} in place of the edits made here", remote.version, user.name);
            let imported = ImportedPage {
                source_id: &remote.id,
                source_version: remote.version,
                source_url: Some(&remote.url).filter(|url| !url.is_empty()).map(String::as_str),
                title: &remote.title,
                body: &converted.markdown,
                parent_id: None,
            };
            let version = store::take_source_version(tx, page_id, &imported, &message)?.ok_or_else(|| ApiError::conflict(NO_CONFLICT))?;

            // The locked elements belong to the version whose Markdown names them.
            locked::replace(tx, page_id, &converted.locked)?;
            push::release(tx, page_id)?;

            // Open or locked as a sync leaves a page it stores.
            let two_way = push::is_two_way(tx, space.id)?;
            store::set_lock(tx, page_id, !two_way || reason.is_some(), if two_way { reason } else { None })?;
            store::refresh_links(tx, &[page_id])?;

            let title: String = tx.query_row("SELECT title FROM wiki_page WHERE id = ?1", [page_id], |row| row.get(0))?;
            audit_resolution(tx, &user, &space, &title, ConfluenceKeep::Confluence, remote.version)?;
            announce(tx, &space, page_id, &title)?;

            Ok(ConfluenceResolved { page_id, kept: ConfluenceKeep::Confluence, version, edits_version: version - 1, source_version: remote.version })
        })
    })
    .await
}

/// Puts `DELETED_NAME` where the history of a page says that `person`, whose account is being deleted,
/// kept Confluence's version (`keep_confluence`). Only the name tells whose it is (`THEIR_ORGS`).
pub fn forget_name(tx: &Tx, person: &User) -> ApiResult<()> {
    let kept_by = |name: &str| format!(" from Confluence, kept by {name} in place of the edits made here");
    tx.execute(
        &format!(
            "UPDATE wiki_revision SET message = replace(message, ?2, ?3) WHERE message LIKE 'Version %' AND instr(message, ?2) > 0
             AND page_id IN (SELECT g.id FROM wiki_page g JOIN wiki_space s ON s.id = g.space_id WHERE s.org_id IN ({THEIR_ORGS}))"
        ),
        (person.id, kept_by(&person.name), kept_by(DELETED_NAME)),
    )?;

    Ok(())
}

/// Resolves the conflict of a page, for an owner of the organization the page is in, unless its
/// space is being imported or synced. Goes on to its end when the request is dropped, with the
/// space noted as being resolved in until then.
pub async fn resolve(app: &App, user: &AuthUser, page_id: Id, resolution: ConfluenceResolution) -> ApiResult<ConfluenceResolved> {
    let viewer = user.clone();

    // A page the caller may not see is missing for them, whatever their role.
    let space_key = app.run(move |app| app.read(|connection| visible_page(connection, &viewer, page_id).map(|(_, access)| access.space.key))).await?;
    user.require_owner()?;

    let resolving = running::resolving(app, user.org, &space_key)?;
    let app = app.clone();
    let user = user.clone();

    running::to_the_end(resolving, async move {
        match resolution.keep {
            ConfluenceKeep::TeamHub => app.run(move |app| keep_team_hub(app, &user, page_id, resolution.remote_version)).await,
            ConfluenceKeep::Confluence => keep_confluence(&app, &user, page_id, resolution.remote_version).await,
        }
    })
    .await
}
