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

use std::collections::BTreeMap;
use std::sync::Arc;

use hub_app::db::{query_all, query_one};
use hub_app::services::org_deletion;
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::text::truncate;
use hub_core::Id;
use hub_mod_wiki::store::{self, UnsentPage};
use rusqlite::Connection;

use crate::client::{self, Client, Put, RemotePage};
use crate::convert::{convert_storage, WriteBackLoss};
use crate::import::{self, SOURCE};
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
    Held { state: &'static str, reason: &'static str, remote_version: Option<i64>, remote_body: Option<String> },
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
    };

    match prepare(page.source_version, &page.body, locked, &remote) {
        Prepared::Conflict => match sent_as(page, locked, &remote) {
            Some(local) => Outcome::Sent { local, remote: remote.version },
            None => conflict(&remote),
        },
        Prepared::Refused(reason) => Outcome::Held { state: "refused", reason, remote_version: Some(remote.version), remote_body: None },
        Prepared::Write(storage) => match client.update_page(&page.source_id, &remote.title, page.source_version + 1, &storage, message) {
            Ok(Put::Saved(version)) => Outcome::Sent { local: page.version, remote: version },
            // Changed in Confluence between the read and the write, or an earlier try of this
            // write was taken although its answer was lost: what it has now decides.
            Ok(Put::Stale) => match client.page(&page.source_id) {
                Ok(now) => match sent_as(page, locked, &now) {
                    Some(local) => Outcome::Sent { local, remote: now.version },
                    None => conflict(&now),
                },
                Err(_) => Outcome::Held { state: "conflict", reason: CONFLICT, remote_version: None, remote_body: None },
            },
            Err(error) => Outcome::Failed(error.message),
        },
    }
}

/// Records why a page's edits were not sent; replaces what was recorded before, keeping when and
/// by whom while nothing about it changed. A page deleted or detached meanwhile has nothing to
/// record. The page says so, with the reason, and is locked: more edits would only pile up
/// unsent on top. Only a page whose locked elements were removed here stays open, since putting
/// them back here is how it gets out.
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
) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO confluence_push (page_id, state, reason, base_version, remote_version, local_body, remote_body, since, by_user)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9 WHERE EXISTS (SELECT 1 FROM wiki_page WHERE id = ?1 AND source_id IS NOT NULL)
         ON CONFLICT (page_id) DO UPDATE SET
             since = CASE WHEN state = ?2 AND base_version = ?4 AND remote_version IS ?5 AND local_body = ?6 THEN since ELSE ?8 END,
             by_user = CASE WHEN state = ?2 AND base_version = ?4 AND remote_version IS ?5 AND local_body = ?6 THEN by_user ELSE ?9 END,
             state = ?2, reason = ?3, base_version = ?4, remote_version = ?5, local_body = ?6, remote_body = coalesce(?7, remote_body)",
        rusqlite::params![page_id, state, reason, base_version, remote_version, local_body, remote_body, tx.now, tx.actor.user_id],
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
        Outcome::Held { state, reason, remote_version, remote_body } => {
            hold(tx, page.id, state, reason, page.source_version, remote_version, &page.body, remote_body.as_deref())?;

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

/// Sends the edits made in the wiki to the pages of the space `wiki_space_key` of the caller's
/// organization to Confluence, and says what became of them. Nothing is sent unless the space
/// is synced both ways, with the site it was imported from.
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

                let mut work = Vec::new();

                for page in store::unsent_pages(connection, space.id)? {
                    let locked = locked::of_page(connection, page.id)?;
                    work.push((page, locked));
                }

                if work.is_empty() {
                    return Ok(None);
                }

                Ok(Some((space, work)))
            })
        })
        .await?;
    let Some((space, work)) = read else {
        return Ok(ConfluenceImportReport::default());
    };
    // Outside any read: through the Atlassian connection the token may be renewed first.
    let client = app.run_blocking(move |app| client::connect(app, org_id)).await?;
    let site = client.site().to_string();

    app.run(move |app| app.read(|connection| import::require_same_site(connection, &space, &site))).await?;
    let client = Arc::new(client);
    let fallback = user.name.clone();
    let actor = user.actor();
    let app = app.clone();

    // Spawned, so that once a page is written to Confluence, it is recorded here even when the
    // request that started the push is dropped (a closed tab, a proxy's timeout).
    tokio::spawn(async move {
        let mut report = ConfluenceImportReport::default();

        for (page, locked) in work {
            // Nothing more goes to Confluence for an organization that became frozen meanwhile
            // (TEAM-63); a page already sent is recorded, as Confluence has it now.
            app.run(move |app| app.read(|connection| org_deletion::refuse_if_frozen(connection, org_id))).await?;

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
    fn the_version_message_names_the_editors_and_no_address() {
        assert_eq!(version_message(&["Ada Admin".to_string(), "Ewa Editor".to_string()], "Owner"), "Edited in team-hub by Ada Admin, Ewa Editor");
        assert_eq!(version_message(&[], "Owner"), "Edited in team-hub by Owner");
        assert!(version_message(&["x".repeat(400)], "Owner").chars().count() <= MAX_MESSAGE);
    }
}
