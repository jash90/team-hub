//! Two-way sync (TEAM-58): the edits made in the wiki to the pages of a space an owner switched
//! to two-way sync go back to Confluence when the space is synced, before it is fetched again.
//!
//! A page goes back only on top of the version it was last imported or sent as. When Confluence
//! has another version, nothing is written on either side: the page is held as a conflict with
//! both bodies. A page is refused, and held with the reason, when writing it back would lose
//! something: what `to_storage::write_back_losses` finds on the page as Confluence has it now,
//! attachments (not handled here yet), elements Confluence has that the copy here does not keep,
//! and locked elements removed in the wiki. Moves and renames are not sent; the title goes back
//! as Confluence has it. Pushes run outside any transaction, one page at a time.

use std::collections::BTreeMap;

use hub_app::db::query_one;
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::text::truncate;
use hub_core::Id;
use hub_mod_wiki::store::{self, UnsentPage};
use rusqlite::Connection;

use crate::client::{load_settings, Client, Put, RemotePage};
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
pub const NOT_KEPT: &str = "Confluence has elements on this page that the copy here does not keep; make these edits in Confluence, or detach the page";
pub const MISSING: &str =
    "Elements kept from Confluence (such as macros) were removed from this page here; restore them from the page's history, or remove them in Confluence";
pub const CONFLICT: &str = "The page was changed in Confluence after the version these edits started from; neither side was overwritten";

const MAX_MESSAGE: usize = 255;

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

/// The version message Confluence shows: who edited the page here, by name only.
pub fn version_message(editors: &[String], fallback: &str) -> String {
    let names = if editors.is_empty() { fallback.to_string() } else { editors.join(", ") };

    truncate(&format!("Edited in team-hub by {names}"), MAX_MESSAGE)
}

/// What became of one page's edits.
enum Outcome {
    Sent(i64),
    Held { state: &'static str, reason: &'static str, remote_version: Option<i64>, remote_body: Option<String> },
    Failed(String),
}

fn markdown_of(storage: Option<&str>) -> Option<String> {
    let storage = storage?;

    std::panic::catch_unwind(|| convert_storage(storage).markdown).ok()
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
        Prepared::Conflict => conflict(&remote),
        Prepared::Refused(reason) => Outcome::Held { state: "refused", reason, remote_version: Some(remote.version), remote_body: None },
        Prepared::Write(storage) => match client.update_page(&page.source_id, &remote.title, page.source_version + 1, &storage, message) {
            Ok(Put::Saved(version)) => Outcome::Sent(version),
            // Changed in Confluence between the read and the write: what it has now is unknown.
            Ok(Put::Stale) => match client.page(&page.source_id) {
                Ok(now) => conflict(&now),
                Err(_) => Outcome::Held { state: "conflict", reason: CONFLICT, remote_version: None, remote_body: None },
            },
            Err(error) => Outcome::Failed(error.message),
        },
    }
}

/// Records why a page's edits were not sent; replaces what was recorded before, keeping when and
/// by whom while nothing about it changed. A page deleted meanwhile has nothing to record.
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
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9 WHERE EXISTS (SELECT 1 FROM wiki_page WHERE id = ?1)
         ON CONFLICT (page_id) DO UPDATE SET
             since = CASE WHEN state = ?2 AND base_version = ?4 AND remote_version IS ?5 AND local_body = ?6 THEN since ELSE ?8 END,
             by_user = CASE WHEN state = ?2 AND base_version = ?4 AND remote_version IS ?5 AND local_body = ?6 THEN by_user ELSE ?9 END,
             state = ?2, reason = ?3, base_version = ?4, remote_version = ?5, local_body = ?6, remote_body = coalesce(?7, remote_body)",
        rusqlite::params![page_id, state, reason, base_version, remote_version, local_body, remote_body, tx.now, tx.actor.user_id],
    )?;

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

/// Sends the edits made in the wiki to the pages of the space `wiki_space_key` of the caller's
/// organization to Confluence, and says what became of them. Nothing is sent unless the space
/// is synced both ways.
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

                Ok(Some((Client::new(&load_settings(connection, &app.config.secret_key, org_id)?)?, work)))
            })
        })
        .await?;
    let Some((client, work)) = read else {
        return Ok(ConfluenceImportReport::default());
    };
    let fallback = user.name.clone();
    let outcomes = tokio::task::spawn_blocking(move || {
        work.into_iter()
            .map(|(page, locked)| {
                let outcome = push_page(&client, &page, &locked, &version_message(&page.editors, &fallback));
                (page, outcome)
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|error| ApiError::internal(format!("the push to Confluence stopped: {error}")))?;
    let actor = user.actor();

    app.run(move |app| {
        app.write(actor, |tx| {
            let mut report = ConfluenceImportReport::default();

            for (page, outcome) in outcomes {
                match outcome {
                    Outcome::Sent(version) => {
                        store::mark_sent(tx, page.id, &page.source_id, page.version, version)?;
                        release(tx, page.id)?;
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
            }

            Ok(report)
        })
    })
    .await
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
        assert_eq!(prepare(3, "Hello", &none, &remote(4, "<p>Hello</p>")), Prepared::Conflict);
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
