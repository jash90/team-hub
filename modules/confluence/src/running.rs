//! The spaces being imported or synced right now (TEAM-65), so that letting go of Confluence is
//! refused while one of them is: a sync that read the space before it was let go of would write a
//! mirror's pages into an ordinary space, or send its edits to Confluence after all.
//!
//! A count per space, not a lock: imports and syncs never wait for one another, as they did not
//! before. Kept in this process, which is the only one that writes the database; a restart ends
//! every import and sync with it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use hub_app::{ApiError, ApiResult, App};
use hub_core::Id;

/// A space of an organization of one application (the database tells two test applications apart).
type Slot = (PathBuf, Id, String);

static RUNNING: LazyLock<Mutex<HashMap<Slot, usize>>> = LazyLock::new(Mutex::default);

fn slot(app: &App, org_id: Id, space_key: &str) -> Slot {
    (app.config.database_path(), org_id, space_key.trim().to_uppercase())
}

fn running() -> MutexGuard<'static, HashMap<Slot, usize>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An import or sync of a space under way, until it is dropped.
pub struct Claim {
    slot: Slot,
}

/// Notes that the space `space_key` of `org_id` is being imported or synced, until the claim is dropped.
pub fn claim(app: &App, org_id: Id, space_key: &str) -> Claim {
    let slot = slot(app, org_id, space_key);
    *running().entry(slot.clone()).or_default() += 1;

    Claim { slot }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut running = running();

        if let Some(count) = running.get_mut(&self.slot) {
            *count -= 1;

            if *count == 0 {
                running.remove(&self.slot);
            }
        }
    }
}

/// Does `work` unless the space `space_key` of `org_id` is being imported or synced; no import or
/// sync of any space starts until it is done.
pub(crate) fn unless_running<T>(app: &App, org_id: Id, space_key: &str, work: impl FnOnce() -> ApiResult<T>) -> ApiResult<T> {
    let running = running();

    if running.contains_key(&slot(app, org_id, space_key)) {
        let key = space_key.trim().to_uppercase();

        return Err(ApiError::conflict(format!("The space {key} is being synced with Confluence; let go of Confluence once that is done")));
    }

    let done = work();
    drop(running);

    done
}
