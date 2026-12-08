//! Importing a Confluence space into a knowledge base space, and running the same import
//! again later. Pages are matched by their Confluence id; the knowledge base decides what
//! an unchanged, changed or detached page means (`hub_mod_wiki::store`).

use std::collections::{HashMap, HashSet};

use hub_app::db::{query_all, query_one};
use hub_app::services::{audit, org_deletion};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser};
use hub_core::text::fold;
use hub_core::{AuditKind, Id};
use hub_mod_wiki::store::{self, ImportOutcome, ImportedPage, ImportedSpace, SpaceRecord};
use rayon::prelude::*;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::{self, origin, RemotePage};
use crate::convert::{convert_storage, Converted};
use crate::link::{self, Start};
use crate::locked;
use crate::push::{self, NO_BODY};
use crate::types::{ConfluenceFailure, ConfluenceGonePage, ConfluenceHeldPage, ConfluenceImport, ConfluenceImportMode, ConfluenceImportReport};

pub const SOURCE: &str = "confluence";
const LABEL: &str = "Confluence";

/// What is stored on the knowledge base space (`source_ref`), enough to run the import again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportConfig {
    pub space_key: String,
    pub root_page_id: Option<String>,
    pub exclude: Vec<String>,
    pub base_url: String,
}

impl ImportConfig {
    pub fn of(space: &SpaceRecord) -> Option<Self> {
        space.source_ref.clone().and_then(|stored| serde_json::from_value(stored).ok())
    }
}

/// A page that will be stored, and the Confluence id of the page it goes under.
struct Planned {
    page: RemotePage,
    parent: Option<String>,
}

struct Plan {
    pages: Vec<Planned>,
    excluded: i64,
    /// Every page id Confluence listed for the space, kept or not.
    listed: HashSet<String>,
}

/// Whether `config` excludes a page: it, or a page above it, is named by id or title.
pub(crate) fn excluder(config: &ImportConfig) -> impl Fn(&RemotePage) -> bool + Send + Sync {
    let exclude: HashSet<String> = config.exclude.iter().map(|entry| fold(entry.trim())).filter(|entry| !entry.is_empty()).collect();

    move |page| {
        let named = |id: &str, title: &str| exclude.contains(id) || exclude.contains(&fold(title.trim()));

        named(&page.id, &page.title) || page.ancestors.iter().any(|ancestor| named(&ancestor.id, &ancestor.title))
    }
}

/// Chooses the pages to store: those under the root page if one is set, minus the excluded
/// ones with everything under them, parents before their children.
fn plan(config: &ImportConfig, remote: Vec<RemotePage>) -> ApiResult<Plan> {
    let listed: HashSet<String> = remote.iter().map(|page| page.id.clone()).collect();
    let root = config.root_page_id.as_deref().map(str::trim).filter(|root| !root.is_empty());

    if let Some(root) = root.filter(|root| !listed.contains(*root)) {
        return Err(ApiError::bad_request(format!("The Confluence space {} has no page with the id {root}", config.space_key)));
    }

    let excludes = excluder(config);
    let mut excluded = 0;
    let mut pages: Vec<Planned> = Vec::new();

    for page in remote {
        let in_scope = root.is_none_or(|root| page.id == root || page.ancestors.iter().any(|ancestor| ancestor.id == root));

        if !in_scope {
            continue;
        }

        if excludes(&page) {
            excluded += 1;
            continue;
        }

        // The root page hangs under nothing here, whatever is above it in Confluence.
        let parent = page.ancestors.last().map(|ancestor| ancestor.id.clone()).filter(|_| root != Some(page.id.as_str()));
        pages.push(Planned { page, parent });
    }

    pages.sort_by_key(|planned| planned.page.ancestors.len());

    Ok(Plan { pages, excluded, listed })
}

fn convert(page: &RemotePage) -> Result<Converted, String> {
    let storage = page.storage.as_deref().ok_or(NO_BODY)?;

    std::panic::catch_unwind(|| convert_storage(storage)).map_err(|_| "The page could not be converted to Markdown".to_string())
}

