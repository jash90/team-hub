### Non-blocking

- **`put_model_packages_in_place` deletes a complete cache that another process may already have put in place.** `.complete` is checked once at the start ([jobs.rs:1178](https://github.com/jash90/team-hub/blob/29a4e52e28510e03cac5f7486af773cca58a38f4/apps/desktop/core/src/jobs.rs#L1178)). Line [1610](https://github.com/jash90/team-hub/blob/29a4e52e28510e03cac5f7486af773cca58a38f4/apps/desktop/core/src/jobs.rs#L1610) then runs `remove_dir_all(folder)` without checking again. Two runner processes can share one data directory, for example the daemon plus `hub tests run --here`. If both install at once, the second one deletes the first one's finished cache while that process's job may be linked into it. If the second process is killed partway through the delete, `.complete` can survive while `node_modules` is half gone, and line 1178 would then trust that folder for every later job. Fix: before removing, check whether `folder/.complete` now exists and, if so, discard your own install. Alternatively, rename the old folder aside instead of deleting it.


<!-- PULLFROG_DIVIDER_DO_NOT_REMOVE_PLZ -->
