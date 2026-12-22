//! Two-way sync (TEAM-58): the edits made in the wiki to the pages of a space an owner switched
//! to two-way sync go back to Confluence when the space is synced, before it is fetched again.
//!
//! A page goes back only on top of the version it was last imported or sent as. When Confluence
//! has another version, nothing is written on either side: the page is held as a conflict with
//! both bodies, unless that version already reads as one of the versions not sent (an edit
//! Confluence took whose answer was lost), which counts as that version sent. A page is refused, and held with the reason, when
//! writing it back would lose something: what `to_storage::write_back_losses` finds on the page as Confluence has it now,
//! attachments (not handled here yet), elements Confluence has that the copy here does not keep,
//! and locked elements removed in the wiki. Moves and renames are not sent; the title goes back
//! as Confluence has it. Pushes run outside any transaction, one page at a time, each recorded as
//! soon as it is done, in a task that goes on when the request that started it is dropped.
//!
//! Before the edits, the same sync moves the pages deleted here with "also move it to the
//! Confluence trash" to the trash (never purged), and creates the pages made here, parents
//! first, each under the Confluence page of the page it sits under when it is created; a page
//! whose parent is not in Confluence yet waits for it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use hub_app::db::{query_all, query_one};
use hub_app::services::{accounts, org_deletion};
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::text::truncate;
use hub_core::Id;
use hub_mod_wiki::store::{self, SpaceRecord, UnsentPage};
use rusqlite::Connection;

use crate::client::{self, is_not_found, Client, Made, Put, RemotePage, NO_DELETE};
use crate::convert::{convert_storage, WriteBackLoss};
use crate::import::{self, ImportConfig, SOURCE};
use crate::locked;
use crate::to_storage::{markdown_to_storage, write_back_losses};
use crate::types::{ConfluenceFailure, ConfluenceHeldPage, ConfluenceImportReport};

pub const NO_BODY: &str = "Confluence sent no body for this page";
pub const ATTACHMENTS: &str = "Pages with attachments can be edited only in Confluence for now";
pub const FORMATTING: &str = "Confluence formats this page in ways the wiki cannot keep (such as underline, colour or alignment); edit it in Confluence";
pub const MERGED_CELLS: &str = "This page has merged table cells, which the wiki cannot keep; edit it in Confluence";
pub const CELL_STRUCTURE: &str = "This page has table cells with several paragraphs, lists or blocks, which the wiki cannot keep; edit it in Confluence";
pub const INLINE_COMMENTS: &str = "This page has inline comments, which writing it back from the wiki would resolve; edit it in Confluence";
pub const INEXACT: &str = "This page does not come back from the wiki exactly as Confluence has it; edit it in Confluence";
// Only remedies that get the page out: a change made in Confluence meanwhile makes it a conflict.
pub const NOT_KEPT: &str = "Confluence has elements on this page that the copy here does not keep, so these edits cannot be sent; detach the page to keep them here";
pub const MISSING: &str = "Elements kept from Confluence (such as macros) were removed from this page here; restore them from the page's history, or detach the page";
pub const STOPPED: &str = "The push of this page to Confluence stopped unexpectedly; it goes with the next sync";
pub const CONFLICT: &str = "The page was changed in Confluence after the version these edits started from; neither side was overwritten";
pub const ROOTED: &str = "This space was imported from one Confluence page down, so a page at its top would land outside it in Confluence; move this page under another page to create it there";
pub const NOT_ABOVE: &str = "The page above this one is not in Confluence and will not be sent there; move this page under a page that is to create it in Confluence";
pub const TITLE_TAKEN: &str = "Confluence already has another page with this title in the space; rename this page to create it there";

const MAX_MESSAGE: usize = 255;

/// What a held page says on it, where its editors see it: that its edits were not sent, why,
/// and that Confluence's changes to it wait as long as they do.
pub fn held_reason(reason: &str) -> String {
    format!(
        "These edits were not sent to Confluence. {reason}. Until they are, changes made in Confluence do not arrive here; detaching the page keeps the edits here as an ordinary page"
    )
}

/// Why the page, as Confluence has it in `storage`, cannot be edited in the wiki and written back.
pub fn lock_reason(storage: &str) -> Option<&'static str> {
    if storage.contains("<ri:attachment") {
        return Some(ATTACHMENTS);
    }

    let losses = std::panic::catch_unwind(|| write_back_losses(storage)).unwrap_or_else(|_| vec![WriteBackLoss::Inexact]);

    losses.first().map(|loss| match loss {
        WriteBackLoss::Formatting => FORMATTING,
        WriteBackLoss::MergedCells => MERGED_CELLS,
        WriteBackLoss::CellStructure => CELL_STRUCTURE,
        WriteBackLoss::InlineComments => INLINE_COMMENTS,
        WriteBackLoss::Inexact => INEXACT,
    })
}

