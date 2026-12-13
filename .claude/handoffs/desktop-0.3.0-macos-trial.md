# Handoff: desktop 0.3.0, macOS trial (2026-11-13)

## Done
- main = sign-in work + macOS fixes + local Runners/Tests views removed (owner's decision) + 0.3.0.
  The three handed-over commits were re-created without attribution trailers, so
  origin/claude/eager-heisenberg-uvbubg no longer matches main's history (same content).
- Production (Railway) deployed: POST /api/desktop/pairings answers; landing/tools/verify.js
  passed 119 checks against https://team-hub-raccoon.up.railway.app/.
- desktop-v0.3.0 published and Latest; macOS dmgs signed, notarized, stapled; SHA256SUMS regenerated.
- macOS trial (dev build, macOS 27 arm64): checklist A1-A4, B5-B8, C10-C12, D13-D14, E15-E16 pass.
  Found and fixed: tracker one title bar too high (stage.rs title_bar); computer name on macOS
  (config.rs gethostname); five Linux-only tests; e2e-real-server.sh (stale expectation 1 -> 3, pgrep -c).

## Open
- B9 not verified: a GitHub link in the tracker opening in the system browser (needs a real click).
- A2-A4 not repeated on the installed signed 0.3.0 app; the computer-name fix not seen in a running app.
- Landing: desktop screenshots (en-desk-*/pl-desk-*) predate the tracker in the window; texts say so.
  New screenshots under new file names still to be taken, incl. replacing the Runners/Tests figures.
- /desktop/pair?code=XXXX "expired or declined" text not checked in a signed-in browser.
- Windows: nothing run. Branch cloud-runner (4096a52) untouched: ask the owner.
- One clippy warning on this toolchain: modules/jira/src/import.rs:1272 (bool expression).
- Local branches merge-ready and claude/eager-heisenberg-uvbubg can be deleted.

## Gotchas
- macOS 27 release builds need CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP=false.
- Keychain service team-hub-desktop is shared by dev builds and the installed app, whatever TEAM_HUB_DESKTOP_DIR says.
- Notarization password: keyvault slug apple-specific-account (apple-passwordspecific is rejected).
- landing/tools/verify.js needs playwright (NODE_PATH to an install outside the repo works).