/// The space an import of `org_id` writes into, when it exists. A space of another organization
/// is never found; one of this organization that is not a Confluence mirror is refused before
/// anything is fetched and again in the transaction that writes.
fn target_space(connection: &Connection, org_id: Id, key: &str) -> ApiResult<Option<SpaceRecord>> {
    if !store::is_space_key(key) {
        return Err(ApiError::bad_request(format!(
            "\"{key}\" cannot be a space key here (2 to 10 letters and digits, starting with a letter); choose a target space key"
        )));
    }

    let space = store::space_by_key(connection, org_id, key)?;

    if let Some(other) = space.as_ref().filter(|space| space.source != SOURCE) {
        return Err(ApiError::conflict(format!(
            "The space {} already exists and is not a Confluence import; choose another target space key",
            other.key
        )));
    }

    Ok(space)
}

type Known = (HashMap<String, i64>, HashMap<String, Id>);

fn known(connection: &Connection, space: Option<&SpaceRecord>) -> ApiResult<Known> {
    match space {
        Some(space) => Ok((store::imported_versions(connection, space.id)?, store::detached_sources(connection, space.id)?)),
        None => Ok(Known::default()),
    }
}

fn needs_body(known: &Known, page: &RemotePage) -> bool {
    !known.1.contains_key(&page.id) && known.0.get(&page.id) != Some(&page.version)
}

/// Whether a page of a two-way space can be edited here, and if not, why.
fn writable(page: &RemotePage) -> Result<(), &'static str> {
    match page.storage.as_deref() {
        Some(storage) => push::lock_reason(storage).map_or(Ok(()), Err),
        None => Err(NO_BODY),
    }
}

/// Refuses to sync a two-way space with another Confluence site than the one it was imported
/// from, whether Confluence is reached with the address and token of the settings or through the
/// organization's Atlassian connection: `site` is where people open Confluence, never where its
/// API is. The space's page ids are that site's, and the same id on another site is another page,
/// which a push would overwrite. Checked before anything is fetched or sent, since an import
/// records the site it fetched from. A space synced one way follows the site reached now (its
/// versions are forgotten, see `store_pages`); one whose site was never recorded is let through.
pub(crate) fn require_same_site(connection: &Connection, space: &SpaceRecord, site: &str) -> ApiResult<()> {
    if !moved(space, site) || !push::is_two_way(connection, space.id)? {
        return Ok(());
    }

    let space_key = &space.key;
    let came_from = ImportConfig::of(space).map(|config| config.base_url).unwrap_or_default();
    let came_from = came_from.trim_end_matches('/');

    Err(ApiError::conflict(format!(
        "The space {space_key} was imported from {came_from}, and the organization's Confluence is now {site}, so it cannot be synced both ways; reach {came_from} again, or switch two-way sync off"
    )))
}

/// Whether `base_url` is another site (scheme, host and port) than the one the space was last
/// synced with, when that one was recorded.
pub(crate) fn moved(space: &SpaceRecord, base_url: &str) -> bool {
    let recorded = ImportConfig::of(space).map(|config| config.base_url).unwrap_or_default();

    !recorded.is_empty() && origin(&recorded) != origin(base_url)
}

fn two_way_of(connection: &Connection, space: Option<&SpaceRecord>) -> ApiResult<bool> {
    match space {
        Some(space) => push::is_two_way(connection, space.id),
        None => Ok(false),
    }
}

