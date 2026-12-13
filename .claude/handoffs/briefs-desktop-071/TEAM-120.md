# TEAM-120: the desktop app updates itself from the newest published desktop-v* release

User request (2026-12-11): "add the ability to update based on the version tag". Today there is no updater (README
"Releasing": "There is no updater"; release notes: "There is no automatic update").

USER DECISIONS (settled): Tauri's updater. The app checks the newest PUBLISHED release at start and from a button
(Settings, and the tray menu), and when it is newer than itself shows "TeamHub <version> is available" with its notes and
an *Update* button; on click it downloads the signed update, installs it and restarts. It never installs without the
click. macOS, Windows and Linux (AppImage; the .deb/.rpm are updated by the system's package manager, so the app only says
a new version exists and links to the release there). Drafts are never offered.

Keys (done by the coordinator): a minisign key pair made with `tauri signer generate`. The PRIVATE key and its password
are repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (jash90/team-hub). The PUBLIC
key, for `plugins.updater.pubkey` in apps/desktop/src-tauri/tauri.conf.json, is exactly:
`dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDU0NkE5NTQ3QTUyM0U3MzgKUldRNDV5T2xSNVZxVkFBNnF1TVNxc3ZodHhvQUZiV3IxUDcwZWJScExMWTJieklPcjNtVkhSV2EK`
Never look for or print the private key.

Docs: Tauri v2 updater plugin, `npx -y ctx7@latest docs /tauri-apps/tauri-docs "updater ..."` and
`/tauri-apps/plugins-workspace`. Key facts already checked: `bundle.createUpdaterArtifacts: true`; `plugins.updater.pubkey`
(the key content, not a path) and `plugins.updater.endpoints` (array; a static GitHub file works:
`https://github.com/jash90/team-hub/releases/latest/download/latest.json`, and GitHub's "latest" is the newest published
non-draft, non-prerelease release, so drafts are never served); static JSON needs `version`, `platforms.<os>-<arch>.url`
and `.signature` (the content of the .sig file), the whole file is validated, keys `darwin-aarch64`, `darwin-x86_64`,
`windows-x86_64`, `linux-x86_64`; Rust: `tauri_plugin_updater::UpdaterExt`, `app.updater()?.check().await?`, then
`update.download_and_install(on_chunk, on_finish)` and `app.restart()`. Check the plugin's capability/permission needs.

Build:
- src-tauri: add `tauri-plugin-updater = "2"` (and `tauri-plugin-process` only if needed for restart; prefer
  `AppHandle::restart`), register it, config as above, `createUpdaterArtifacts: true`. Update Cargo.lock (--locked CI).
  Commands the UI calls: check (returns none or {version, notes, date}), install (progress events, then restart). Check at
  start in the background once the window is up; a failed check is quiet at start (logged) and shown when asked by hand.
- The installed app on macOS is in /Applications; the updater replaces the .app bundle. On Linux only the AppImage is
  updatable (`APPIMAGE` env set); for .deb/.rpm show the notice with a link instead of *Update*.
- UI: a small banner/notice in the window when an update is found at start (dismissable for this session), Settings →
  "Updates" section (current version, *Check for updates*, result, *Update*, progress). Polish in pl.ts.
- Release workflow .github/workflows/desktop-release.yml: pass `TAURI_SIGNING_PRIVATE_KEY` /
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` from secrets to the build legs (only when set, the same way the Apple secrets are
  passed, so a fork without them still builds); collect the updater artifacts and their .sig files (macOS
  `<App>.app.tar.gz` per architecture, Windows the NSIS `-setup.exe` (and its .sig), Linux the `.AppImage` (and its .sig));
  MISSING KEY: verify (docs/source of tauri-bundler) whether `tauri build` FAILS when `createUpdaterArtifacts` is true and
  `TAURI_SIGNING_PRIVATE_KEY` is absent. If it does, a leg without the secret must turn updater artifacts off for that build
  (e.g. `--config '{"bundle":{"createUpdaterArtifacts":false}}'`), so a fork or a missing secret never fails the release.
  `latest.json` must list ONLY platforms that have both an artifact and a signature (one incomplete entry invalidates the
  whole file); with none, no latest.json.
  Name them per release like the other assets (e.g. `team-hub-desktop-<v>-macos-arm64.app.tar.gz`); in the draft job write
  `latest.json` (version from the tag, notes = a short line + link to the release, pub_date, platforms with
  `https://github.com/jash90/team-hub/releases/download/desktop-v<v>/<asset>` URLs and the .sig contents) and upload it
  with the other assets; include the new files in SHA256SUMS. A leg without the signing secret produces no updater
  artifacts and the draft has no latest.json (say so in the job log), it must not fail the release.
  Validate the workflow with actionlint/shellcheck if available (docker images rhysd/actionlint, koalaman/shellcheck).
- apps/desktop/scripts/check-packaged.mjs / release checks: extend only if they check the asset list.
- README "Releasing" and the app section: how updates work, which packages update themselves, how the key is kept
  (secret names, public key in tauri.conf.json, losing the private key means users must reinstall by hand once).
- Tests: Rust unit tests for the pure parts you write (e.g. choosing what to offer: newer / same / older version, AppImage vs
  deb, error text), a test for any latest.json builder you write (script or Rust) against fixture .sig files.

Out of scope: release notes, the version bump (coordinator), a pre-release channel.
