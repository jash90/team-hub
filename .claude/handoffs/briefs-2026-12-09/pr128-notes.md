> ℹ️ No blocking issues. Three small non-blocking findings are listed below.

**Approach:** sound. A file lock around check-and-rename is the right fix for two runner processes sharing one data folder. A per-entry in-flight counter plus a `Condvar` cleanly separates "being fetched" from "unreachable", and only the callers that need to block on it do.

**Reviewed changes**

I reviewed all 14 files across the 3 commits. That covers the desktop install lock, the OpenRouter first-fetch state, its callers, and the web pickers.

- **Locked model-package placement:** `put_model_packages_in_place` holds `.lock` (0o600). It keeps a complete folder another process put in place, and moves an incomplete one aside before deleting it.
- **`fetching` state for the OpenRouter catalog:** `catalog` answers 503 `fetching` while the first fetch is in flight. `catalog_waiting` blocks on `FETCHED` for up to `FETCH_TIMEOUT`.
- **Waiting callers:** `catalog_for_save` and the worker's `carry_out` now use `catalog_waiting`.
- **Pickers:** `useProviderModels` reloads when `catalogSource(provider, apiUrl)` changes. `readCatalog` retries every 2 s on `code === 'fetching'`. `useRemote` now clears a stale error when its deps change.

<!--
Pullfrog review metadata. These findings were written against b937f5f;
if commits have landed on feature/TEAM-63-notes-123-125 since, treat every specific bug, file, or
line callout as POTENTIALLY STALE and re-diff before acting on it.

- Mode: Review (initial)
- Files reviewed: 14
- Commits reviewed: 3
- Base: main (a21a4ee)
- Head: feature/TEAM-63-notes-123-125 (b937f5f)
- Reviewed commits:
  - bbb5e1f — TEAM-63: Follow-ups from the reviews of the OpenRouter and exploration-model PRs
  - 5f80d52 — TEAM-63: Follow-ups from the reviews of the OpenRouter and exploration-model PRs
  - b937f5f — TEAM-63: Model packages are put in place under a lock, and the pickers read OpenRouter's catalog again while it is first fetched
- Prior pullfrog review: none
-->

### Non-blocking

- **An aside left by a kill after the rename is never cleaned up.** The `.removing-*` sweep only runs in the incomplete-folder branch ([jobs.rs#L1623-L1634](https://github.com/jash90/team-hub/blob/b937f5fd0db2facf2c414676f215c6b078da1845/apps/desktop/core/src/jobs.rs#L1623-L1634)). Suppose the process is killed while deleting its aside, after `installing` was already renamed into `folder`. The folder is then complete, so the next `model_packages` call returns early at the `.complete` check (~L1172) and never reaches the sweep. A partial `node_modules` copy stays on disk for good, even though the doc comment says such asides are deleted. One fix is to sweep asides under the lock in the complete-folder branch too.
- **The docs for the save wait describe a 503 that is almost never returned.** `docs/agent-runs.md` says the save waits "at most 20 seconds, then 503". But a waiter's `until` (its start + `FETCH_TIMEOUT`) is always later than the single fetcher's `fresh_until` (fetch start + `FETCH_TIMEOUT`). The fetch's own ureq `timeout_global(FETCH_TIMEOUT)` also ends it first ([openrouter.rs#L200-L225](https://github.com/jash90/team-hub/blob/b937f5fd0db2facf2c414676f215c6b078da1845/modules/agents/src/providers/openrouter.rs#L200-L225)). So a fetch that times out gives the waiting save a 502 `UNREACHABLE`. A waiter that wakes after `fresh_until` instead takes over and fetches again itself, for up to about 40 s in total. The `is_fetching` branch in `catalog_for_save` is only reached when a second fetch has taken over. Consider rewording the docs, or capping the waiter so it never starts a fetch of its own.
- **The install lock blocks an async task.** `lock.lock()` is a blocking `flock`/`LockFileEx` called synchronously from the async `model_packages` path ([jobs.rs#L1619](https://github.com/jash90/team-hub/blob/b937f5fd0db2facf2c414676f215c6b078da1845/apps/desktop/core/src/jobs.rs#L1619)). While the other process holds the lock, including while it runs `remove_dir_all` on an aside full of `node_modules`, a runtime worker thread is stuck. It is short in practice. If it matters, wrapping the placement in `spawn_blocking` would avoid it.

<!-- PULLFROG_DIVIDER_DO_NOT_REMOVE_PLZ -->
<sup><a href="https://pullfrog.com"><picture><source media="(prefers-color-scheme: dark)" srcset="https://pullfrog.com/logos/frog-squircle-18px.png"><img src="https://pullfrog.com/logos/frog-green-full-18px.png" width="9px" height="9px" style="vertical-align: middle; " alt="Pullfrog"></picture></a>&nbsp;&nbsp;｜ [Fix it ➔](https://pullfrog.com/trigger/jash90/team-hub/128?action=fix&review_id=6252225399) ｜ [View workflow run](https://github.com/jash90/team-hub/actions/runs/48198351108/job/147943928196) ｜ Using `claude-opus-5-5` ｜ [𝕏](https://x.com/pullfrogai)</sup>
