# TEAM-118: the desktop reports its real version, not the workspace's 0.1.0

Settings of the notarized 0.7.0 app end with "TeamHub desktop 0.1.0". Cause: apps/desktop/core/Cargo.toml has
`version.workspace = true` (root Cargo.toml `[workspace.package] version = "0.1.0"`), and the core uses
`env!("CARGO_PKG_VERSION")` for:
- `ConnectionStatus.app_version` (core/src/app.rs ~386; shown by ui/src/views/settings.tsx ~283),
- the HTTP User-Agent `team-hub-desktop/<v>` (core/src/api.rs ~259),
- core/src/app.rs ~1883 (find what it feeds: heartbeat / runner version / bootstrap; the server may show it on the Runners page).

Build:
- The app's version comes from the program that embeds the core: the Tauri app passes its own version
  (src-tauri's `CARGO_PKG_VERSION`, equal to tauri.conf.json's and checked by scripts/check-version.mjs) into the core
  (e.g. a field on `OpenOptions`, or a version the core is given once at start); `hub-runner` and the `hub` CLI pass theirs
  (check how they are built and versioned: apps/desktop/core/src/bin, crates/*; pick what the release workflow's `hub`
  archives are named after, `hub-<version>-…`). The User-Agent and every other use read that value.
- No place in the core may fall back silently to the workspace version in a release build. Prefer making the version a
  required input over a default; tests that build `OpenOptions` get a test value.
- If `hub`/`hub-runner` have no version of their own that check-version.mjs keeps equal to the app's, make them use the
  app's version (e.g. read apps/desktop/src-tauri/Cargo.toml's version at build time is NOT acceptable if it breaks
  `cargo test --workspace` independence; simplest acceptable: give apps/desktop/core its own `version = "<app version>"`
  instead of the workspace one AND add apps/desktop/core/Cargo.toml (+ the root Cargo.lock entry for team-hub-desktop-core,
  whatever its package name is) to scripts/check-version.mjs's list, then the README's step 1 of "Releasing" names it too).
  Choose the smallest design that makes a wrong version impossible to release; say which and why.
- Tests: one that pins the version the status reports equals what the app passed / what check-version expects.

Out of scope: release notes, version bump to 0.7.1 (coordinator does it).
