//! What modules keep on an issue, written together with it (`IssuePatch::ext`).

use std::collections::BTreeMap;

use hub_core::Id;
use serde_json::Value;

use crate::app::Tx;
use crate::error::{ApiError, ApiResult};
use crate::module::ModuleChange;
use crate::services::project_modules::disabled_modules;

/// Hands each module named in `ext` its part, in the transaction that writes the issue, and answers
/// what changed, by module; one that changed nothing is left out. A module that is not there, or is
/// off in the project, refuses the whole change.
pub(super) fn write_ext(tx: &Tx, project_id: Id, issue_id: Id, ext: &BTreeMap<String, Value>) -> ApiResult<Vec<(&'static str, Vec<ModuleChange>)>> {
    let off = disabled_modules(tx, project_id)?;
    let mut written = Vec::new();

    for (id, value) in ext {
        let module = tx
            .app()
            .modules
            .iter()
            .find(|module| module.meta().id == id)
            .ok_or_else(|| ApiError::bad_request(format!("There is no module \"{id}\"")))?;

        if !tx.app().module_enabled(id) || off.contains(id) {
            return Err(ApiError::conflict(format!("The \"{id}\" module is switched off in this project")));
        }

        let changes = module.write_issue(tx, project_id, issue_id, value)?;

        if !changes.is_empty() {
            written.push((module.meta().id, changes));
        }
    }

    Ok(written)
}
