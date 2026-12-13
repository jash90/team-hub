# write-lock-deadlock (PR #12, merged 2026-12-03)

Done:
- `App::run` uses `tokio::task::spawn_blocking`; `run_blocking` is an alias (crates/hub-app/src/app.rs).
- `Db::writer` has a debug_assert that a write never starts on a Rayon worker (crates/hub-app/src/db.rs).
- Regression test: `cargo test -p hub-app --test write_lock`.
- Docs: architecture.md and modules.md say where requests run.

Gotchas:
- Do Rayon work (par_iter, rayon::join) before `app.write`, never inside it.
- Blocking network calls (GitHub client) belong in `App::run`, off the write lock.

Open: nothing. Branch `fix/write-lock-deadlock` can be deleted.