/// What to do with the edits of a page, given the page as Confluence has it now.
#[derive(Debug, Clone, PartialEq)]
pub enum Prepared {
    /// Write this storage as the next version.
    Write(String),
    /// Confluence has another version than `base_version`.
    Conflict,
    Refused(&'static str),
}

/// Decides, without the network, whether `body` (Markdown edited on top of Confluence's version
/// `base_version`) can go back to Confluence, whose page is now `remote`; `locked` is the storage
/// of the page's locked elements, the only place they are written back from.
pub fn prepare(base_version: i64, body: &str, locked: &BTreeMap<String, String>, remote: &RemotePage) -> Prepared {
    if remote.version != base_version {
        return Prepared::Conflict;
    }

    let Some(storage) = remote.storage.as_deref() else {
        return Prepared::Refused(NO_BODY);
    };

    if let Some(reason) = lock_reason(storage) {
        return Prepared::Refused(reason);
    }

    // A page whose copy here was made before its locked elements were kept, or by another
    // converter, has Markdown in which they are flattened to text: written back, they would go.
    let kept = std::panic::catch_unwind(|| convert_storage(storage).locked).unwrap_or_default();

    if kept.keys().any(|id| !locked.contains_key(id)) {
        return Prepared::Refused(NOT_KEPT);
    }

    let Ok(exported) = std::panic::catch_unwind(|| markdown_to_storage(body, locked)) else {
        return Prepared::Refused(INEXACT);
    };

    if !exported.missing.is_empty() {
        return Prepared::Refused(MISSING);
    }

    Prepared::Write(exported.storage)
}

/// Why `body` could not go back on top of Confluence's version `remote` either, were that version
/// its base: what the sync after an owner keeps the edits of a page held as a conflict would
/// refuse them for. Then only Confluence's version can be kept (or the page detached). Locked
/// elements removed here are no such reason: that refusal leaves the page open to put them back.
pub(crate) fn refused_on_top(body: &str, locked: &BTreeMap<String, String>, remote: &RemotePage) -> Option<&'static str> {
    match prepare(remote.version, body, locked, remote) {
        Prepared::Refused(MISSING) | Prepared::Write(_) | Prepared::Conflict => None,
        Prepared::Refused(reason) => Some(reason),
    }
}

/// Whether the page as Confluence has it reads as `body` would once written back: both go
/// through the same converter, so storage Confluence rewrote on save and Markdown not written
/// the way the converter writes it still compare equal.
fn already_there(body: &str, locked: &BTreeMap<String, String>, remote: &RemotePage) -> bool {
    let Some(storage) = remote.storage.as_deref() else {
        return false;
    };

    std::panic::catch_unwind(|| {
        let ours = convert_storage(&markdown_to_storage(body, locked).storage);
        let theirs = convert_storage(storage);

        ours.markdown == theirs.markdown && ours.locked == theirs.locked
    })
    .unwrap_or(false)
}

/// Whether the page as Confluence has it already reads as one of the versions here not sent: an
/// edit Confluence took whose answer was lost. That is no conflict, and holding the page would
/// lock it; the next push records the version as sent.
pub(crate) fn taken(connection: &Connection, page_id: Id, remote: &RemotePage) -> ApiResult<bool> {
    let bodies: Vec<String> = query_all(
        connection,
        "SELECT r.body FROM wiki_revision r JOIN wiki_page p ON p.id = r.page_id
         WHERE r.page_id = ?1 AND r.version > coalesce(p.synced_version, p.version)",
        [page_id],
        |row| row.get(0),
    )?;

    if bodies.is_empty() {
        return Ok(false);
    }

    let locked = locked::of_page(connection, page_id)?;

    Ok(bodies.iter().any(|body| already_there(body, &locked, remote)))
}

/// The version message Confluence shows: who edited the page here, by name only.
pub fn version_message(editors: &[String], fallback: &str) -> String {
    let names = if editors.is_empty() { fallback.to_string() } else { editors.join(", ") };

    truncate(&format!("Edited in team-hub by {names}"), MAX_MESSAGE)
}

