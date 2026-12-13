# Desktop 0.7.1 run, 2026-12-11: shared facts

Base: origin/main 25531ce (TEAM-108 #182: desktop 0.7.0 version and notes). The tag desktop-v0.7.0 exists and its
release is a DRAFT that will not be published; 0.7.1 carries the four PRs of this run (TEAM-117, TEAM-118, TEAM-119,
TEAM-120), each its own PR, built in parallel lanes. Other lanes touch the same files (core/src/app.rs, src-tauri/src/main.rs,
ui/src/views/settings.tsx, ui/src/pl.ts): keep your change focused so rebases stay small; never edit another lane's worktree.

Found on a real Mac (Apple silicon, macOS, the notarized 0.7.0 build installed over 0.5.0) on 2026-12-11; read
TEAM-108 comment 9993 and TEAM-117..120 with the teamhub MCP get_issue.

Desktop layout: apps/desktop/core (the Rust core, a member of the root workspace, so `cargo test --workspace` covers it),
apps/desktop/src-tauri (the Tauri app, EXCLUDED from the root workspace, own Cargo.lock, built with --locked by
.github/workflows/desktop-check.yml on macOS/Windows/Linux), apps/desktop/ui (React UI: `npm run typecheck`, `npm run i18n`
checks every English string has its Polish entry in ui/src/pl.ts), apps/desktop/sidecar (TypeScript helper).

Gates for a lane that touches src-tauri: besides the root workspace gates, run its tests on linux-desktop in a container
with the WebKitGTK libraries, e.g.
  docker run --rm -v <build dir>:/src -v th-target-<slug>-tauri:/target -v th-cargo-registry:/usr/local/cargo/registry \
    -v /opt/fleet-tools/node:/opt/node:ro -e PATH=/opt/node/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    -e CARGO_TARGET_DIR=/target -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -w /src/apps/desktop/src-tauri rust:1-bookworm \
    bash -c 'apt-get update -qq && apt-get install -y -qq libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev >/dev/null && (cd ../ui && npm ci --silent && npm run build >/dev/null) && cargo test --locked'
(the ui build is needed because tauri.conf.json's frontendDist points at it). When src-tauri's dependencies change,
update apps/desktop/src-tauri/Cargo.lock (cargo update -p <crate> inside that container) because CI builds with --locked.
Delete your th-target-<slug>* volumes and /home/zimny/team-hub-<slug>-build* when you finish.

Desktop UI copy: English source strings with Polish in ui/src/pl.ts (npm run i18n must pass). Release notes
(apps/desktop/RELEASE_NOTES.md) and the version bump are NOT part of these lanes: the coordinator writes the 0.7.1 notes
and bumps the version in a separate PR after the four merge. Do update apps/desktop/README.md where your change alters
what it describes.
