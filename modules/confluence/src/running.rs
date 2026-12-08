//! The spaces being imported or synced right now (TEAM-65), so that letting go of Confluence is
//! refused while one of them is: a sync that read the space before it was let go of would write a
//! mirror's pages into an ordinary space, or send its edits to Confluence after all.
//!
//! A count per space, not a lock: imports and syncs never wait for one another, as they did not
//! before. While an owner lets go of a space, an import or sync of that space is refused rather than
//! made to wait. Kept in this process, which is the only one that writes the database; a restart
//! ends every import and sync with it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use hub_app::{ApiError, ApiResult, App};
use hub_core::Id;

/// A space of an organization of one application (the database tells two test applications apart).
type Slot = (PathBuf, Id, String);

/// What is under way on a space: imports and syncs, or an owner letting go of it.
#[derive(Default)]
struct Under {
    claims: usize,
    releasing: bool,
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
    if running.get(slot).is_some_and(|under| under.claims == 0 && !under.releasing) {
        running.remove(slot);
    }
}

fn releasing(slot: &Slot) -> ApiError {
    ApiError::conflict(format!("Someone is letting go of Confluence for the space {}; try again once that is done", slot.2))
}

/// An import or sync of a space under way, until it is dropped.
pub struct Claim {
    slot: Slot,
}

/// Notes that the space `space_key` of `org_id` is being imported or synced, until the claim is
/// dropped. Refused while an owner lets go of the space.
pub fn claim(app: &App, org_id: Id, space_key: &str) -> ApiResult<Claim> {
    let slot = slot(app, org_id, space_key);
    let mut running = running();
    let under = running.entry(slot.clone()).or_default();

    // A space being let go of is in the map already, so nothing is left behind by refusing.
    if under.releasing {
        return Err(releasing(&slot));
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

        under.releasing = true;
    }

    let _release = Release { slot };

    work()
}