/// What became of one page's edits.
enum Outcome {
    /// Confluence has version `local` here as its version `remote`.
    Sent { local: i64, remote: i64 },
    Held { state: &'static str, reason: &'static str, remote_version: Option<i64>, remote_body: Option<String>, edits_refused: Option<&'static str> },
    Failed(String),
}

fn markdown_of(storage: Option<&str>) -> Option<String> {
    let storage = storage?;

    std::panic::catch_unwind(|| convert_storage(storage).markdown).ok()
}

/// The newest version here not sent that the page as Confluence has it already reads as.
fn sent_as(page: &UnsentPage, locked: &BTreeMap<String, String>, remote: &RemotePage) -> Option<i64> {
    page.revisions.iter().find(|(_, body)| already_there(body, locked, remote)).map(|(version, _)| *version)
}

fn push_page(client: &Client, page: &UnsentPage, locked: &BTreeMap<String, String>, message: &str) -> Outcome {
    let remote = match client.page(&page.source_id) {
        Ok(remote) => remote,
        Err(error) => return Outcome::Failed(error.message),
    };
    let conflict = |remote: &RemotePage| Outcome::Held {
        state: "conflict",
        reason: CONFLICT,
        remote_version: Some(remote.version),
        remote_body: markdown_of(remote.storage.as_deref()),
        edits_refused: refused_on_top(&page.body, locked, remote),
    };

    match prepare(page.source_version, &page.body, locked, &remote) {
        Prepared::Conflict => match sent_as(page, locked, &remote) {
            Some(local) => Outcome::Sent { local, remote: remote.version },
            None => conflict(&remote),
        },
        Prepared::Refused(reason) => Outcome::Held { state: "refused", reason, remote_version: Some(remote.version), remote_body: None, edits_refused: None },
        Prepared::Write(storage) => match client.update_page(&page.source_id, &remote.title, page.source_version + 1, &storage, message) {
            Ok(Put::Saved(version)) => Outcome::Sent { local: page.version, remote: version },
            // Changed in Confluence between the read and the write, or an earlier try of this
            // write was taken although its answer was lost: what it has now decides.
            Ok(Put::Stale) => match client.page(&page.source_id) {
                Ok(now) => match sent_as(page, locked, &now) {
                    Some(local) => Outcome::Sent { local, remote: now.version },
                    None => conflict(&now),
                },
                Err(_) => Outcome::Held { state: "conflict", reason: CONFLICT, remote_version: None, remote_body: None, edits_refused: None },
            },
            Err(error) => Outcome::Failed(error.message),
        },
    }
}

/// Records why a page's edits were not sent; replaces what was recorded before, keeping when and
/// by whom while nothing about it changed. A page deleted or detached meanwhile has nothing to
/// record. The page says so, with the reason, and is locked: more edits would only pile up
/// unsent on top. Only a page whose locked elements were removed here stays open, since putting
/// them back here is how it gets out. Confluence's body is kept from before only while its
/// version is the one recorded: a body that could not be read is never shown as a newer
/// version's. `edits_refused` is why the edits could not go on top of `remote_version` either.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hold(
    tx: &Tx,
    page_id: Id,
    state: &str,
    reason: &str,
    base_version: i64,
    remote_version: Option<i64>,
    local_body: &str,
    remote_body: Option<&str>,
    edits_refused: Option<&str>,
) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO confluence_push (page_id, state, reason, base_version, remote_version, local_body, remote_body, since, by_user, edits_refused)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 WHERE EXISTS (SELECT 1 FROM wiki_page WHERE id = ?1 AND source_id IS NOT NULL)
         ON CONFLICT (page_id) DO UPDATE SET
             since = CASE WHEN state = ?2 AND base_version = ?4 AND remote_version IS ?5 AND local_body = ?6 THEN since ELSE ?8 END,
             by_user = CASE WHEN state = ?2 AND base_version = ?4 AND remote_version IS ?5 AND local_body = ?6 THEN by_user ELSE ?9 END,
             remote_body = CASE WHEN remote_version IS ?5 THEN coalesce(?7, remote_body) ELSE ?7 END,
             state = ?2, reason = ?3, base_version = ?4, remote_version = ?5, local_body = ?6, edits_refused = ?10",
        rusqlite::params![page_id, state, reason, base_version, remote_version, local_body, remote_body, tx.now, tx.actor.user_id, edits_refused],
    )?;
    store::set_lock(tx, page_id, reason != MISSING, Some(&held_reason(reason)))?;

    Ok(())
}

/// Forgets what was recorded about a page's edits: they were sent, or there are none left to send.
pub(crate) fn release(tx: &Tx, page_id: Id) -> ApiResult<()> {
    tx.execute("DELETE FROM confluence_push WHERE page_id = ?1", [page_id])?;

    Ok(())
}

/// Whether the space (of the organization) is synced both ways.
pub fn is_two_way(connection: &Connection, space_id: Id) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT two_way FROM confluence_import WHERE space_id = ?1", [space_id], |row| row.get::<_, bool>(0))?.unwrap_or(false))
}

