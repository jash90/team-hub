//! The spaces being imported or synced right now (TEAM-65), so that letting go of Confluence is
//! refused while one of them is: a sync that read the space before it was let go of would write a
//! mirror's pages into an ordinary space, or send its edits to Confluence after all.
//!
//! A count per space, not a lock: imports and syncs never wait for one another, as they did not
//! before. While an owner lets go of a space, an import or sync of that space is refused rather than
//! made to wait. Kept in this process, which is the only one that writes the database; a restart
//! ends every import and sync with it.
//!
//! Resolving the conflict of a page (TEAM-58, `conflicts.rs`) is under way on its space too: a sync
//! sends and holds the pages it read when it began, so one that read a conflict before an owner
//! resolved it would hold the page again over the resolution. Resolving is refused while the
//! space is being imported or synced, and an import, sync or letting go is refused while a
//! conflict in it is being resolved; resolutions never wait for one another (the comparison shown
//! decides which of two goes through).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use hub_app::{ApiError, ApiResult, App};
use hub_core::Id;

/// A space of an organization of one application (the database tells two test applications apart).
type Slot = (PathBuf, Id, String);

/// What is under way on a space: imports and syncs, an owner letting go of it, or owners
/// resolving conflicts of its pages.
#[derive(Default)]
struct Under {
    claims: usize,
    releasing: bool,
    resolving: usize,
}

/// Held only to look at or change the map, never while the database is waited for.
static RUNNING: LazyLock<Mutex<HashMap<Slot, Under>>> = LazyLock::new(Mutex::default);

fn slot(app: &App, org_id: Id, space_key: &str) -> Slot {
    (app.config.database_path(), org_id, space_key.trim().to_uppercase())
}

fn running() -> MutexGuard<'static, HashMap<Slot, Under>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forgets `slot` once nothing is under way on it.
fn settle(running: &mut HashMap<Slot, Under>, slot: &Slot) {
    if running.get(slot).is_some_and(|under| under.claims == 0 && !under.releasing && under.resolving == 0) {
        running.remove(slot);
    }
}

fn releasing(slot: &Slot) -> ApiError {
    ApiError::conflict(format!("Someone is letting go of Confluence for the space {}; try again once that is done", slot.2))
}

fn resolving_refusal(slot: &Slot) -> ApiError {
    ApiError::conflict(format!("Someone is resolving a conflict of a page in the space {} with Confluence; try again once that is done", slot.2))
}

/// An import or sync of a space under way, until it is dropped.
pub struct Claim {
    slot: Slot,
}

/// Notes that the space `space_key` of `org_id` is being imported or synced, until the claim is
/// dropped. Refused while an owner lets go of the space, or resolves a conflict of one of its pages.
pub fn claim(app: &App, org_id: Id, space_key: &str) -> ApiResult<Claim> {
    let slot = slot(app, org_id, space_key);
    let mut running = running();
    let under = running.entry(slot.clone()).or_default();

    // A space being let go of, or resolved in, is in the map already, so nothing is left behind by
    // refusing.
    if under.releasing {
        return Err(releasing(&slot));
    }

    if under.resolving > 0 {
        return Err(resolving_refusal(&slot));
    }

    under.claims += 1;

    Ok(Claim { slot })
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut running = running();

        if let Some(under) = running.get_mut(&self.slot) {
            under.claims -= 1;
        }

        settle(&mut running, &self.slot);
    }
}

/// An owner letting go of a space, until it is dropped (also when the work fails).
struct Release {
    slot: Slot,
}

impl Drop for Release {
    fn drop(&mut self) {
        let mut running = running();

        if let Some(under) = running.get_mut(&self.slot) {
            under.releasing = false;
        }

        settle(&mut running, &self.slot);
    }
}

/// Does `work` unless the space `space_key` of `org_id` is being imported or synced, or let go of
/// already; no import or sync of that space starts until it is done.
pub(crate) fn unless_running<T>(app: &App, org_id: Id, space_key: &str, work: impl FnOnce() -> ApiResult<T>) -> ApiResult<T> {
    let slot = slot(app, org_id, space_key);

    {
        let mut running = running();
        let under = running.entry(slot.clone()).or_default();

        if under.releasing {
            return Err(releasing(&slot));
        }

        if under.claims > 0 {
            return Err(ApiError::conflict(format!("The space {} is being synced with Confluence; let go of Confluence once that is done", slot.2)));
        }

        if under.resolving > 0 {
            return Err(resolving_refusal(&slot));
        }

        under.releasing = true;
    }

    let _release = Release { slot };

    work()
}

/// An owner resolving a conflict of a page in a space, until it is dropped.
pub struct Resolving {
    slot: Slot,
}

impl Drop for Resolving {
    fn drop(&mut self) {
        let mut running = running();

        if let Some(under) = running.get_mut(&self.slot) {
            under.resolving -= 1;
        }

        settle(&mut running, &self.slot);
    }
}

/// Notes that a conflict of a page in the space `space_key` of `org_id` is being resolved, until it
/// is dropped; no import, sync or letting go of that space starts meanwhile. Refused while the
/// space is being imported or synced, or let go of.
pub fn resolving(app: &App, org_id: Id, space_key: &str) -> ApiResult<Resolving> {
    let slot = slot(app, org_id, space_key);
    let mut running = running();
    let under = running.entry(slot.clone()).or_default();

    // A space being imported, synced or let go of is in the map already, so nothing is left behind
    // by refusing.
    if under.releasing {
        return Err(releasing(&slot));
    }

    if under.claims > 0 {
        return Err(ApiError::conflict(format!("The space {} is being synced with Confluence; resolve the conflict once that is done", slot.2)));
    }

    under.resolving += 1;

    Ok(Resolving { slot })
}

/// Runs `work` to its end, also when the request that started it is dropped, with `held` (a
/// [`Claim`] or [`Resolving`]) kept until then.
pub(crate) async fn to_the_end<T: Send + 'static>(held: impl Send + 'static, work: impl Future<Output = ApiResult<T>> + Send + 'static) -> ApiResult<T> {
    tokio::spawn(async move {
        let _held = held;

        work.await
    })
    .await
    .map_err(|error| ApiError::internal(format!("the work with Confluence stopped: {error}")))?
}