/// Converts what changed (in parallel: it is computation) and writes everything in one transaction.
/// `pushed` is what the push before it did, which the report goes on from. In a two-way space,
/// a page is open for editing here unless writing it back would lose something; a page with
/// edits that were not sent is never overwritten, and when Confluence changed it too, it is
/// held as a conflict. An import from the New space dialog (`start`) creates the space and ends
/// the way its mode asks, in the same transaction (`link`).
#[allow(clippy::too_many_arguments)]
fn store_pages(
    app: &App,
    org_id: Id,
    config: &ImportConfig,
    target_key: &str,
    space_name: Option<String>,
    remote: Vec<RemotePage>,
    pushed: ConfluenceImportReport,
    start: Option<&Start>,
) -> ApiResult<ConfluenceImportReport> {
    let plan = plan(config, remote)?;
    let kept_in_sync = start.is_some_and(|start| start.mode == ConfluenceImportMode::Sync);
    let (before, two_way_before) = app.read(|connection| {
        let space = target_space(connection, org_id, target_key)?;

        Ok((known(connection, space.as_ref())?, kept_in_sync || two_way_of(connection, space.as_ref())?))
    })?;
    let mut converted: Vec<Option<Result<Converted, String>>> =
        plan.pages.par_iter().map(|planned| needs_body(&before, &planned.page).then(|| convert(&planned.page))).collect();
    let mut checked: Vec<Option<Result<(), &'static str>>> =
        plan.pages.par_iter().map(|planned| two_way_before.then(|| writable(&planned.page))).collect();

    app.write(Actor::system(LABEL), |tx| {
        // An import or sync runs on after its request, which the organization's freeze refused
        // only when it came (TEAM-63): one that became frozen meanwhile can only be read, so
        // nothing of it is stored, and an import from the New space dialog neither creates its
        // space nor lets go of anything.
        org_deletion::refuse_if_frozen(tx, org_id)?;

        if let Some(start) = start {
            link::check_start(tx, start, org_id, target_key)?;
        }

        // Synced one way with another server: the versions stored are the first server's, and no
        // page may be taken as unchanged, or be written to later, because its number matches.
        if let Some(space) = target_space(tx, org_id, target_key)?.filter(|space| moved(space, &config.base_url)) {
            store::forget_source_versions(tx, space.id)?;
        }

        let space = store::upsert_space(
            tx,
            &ImportedSpace {
                // A new space is the organization's whose Confluence it came from.
                org_id,
                key: target_key,
                name: space_name.as_deref().unwrap_or(&config.space_key),
                description: &format!("Imported from the Confluence space {}.", config.space_key),
                source: SOURCE,
                source_ref: &serde_json::to_value(config)?,
            },
        )?;

        if let Some(start) = start.filter(|_| kept_in_sync) {
            link::begin_two_way(tx, &space, start)?;
        }

        // Read again inside the transaction: this is what the pages are compared against.
        let now = known(tx, Some(&space))?;
        let two_way = push::is_two_way(tx, space.id)?;
        let mut report = ConfluenceImportReport { wiki_space_key: space.key.clone(), skipped: plan.excluded, ..pushed };
        // Conflicts the push just recorded, with what Confluence has now: recorded once.
        let held_by_push: HashSet<Id> = report.conflicts.iter().map(|held| held.page_id).collect();
        // Pages already here keep their place even if they cannot be stored this time.
        let mut local: HashMap<String, Id> = store::imported_pages(tx, space.id)?.into_iter().map(|(id, source_id, _)| (source_id, id)).collect();
        let mut written: Vec<Id> = Vec::new();
        // Pages deleted here from a two-way space, also those still waiting to go to the trash.
        let deleted = store::deleted_sources(tx, space.id)?;
        // Pages made here and waiting to be created in Confluence, which may already have one, made
        // by a push whose answer was lost: the next push takes it for that page.
        let awaited = if two_way { push::awaited(tx, space.id, config)? } else { Vec::new() };

        for ((planned, converted), checked) in plan.pages.iter().zip(converted.iter_mut()).zip(checked.iter_mut()) {
            let page = &planned.page;

            // Deleted here: left out, with what Confluence adds under it, as an excluded page is.
            // A page still mirrored here that Confluence moves under it goes on being synced.
            let under_deleted = !local.contains_key(&page.id) && page.ancestors.iter().any(|ancestor| deleted.contains(&ancestor.id));

            if deleted.contains(&page.id) || under_deleted {
                report.skipped += 1;
                continue;
            }

            // Brought in, it would be a second copy of the page made here, which no push could then
            // take it for.
            if !local.contains_key(&page.id) && awaited.iter().any(|(made, parent)| push::made_as(made, parent.as_deref(), page).is_some()) {
                continue;
            }
            let body = match (needs_body(&now, page), converted.take()) {
                (false, _) => Ok(Converted::default()),
                (true, Some(body)) => body,
                (true, None) => convert(page),
            };
            let stored = body.and_then(|body| {
                let imported = ImportedPage {
                    source_id: &page.id,
                    source_version: page.version,
                    source_url: Some(&page.url),
                    title: &page.title,
                    body: &body.markdown,
                    parent_id: planned.parent.as_deref().and_then(|parent| local.get(parent).copied()),
                };
                let (id, outcome) = store::upsert_imported_page(tx, &space, &imported).map_err(|error| error.message)?;
                // Changed in Confluence by an edit from here it took without answering: not a
                // conflict, and the next push records it as sent.
                let outcome = match outcome {
                    ImportOutcome::Unsent { changed: true } if !held_by_push.contains(&id) && push::taken(tx, id, page).map_err(|error| error.message)? => {
                        ImportOutcome::Unsent { changed: false }
                    }
                    outcome => outcome,
                };

                // The locked elements belong to the version whose Markdown names them.
                if matches!(outcome, ImportOutcome::Created | ImportOutcome::Updated) {
                    locked::replace(tx, id, &body.locked).map_err(|error| error.message)?;
                }

                // A page with no edits left to send has nothing held either.
                if matches!(outcome, ImportOutcome::Created | ImportOutcome::Updated | ImportOutcome::Unchanged) {
                    push::release(tx, id).map_err(|error| error.message)?;
                }

                match outcome {
                    ImportOutcome::Created | ImportOutcome::Updated | ImportOutcome::Unchanged => {
                        let reason = match (two_way, checked.take()) {
                            (false, _) => Some(None),
                            (true, Some(result)) => result.err().map(Some),
                            (true, None) => writable(page).err().map(Some),
                        };

                        store::set_lock(tx, id, reason.is_some(), reason.flatten()).map_err(|error| error.message)?;
                    }
                    // Edited here, and changed in Confluence too: neither side is overwritten.
                    ImportOutcome::Unsent { changed: true } if !held_by_push.contains(&id) => {
                        let (local_body, base_version): (String, i64) = tx
                            .query_row("SELECT body, coalesce(source_version, 0) FROM wiki_page WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))
                            .map_err(|error| error.to_string())?;
                        let locked = locked::of_page(tx, id).map_err(|error| error.message)?;
                        let refused = push::refused_on_top(&local_body, &locked, page);
                        push::hold(tx, id, "conflict", push::CONFLICT, base_version, Some(page.version), &local_body, Some(&body.markdown), refused)
                            .map_err(|error| error.message)?;
                    }
                    ImportOutcome::Unsent { .. } | ImportOutcome::Detached => {}
                }

                Ok((id, outcome))
            });

            match stored {
                Ok((id, outcome)) => {
                    local.insert(page.id.clone(), id);

                    match outcome {
                        ImportOutcome::Created => report.created += 1,
                        ImportOutcome::Updated => report.updated += 1,
                        ImportOutcome::Unchanged | ImportOutcome::Unsent { changed: false } => report.unchanged += 1,
                        ImportOutcome::Detached => report.skipped += 1,
                        ImportOutcome::Unsent { changed: true } => {
                            if !report.conflicts.iter().any(|held| held.page_id == id) {
                                let title: String = tx.query_row("SELECT title FROM wiki_page WHERE id = ?1", [id], |row| row.get(0))?;
                                report.conflicts.push(ConfluenceHeldPage { page_id: id, title, reason: push::CONFLICT.to_string() });
                            }
                        }
                    }

                    if matches!(outcome, ImportOutcome::Created | ImportOutcome::Updated) {
                        written.push(id);
                    }
                }
                Err(reason) => report.failed.push(ConfluenceFailure { title: page.title.clone(), reason }),
            }
        }

        store::refresh_links(tx, &written)?;

        report.gone = store::imported_pages(tx, space.id)?
            .into_iter()
            .filter(|(_, source_id, _)| !plan.listed.contains(source_id))
            .map(|(page_id, _, title)| ConfluenceGonePage { page_id, title })
            .collect();

        tx.execute(
            "INSERT INTO confluence_import (space_id, last_run_at, last_report) VALUES (?1, ?2, ?3)
             ON CONFLICT (space_id) DO UPDATE SET last_run_at = ?2, last_report = ?3",
            (space.id, &tx.now, serde_json::to_string(&report)?),
        )?;
        tx.emit_in(
            space.org_id,
            "confluence.imported",
            space.project_id,
            json!({
                "wikiSpaceKey": space.key,
                "spaceKey": config.space_key,
                "created": report.created,
                "updated": report.updated,
                "unchanged": report.unchanged,
                "skipped": report.skipped,
                "failed": report.failed.len(),
            }),
        )?;

        if let Some(start) = start {
            link::finish(tx, &space, start, &mut report)?;
        }

        Ok(report)
    })
}

/// Runs an import: checks on the worker pool, fetches on a blocking thread, converts and
/// stores on the worker pool again. Imports a space with the Confluence connection of the
/// organization, into a wiki space of that organization.
pub async fn run(app: &App, org_id: Id, config: ImportConfig, target_key: String) -> ApiResult<ConfluenceImportReport> {
    run_after(app, org_id, config, target_key, ConfluenceImportReport::default()).await
}

/// An import that goes on from what the push before it did (`pushed`), into one report.
pub async fn run_after(app: &App, org_id: Id, config: ImportConfig, target_key: String, pushed: ConfluenceImportReport) -> ApiResult<ConfluenceImportReport> {
    run_with(app, org_id, config, target_key, pushed, None).await
}

/// An import from the New space dialog (TEAM-65): into a new space, copied once or kept in sync
/// as `start` asks (`link`).
pub async fn run_new(app: &App, org_id: Id, config: ImportConfig, target_key: String, start: Start) -> ApiResult<ConfluenceImportReport> {
    run_with(app, org_id, config, target_key, ConfluenceImportReport::default(), Some(start)).await
}

async fn run_with(
    app: &App,
    org_id: Id,
    mut config: ImportConfig,
    target_key: String,
    pushed: ConfluenceImportReport,
    start: Option<Start>,
) -> ApiResult<ConfluenceImportReport> {
    config.space_key = config.space_key.trim().to_string();

    if config.space_key.is_empty() {
        return Err(ApiError::bad_request("Name the Confluence space to import"));
    }

    let target_key = target_key.trim().to_uppercase();
    let key = target_key.clone();
    let space = app.run(move |app| app.read(|connection| target_space(connection, org_id, &key))).await?;
    let exists = space.is_some();

    // Into a new space only: said before anything is fetched, and again where it is written.
    if let (Some(_), Some(space)) = (&start, &space) {
        return Err(link::taken(&space.key));
    }
    // Outside any read: through the Atlassian connection the token may be renewed first.
    let client = app.run_blocking(move |app| client::connect(app, org_id)).await?;

    if let Some(space) = space {
        let site = client.site().to_string();

        app.run(move |app| app.read(|connection| require_same_site(connection, &space, &site))).await?;
    }

    // Where people open Confluence, not where its API is: the same address through the
    // Atlassian connection as with the token of the settings.
    config.base_url = client.site().to_string();

    let space_key = config.space_key.clone();
    let (remote, space_name) = tokio::task::spawn_blocking(move || {
        let pages = client.pages(&space_key)?;
        // The name only matters when the space is created, and the import works without it.
        let name = if exists { None } else { client.space_name(&space_key).ok().flatten() };

        Ok::<_, ApiError>((pages, name))
    })
    .await
    .map_err(|error| ApiError::internal(format!("the import stopped: {error}")))??;

    app.run(move |app| store_pages(app, org_id, &config, &target_key, space_name, remote, pushed, start.as_ref())).await
}

/// The imports the viewer may see, with the outcome of their last run.
pub fn list(connection: &Connection, user: &AuthUser) -> ApiResult<Vec<ConfluenceImport>> {
    let mut imports = Vec::new();

    for space in store::spaces_by_source(connection, SOURCE)? {
        // Access is decided on the space itself: its key may also be another organization's.
        if store::access_to(connection, user, space.clone()).is_err() {
            continue;
        }

        let config = ImportConfig::of(&space).unwrap_or_default();
        let last: Option<(String, String, bool)> =
            query_one(connection, "SELECT last_run_at, last_report, two_way FROM confluence_import WHERE space_id = ?1", [space.id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;

        imports.push(ConfluenceImport {
            wiki_space_key: space.key,
            wiki_space_name: space.name,
            space_key: config.space_key,
            root_page_id: config.root_page_id,
            exclude: config.exclude,
            base_url: config.base_url,
            last_report: last.as_ref().and_then(|(_, report, _)| serde_json::from_str(report).ok()),
            two_way: last.as_ref().is_some_and(|(_, _, two_way)| *two_way),
            last_run_at: last.map(|(at, _, _)| at),
        });
    }

    Ok(imports)
}

/// The stored configuration of the import behind a knowledge base space of `org_id`; one of
/// another organization is as missing as none.
pub fn stored_config(connection: &Connection, org_id: Id, wiki_space_key: &str) -> ApiResult<(String, ImportConfig)> {
    let space = store::space_by_key(connection, org_id, wiki_space_key)?
        .filter(|space| space.source == SOURCE)
        .ok_or_else(|| ApiError::not_found("Import"))?;
    let config = ImportConfig::of(&space).filter(|config| !config.space_key.is_empty()).ok_or_else(|| ApiError::not_found("Import"))?;

    Ok((space.key, config))
}

/// Switches two-way sync of a space of the organization on or off. Switched on, its pages open
/// for editing at the next sync, which checks each against Confluence; switched off, they are
/// locked again at once, a held page still with the reason its edits were not sent. Edits not
/// sent yet are kept either way: a sync never overwrites them. Pages deleted here and waiting to
/// go to Confluence's trash stay deleted here only, should two-way sync be switched on again.
/// A switch that changes something is written to the organization's audit log (TEAM-63), as the
/// Jira write-back switch is.
pub fn set_two_way(tx: &hub_app::Tx, org_id: Id, wiki_space_key: &str, two_way: bool) -> ApiResult<()> {
    let space = store::space_by_key(tx, org_id, wiki_space_key)?.filter(|space| space.source == SOURCE).ok_or_else(|| ApiError::not_found("Import"))?;
    let before: bool = query_one(tx, "SELECT two_way FROM confluence_import WHERE space_id = ?1", [space.id], |row| row.get(0))?
        .ok_or_else(|| ApiError::not_found("Import"))?;
    tx.execute("UPDATE confluence_import SET two_way = ?1 WHERE space_id = ?2", (two_way, space.id))?;

    if !two_way {
        store::lock_all(tx, space.id)?;
        // Nothing goes to Confluence's trash from a space synced one way, not even later.
        store::keep_deleted_here(tx, space.id)?;

        // A held page goes on saying why: with two-way sync off, no push will say it again.
        let held: Vec<(Id, String)> = query_all(
            tx,
            "SELECT h.page_id, h.reason FROM confluence_push h JOIN wiki_page p ON p.id = h.page_id WHERE p.space_id = ?1",
            [space.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        for (page_id, reason) in held {
            store::set_lock(tx, page_id, true, Some(&push::held_reason(&reason)))?;
        }
    }

    if before != two_way {
        audit_two_way(tx, &tx.actor, org_id, &space.key, before, two_way)?;
    }

    Ok(())
}

/// The audit log entry of two-way sync of a space switched from `before` to `after` on behalf of
/// `actor`: by an owner's switch, or by an import kept in sync (`link`).
pub(crate) fn audit_two_way(connection: &Connection, actor: &Actor, org_id: Id, space_key: &str, before: bool, after: bool) -> ApiResult<()> {
    audit::record(
        connection,
        actor,
        org_id,
        AuditKind::SettingsChanged,
        link::audit_target(),
        json!({ "space": space_key, "changes": { "twoWay": audit::change(before, after) } }),
    )
}