/// Records what became of one page's edits, and adds it to the report.
fn record(tx: &Tx, page: &UnsentPage, outcome: Outcome, report: &mut ConfluenceImportReport) -> ApiResult<()> {
    match outcome {
        Outcome::Sent { local, remote } => {
            store::mark_sent(tx, page.id, &page.source_id, local, remote)?;
            release(tx, page.id)?;
            // Open again: a page Confluence takes edits for can be edited here. The import after
            // the push does not get to it when a later save is still on top, or when it fails.
            store::set_lock(tx, page.id, false, None)?;
            report.pushed += 1;
        }
        Outcome::Held { state, reason, remote_version, remote_body, edits_refused } => {
            hold(tx, page.id, state, reason, page.source_version, remote_version, &page.body, remote_body.as_deref(), edits_refused)?;

            let held = ConfluenceHeldPage { page_id: page.id, title: page.title.clone(), reason: reason.to_string() };

            if state == "conflict" {
                report.conflicts.push(held);
            } else {
                report.refused.push(held);
            }
        }
        Outcome::Failed(reason) => report.failed.push(ConfluenceFailure { title: page.title.clone(), reason }),
    }

    Ok(())
}

/// A page made here in a two-way space, waiting to be created in Confluence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NewPage {
    pub id: Id,
    pub title: String,
    pub body: String,
    /// The version here that is sent.
    pub version: i64,
    pub parent_id: Option<Id>,
    /// Who saved its versions, in the order they first did.
    pub editors: Vec<String>,
    /// Its versions, newest first, as (version, body): a push whose answer was lost may have
    /// created it in Confluence as one of them.
    pub revisions: Vec<(i64, String)>,
}

/// Each page of a space: the page it sits under, its Confluence id, and whether it waits to be
/// created there.
pub(crate) type Tree = HashMap<Id, (Option<Id>, Option<String>, bool)>;

fn tree_of(connection: &Connection, space_id: Id) -> ApiResult<Tree> {
    let rows = query_all(
        connection,
        "SELECT p.id, p.parent_id, p.source_id, EXISTS (SELECT 1 FROM confluence_create c WHERE c.page_id = p.id) FROM wiki_page p WHERE p.space_id = ?1",
        [space_id],
        |row| Ok((row.get::<_, Id>(0)?, (row.get(1)?, row.get(2)?, row.get(3)?))),
    )?;

    Ok(rows.into_iter().collect())
}

fn depth(tree: &Tree, id: Id) -> usize {
    let mut depth = 0;
    let mut cursor = tree.get(&id).and_then(|(parent, _, _)| *parent);

    while let Some(parent) = cursor.filter(|_| depth < 100) {
        depth += 1;
        cursor = tree.get(&parent).and_then(|(parent, _, _)| *parent);
    }

    depth
}

