# Handoff 2026-12-11: desktop 0.7.1 + 0.7.2 released (TEAM-108, TEAM-116..124)

## Done (merged, released, checked on the Mac)
- desktop-v0.7.0 built, Mac-checked, then deleted unpublished (user). TEAM-108 Done.
- 0.7.1 published (#183 TEAM-118 version, #184 TEAM-117 Codex after runtime fetch, #185 TEAM-119 repositories folder,
  #186 TEAM-120 updater with requireSignedVersion, #187 notes). Mac: notarized dmg + .app.tar.gz, latest.json ok,
  Codex without restart, Codex (ChatGPT) runner run, auto-mapping AT/PDF from ~/Projects.
- 0.7.2 published (#188 TEAM-121 debug agent bridge `npm run tauri:agent` + `npm run -s agent -- ...`,
  #189 TEAM-122 updater messages translated, #190 notes). In-place update 0.7.1 → 0.7.2 proven on the Mac (TEAM-124).
- Updater key: ~/.tauri/team-hub-updater.key(+.password,.pub); secrets TAURI_SIGNING_PRIVATE_KEY(+_PASSWORD).
  The private key exists only on this Mac and as the secret: the user must back it up.
- Mac state: TeamHub 0.7.2 in /Applications, Codex CLI 0.175.0, repositories folder ~/Projects
  (settings backup in session scratchpad rel071/settings.backup.json).

## Open
- TEAM-123: tray menu and native dialogs English-only.
- TEAM-121 bridge not yet run on macOS (Linux e2e + CI compile only). Try `npm run tauri:agent` on the Mac.
- App thread TEAM-116 (worktree + branch feature/TEAM-116-… under the app's worktrees folder): forget it in the app.

## Gotchas
- Release builds are hardened: argent cannot drive them; cua-driver works when TeamHub is frontmost (End key scrolls
  Settings; dragging the scrollbar often selects text instead); the native Open panel and tray menu are not scriptable.
- Upgrading from ad-hoc 0.5.0 or older: one keychain password prompt; the old token may need Disconnect + sign in.
- Version bumps must include apps/desktop/core/Cargo.toml and the root Cargo.lock (check-version.mjs checks them).