/// The pages of a space waiting to be created in Confluence, parents before their children.
fn new_pages(connection: &Connection, space_id: Id, tree: &Tree) -> ApiResult<Vec<NewPage>> {
    let mut pages = query_all(
        connection,
        "SELECT p.id, p.title, p.body, p.version, p.parent_id FROM confluence_create c JOIN wiki_page p ON p.id = c.page_id
         WHERE p.space_id = ?1 AND p.source_id IS NULL ORDER BY p.id",
        [space_id],
        |row| {
            Ok(NewPage {
                id: row.get(0)?,
                title: row.get(1)?,
                body: row.get(2)?,
                version: row.get(3)?,
                parent_id: row.get(4)?,
                editors: Vec::new(),
                revisions: Vec::new(),
            })
        },
    )?;

    for page in &mut pages {
        let names: Vec<String> = query_all(
            connection,
            "SELECT u.name FROM wiki_revision r JOIN user u ON u.id = r.author_id WHERE r.page_id = ?1 ORDER BY r.version",
            [page.id],
            |row| row.get(0),
        )?;
        page.revisions = query_all(connection, "SELECT version, body FROM wiki_revision WHERE page_id = ?1 ORDER BY version DESC", [page.id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;

        for name in names {
            if !page.editors.contains(&name) {
                page.editors.push(name);
            }
        }
    }

    pages.sort_by_key(|page| depth(tree, page.id));

    Ok(pages)
}

/// Whether a space was imported from one page down: the top of the space here is not the top of
/// the space in Confluence.
fn rooted(config: &ImportConfig) -> bool {
    config.root_page_id.as_deref().is_some_and(|root| !root.trim().is_empty())
}

/// The pages of a space waiting to be created in Confluence that have a place there, each with
/// the Confluence page it goes under (none: the top of the space).
pub(crate) fn awaited(connection: &Connection, space_id: Id, config: &ImportConfig) -> ApiResult<Vec<(NewPage, Option<String>)>> {
    let tree = tree_of(connection, space_id)?;
    let rooted = rooted(config);

    Ok(new_pages(connection, space_id, &tree)?
        .into_iter()
        .filter_map(|page| match parent_of(page.parent_id, &tree, &HashMap::new(), rooted) {
            Parent::Top => Some((page, None)),
            Parent::Under(id) => Some((page, Some(id))),
            Parent::Waits | Parent::Refused(_) => None,
        })
        .collect())
}

/// The version of `page`, made here, that `found` is when it goes under `parent`: a page of
/// Confluence with its title, under that parent, reading as one of its versions is the page
/// itself, created by a push whose answer was lost, also when it was edited here since.
pub(crate) fn made_as(page: &NewPage, parent: Option<&str>, found: &RemotePage) -> Option<i64> {
    if found.title != page.title || found.ancestors.last().map(|ancestor| ancestor.id.as_str()) != parent {
        return None;
    }

    let none = BTreeMap::new();

    page.revisions.iter().find(|(_, body)| already_there(body, &none, found)).map(|(version, _)| *version)
}

/// Where a page made here goes in Confluence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Parent {
    /// At the top of the space.
    Top,
    /// Under this Confluence page.
    Under(String),
    /// Under a page made here that Confluence does not have yet.
    Waits,
    Refused(&'static str),
}

/// Where a page made here under `parent_id` goes, given the space's pages (`tree`) and the pages
/// created in Confluence by this sync so far (`created`). In a space imported from one page down
/// (`rooted`), the top of the space here is not the top of the space in Confluence.
pub(crate) fn parent_of(parent_id: Option<Id>, tree: &Tree, created: &HashMap<Id, String>, rooted: bool) -> Parent {
    let Some(parent_id) = parent_id else {
        return if rooted { Parent::Refused(ROOTED) } else { Parent::Top };
    };

    if let Some(id) = created.get(&parent_id) {
        return Parent::Under(id.clone());
    }

    match tree.get(&parent_id) {
        Some((_, Some(source_id), _)) => Parent::Under(source_id.clone()),
        Some((_, None, true)) => Parent::Waits,
        // Detached, or made while the space was synced one way: it will never be in Confluence.
        _ => Parent::Refused(NOT_ABOVE),
    }
}

/// What became of a page made here.
enum Creation {
    /// Confluence has the page, as the version here given.
    Created(RemotePage, i64),
    Refused(&'static str),
    Failed(String),
}

/// Whether the space leaves a Confluence page out: excluded from its import, or detached or
/// deleted here.
type LeftOut = dyn Fn(&RemotePage) -> bool + Send + Sync;

fn create_one(client: &Client, space_key: &str, page: &NewPage, parent: Option<&str>, message: &str, left_out: &LeftOut) -> Creation {
    let none = BTreeMap::new();
    let Ok(exported) = std::panic::catch_unwind(|| markdown_to_storage(&page.body, &none)) else {
        return Creation::Refused(INEXACT);
    };
    let ours = |found: &RemotePage| if left_out(found) { None } else { made_as(page, parent, found) };

    // Titles are unique within a space: a page with this one is this page, created by a sync whose
    // answer was lost, or another page. A page the space leaves out is never this page: taking it
    // over would bring it in here, open to edits and to the trash.
    match client.find_page(space_key, &page.title) {
        Ok(Some(found)) => {
            return match ours(&found) {
                Some(version) => Creation::Created(found, version),
                None => Creation::Refused(TITLE_TAKEN),
            }
        }
        Ok(None) => {}
        Err(error) => return Creation::Failed(error.message),
    }

    match client.create_page(space_key, &page.title, parent, &exported.storage, message) {
        Ok(Made::Page(created)) => Creation::Created(created, page.version),
        // Refused as clashing with a page the space has (409): this page, created by a try whose
        // answer was lost, or another page with this title, maybe one in the trash. Never a token
        // problem, and not a failure to try again: the page waits to be renamed.
        Ok(Made::Clash) => match client.find_page(space_key, &page.title) {
            Ok(Some(found)) => match ours(&found) {
                Some(version) => Creation::Created(found, version),
                None => Creation::Refused(TITLE_TAKEN),
            },
            Ok(None) => Creation::Refused(TITLE_TAKEN),
            Err(error) => Creation::Failed(error.message),
        },
        // Taken although its answer was lost, and refused when sent again: what Confluence has decides.
        Err(error) => match client.find_page(space_key, &page.title) {
            Ok(Some(found)) => match ours(&found) {
                Some(version) => Creation::Created(found, version),
                None => Creation::Failed(error.message),
            },
            _ => Creation::Failed(error.message),
        },
    }
}

/// Records what became of a page made here, and adds it to the report; answers its Confluence id
/// once it mirrors it.
fn record_creation(tx: &Tx, space_id: Id, page: &NewPage, outcome: Creation, report: &mut ConfluenceImportReport) -> ApiResult<Option<String>> {
    let (remote, version) = match outcome {
        Creation::Created(remote, version) => (remote, version),
        Creation::Refused(reason) => {
            report.refused.push(ConfluenceHeldPage { page_id: page.id, title: page.title.clone(), reason: reason.to_string() });
            return Ok(None);
        }
        Creation::Failed(reason) => {
            report.failed.push(ConfluenceFailure { title: page.title.clone(), reason });
            return Ok(None);
        }
    };

    // Confluence may have an earlier version than the page here has now: the versions after it
    // are edits still to send.
    if store::mark_created(tx, page.id, &remote.id, remote.version, &remote.url, version)? {
        tx.execute("DELETE FROM confluence_create WHERE page_id = ?1", [page.id])?;
        report.created_remote += 1;

        return Ok(Some(remote.id));
    }

    // Deleted here meanwhile: the page Confluence made is left out of the fetch as a page deleted
    // here is, so that it does not come back.
    if query_one(tx, "SELECT 1 FROM wiki_page WHERE id = ?1", [page.id], |row| row.get::<_, i64>(0))?.is_none() {
        store::created_for_deleted(tx, space_id, &remote.id, &page.title)?;

        return Ok(None);
    }

    // The page Confluence has with this title, under the same parent and reading the same, is
    // already mirrored by another page here: this one is not it.
    report.refused.push(ConfluenceHeldPage { page_id: page.id, title: page.title.clone(), reason: TITLE_TAKEN.to_string() });

    Ok(None)
}

/// Moves a page deleted here to Confluence's trash: true once it is no longer one of the pages
/// Confluence has, also when an earlier try took it (a page in the trash is not found).
fn trash_one(client: &Client, source_id: &str) -> Result<(), String> {
    let refused = match client.trash_page(source_id) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };

    match client.page(source_id) {
        Err(error) if is_not_found(&error) => Ok(()),
        // Confluence Data Center also says "not found" to an account that may not delete the page.
        Ok(_) if is_not_found(&refused) => Err(NO_DELETE.to_string()),
        _ => Err(refused.message),
    }
}

/// Nothing more goes to Confluence for an organization that became frozen meanwhile (TEAM-63), nor
/// in the name of `user_id`, who started the push, once their account is suspended (TEAM-181):
/// checked before each page is sent, created or moved to the trash, so that what Confluence took
/// already is recorded, as Confluence has it now, and nothing else is sent.
async fn refuse_if_over(app: &App, org_id: Id, user_id: Id) -> ApiResult<()> {
    app.run(move |app| {
        app.read(|connection| {
            org_deletion::refuse_if_frozen(connection, org_id)?;

            accounts::refuse_work(connection, user_id)
        })
    })
    .await
}

/// What a push has to do in one space.
struct Work {
    space: SpaceRecord,
    config: ImportConfig,
    edits: Vec<(UnsentPage, BTreeMap<String, String>)>,
    creates: Vec<NewPage>,
    tree: Tree,
    trashes: Vec<store::TrashRequest>,
    /// The Confluence ids of the pages detached or deleted here.
    kept_out: HashSet<String>,
}

/// Sends what was done in the wiki to the space `wiki_space_key` of the caller's organization to
/// Confluence, and says what became of it: pages deleted here with "also move it to the
/// Confluence trash" go to the trash, pages made here are created, and edits are sent. Nothing is
/// sent unless the space is synced both ways, with the site it was imported from.
pub async fn push(app: &App, user: &AuthUser, wiki_space_key: &str) -> ApiResult<ConfluenceImportReport> {
    let org_id = user.org;
    let key = wiki_space_key.to_string();
    let read = app
        .run(move |app| {
            app.read(|connection| {
                let space = store::space_by_key(connection, org_id, &key)?.filter(|space| space.source == SOURCE).ok_or_else(|| ApiError::not_found("Import"))?;

                if !is_two_way(connection, space.id)? {
                    return Ok(None);
                }

                let mut edits = Vec::new();

                for page in store::unsent_pages(connection, space.id)? {
                    let locked = locked::of_page(connection, page.id)?;
                    edits.push((page, locked));
                }

                let config = ImportConfig::of(&space).unwrap_or_default();
                let tree = tree_of(connection, space.id)?;
                let creates = if config.space_key.is_empty() { Vec::new() } else { new_pages(connection, space.id, &tree)? };
                let trashes = store::trash_requests(connection, space.id)?;
                let mut kept_out = store::deleted_sources(connection, space.id)?;
                kept_out.extend(store::detached_sources(connection, space.id)?.into_keys());

                if edits.is_empty() && creates.is_empty() && trashes.is_empty() {
                    return Ok(None);
                }

                Ok(Some(Work { space, config, edits, creates, tree, trashes, kept_out }))
            })
        })
        .await?;
    let Some(Work { space, config, edits, creates, tree, trashes, kept_out }) = read else {
        return Ok(ConfluenceImportReport::default());
    };
    let space_id = space.id;
    // Outside any read: through the Atlassian connection the token may be renewed first.
    let client = app.run_blocking(move |app| client::connect(app, org_id)).await?;
    let site = client.site().to_string();

    app.run(move |app| app.read(|connection| import::require_same_site(connection, &space, &site))).await?;
    let client = Arc::new(client);
    let fallback = user.name.clone();
    let actor = user.actor();
    let user_id = user.id;
    let app = app.clone();
    let excluded = import::excluder(&config);
    let left_out: Arc<LeftOut> = Arc::new(move |page: &RemotePage| kept_out.contains(&page.id) || excluded(page));
    let rooted = rooted(&config);
    let space_key = config.space_key;

    // Spawned, so that once a page is written to Confluence, it is recorded here even when the
    // request that started the push is dropped (a closed tab, a proxy's timeout).
    tokio::spawn(async move {
        let mut report = ConfluenceImportReport::default();

        // The trash first: a page made here may take the title of one deleted here.
        for request in trashes {
            refuse_if_over(&app, org_id, user_id).await?;

            let client = client.clone();
            let source_id = request.source_id.clone();
            let outcome = tokio::task::spawn_blocking(move || trash_one(&client, &source_id)).await.unwrap_or_else(|_| Err(STOPPED.to_string()));
            let actor = actor.clone();

            report = app
                .run(move |app| {
                    app.write(actor, |tx| {
                        match outcome {
                            Ok(()) => {
                                store::trashed(tx, space_id, &request.source_id)?;
                                report.trashed += 1;
                            }
                            Err(reason) => report.failed.push(ConfluenceFailure { title: request.title.clone(), reason }),
                        }

                        Ok(report)
                    })
                })
                .await?;
        }

        // Then the pages made here, parents first, so that a child goes in the sync its parent goes.
        let mut created: HashMap<Id, String> = HashMap::new();

        for page in creates {
            let parent = match parent_of(page.parent_id, &tree, &created, rooted) {
                Parent::Waits => continue,
                Parent::Refused(reason) => {
                    report.refused.push(ConfluenceHeldPage { page_id: page.id, title: page.title.clone(), reason: reason.to_string() });
                    continue;
                }
                Parent::Top => None,
                Parent::Under(id) => Some(id),
            };

            refuse_if_over(&app, org_id, user_id).await?;

            let message = version_message(&page.editors, &fallback);
            let client = client.clone();
            let space_key = space_key.clone();
            let sent = page.clone();
            let left_out = left_out.clone();
            let outcome = tokio::task::spawn_blocking(move || create_one(&client, &space_key, &sent, parent.as_deref(), &message, &*left_out))
                .await
                .unwrap_or_else(|_| Creation::Failed(STOPPED.to_string()));
            let actor = actor.clone();

            let (next, id) = app
                .run(move |app| {
                    app.write(actor, |tx| {
                        let id = record_creation(tx, space_id, &page, outcome, &mut report)?;

                        Ok((report, id.map(|id| (page.id, id))))
                    })
                })
                .await?;
            report = next;
            created.extend(id);
        }

        for (page, locked) in edits {
            refuse_if_over(&app, org_id, user_id).await?;

            let message = version_message(&page.editors, &fallback);
            let client = client.clone();
            let sent = page.clone();
            let outcome = tokio::task::spawn_blocking(move || push_page(&client, &sent, &locked, &message))
                .await
                .unwrap_or_else(|_| Outcome::Failed(STOPPED.to_string()));
            let actor = actor.clone();

            report = app
                .run(move |app| {
                    app.write(actor, |tx| {
                        record(tx, &page, outcome, &mut report)?;

                        Ok(report)
                    })
                })
                .await?;
        }

        Ok(report)
    })
    .await
    .map_err(|error| ApiError::internal(format!("the push to Confluence stopped: {error}")))?
}

/// Pushes, then fetches: the sync an owner runs with "Sync with Confluence".
pub async fn sync(app: &App, user: &AuthUser, wiki_space_key: String) -> ApiResult<ConfluenceImportReport> {
    let org_id = user.org;
    let key = wiki_space_key.clone();
    let (target, config) = app.run(move |app| app.read(|connection| import::stored_config(connection, org_id, &key))).await?;
    let pushed = push(app, user, &target).await?;

    import::run_after(app, org_id, config, target, pushed).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(version: i64, storage: &str) -> RemotePage {
        RemotePage { id: "1".to_string(), title: "Home".to_string(), version, storage: Some(storage.to_string()), ancestors: Vec::new(), url: String::new() }
    }

    #[test]
    fn an_edit_goes_back_only_on_top_of_the_version_it_started_from() {
        let none = BTreeMap::new();

        assert!(matches!(prepare(3, "Hello **there**", &none, &remote(3, "<p>Hello</p>")), Prepared::Write(storage) if storage.contains("<strong>there</strong>")));
        assert_eq!(prepare(3, "Hello", &none, &remote(4, "<p>Changed there</p>")), Prepared::Conflict);
    }

    #[test]
    fn a_version_not_sent_is_recognised_in_what_confluence_has_whatever_its_form() {
        let none = BTreeMap::new();
        // Markdown not written the way the converter writes it, and storage Confluence rewrote.
        let body = "* one\n* two\n\n__bold__ text";
        let storage = markdown_to_storage(body, &none).storage;
        assert_ne!(convert_storage(&storage).markdown, body, "the body is not in the converter's own form");

        assert!(already_there(body, &none, &remote(4, &storage)));
        assert!(already_there(body, &none, &remote(4, &storage.replace("<strong>", "<b>").replace("</strong>", "</b>"))));
        assert!(!already_there(body, &none, &remote(4, &storage.replace("two", "three"))));
        assert!(!already_there(body, &none, &RemotePage { storage: None, ..remote(4, "") }));

        // The newest version not sent that Confluence has: later saves stay unsent on top of it.
        let page = UnsentPage {
            id: 1,
            source_id: "1".to_string(),
            source_version: 3,
            version: 6,
            title: "Home".to_string(),
            body: "Saved after".to_string(),
            editors: Vec::new(),
            revisions: vec![(6, "Saved after".to_string()), (5, body.to_string()), (4, "First try".to_string())],
        };
        assert_eq!(sent_as(&page, &none, &remote(4, &storage)), Some(5));
        assert_eq!(sent_as(&page, &none, &remote(4, "<p>Changed there</p>")), None);
    }

    #[test]
    fn a_page_that_cannot_be_written_back_is_refused_with_its_reason() {
        let none = BTreeMap::new();

        assert_eq!(prepare(1, "x", &none, &remote(1, "<p><u>under</u></p>")), Prepared::Refused(FORMATTING));
        assert_eq!(prepare(1, "x", &none, &remote(1, r#"<p><ac:image><ri:attachment ri:filename="a.png"/></ac:image></p>"#)), Prepared::Refused(ATTACHMENTS));
        assert_eq!(prepare(1, "x", &none, &RemotePage { storage: None, ..remote(1, "") }), Prepared::Refused(NO_BODY));

        // The copy here has the macro flattened, and no storage for it: it would be lost.
        let toc = r#"<ac:structured-macro ac:name="toc"/>"#;
        assert_eq!(prepare(1, "Contents", &none, &remote(1, &format!("{toc}<p>Text</p>"))), Prepared::Refused(NOT_KEPT));

        // The locked element is kept, but the Markdown no longer names it.
        let converted = convert_storage(&format!("{toc}<p>Text</p>"));
        assert!(matches!(prepare(1, &converted.markdown, &converted.locked, &remote(1, &format!("{toc}<p>Text</p>"))), Prepared::Write(storage) if storage.contains(toc)));
        assert_eq!(prepare(1, "Text", &converted.locked, &remote(1, &format!("{toc}<p>Text</p>"))), Prepared::Refused(MISSING));
    }

    #[test]
    fn a_page_made_here_goes_under_its_parents_confluence_page_or_waits_for_it() {
        // 1 mirrors Confluence page 100; 2 and 3 under it wait to be created; 4 was detached.
        let tree: Tree = HashMap::from([(1, (None, Some("100".to_string()), false)), (2, (Some(1), None, true)), (3, (Some(2), None, true)), (4, (None, None, false))]);
        let none = HashMap::new();

        assert_eq!(parent_of(None, &tree, &none, false), Parent::Top);
        assert_eq!(parent_of(None, &tree, &none, true), Parent::Refused(ROOTED), "the top here is not the top there");
        assert_eq!(parent_of(Some(1), &tree, &none, false), Parent::Under("100".to_string()));
        assert_eq!(parent_of(Some(2), &tree, &none, false), Parent::Waits);
        assert_eq!(parent_of(Some(2), &tree, &HashMap::from([(2, "200".to_string())]), false), Parent::Under("200".to_string()), "created by this sync");
        assert_eq!(parent_of(Some(4), &tree, &none, false), Parent::Refused(NOT_ABOVE));
        assert_eq!(parent_of(Some(99), &tree, &none, false), Parent::Refused(NOT_ABOVE));

        // Parents go first.
        assert!(depth(&tree, 1) < depth(&tree, 2) && depth(&tree, 2) < depth(&tree, 3));
    }

    #[test]
    fn the_version_message_names_the_editors_and_no_address() {
        assert_eq!(version_message(&["Ada Admin".to_string(), "Ewa Editor".to_string()], "Owner"), "Edited in team-hub by Ada Admin, Ewa Editor");
        assert_eq!(version_message(&[], "Owner"), "Edited in team-hub by Owner");
        assert!(version_message(&["x".repeat(400)], "Owner").chars().count() <= MAX_MESSAGE);
    }
}
