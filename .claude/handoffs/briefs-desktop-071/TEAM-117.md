# TEAM-117: Codex is offered as soon as its helper is placed, without restarting the app

Seen on the Mac: 0.7.0 over 0.5.0, first start. The agent runtime's lock changed, so the app fetched it. Codex and
Codex (ChatGPT) were not offered for the whole session; Settings → Codex said "Codex (ChatGPT) cannot run on this computer:
it needs the Codex CLI {version} and a shell sandbox" although `codex` 0.175.0 was on the app's PATH and the sandbox was
available. After quit + start, *Sign in to Codex* appeared and a Codex (ChatGPT) run worked (TEAM-116).

Cause (verify): src-tauri/src/main.rs `setup` opens the core (`Desktop::open(options)`, which runs core/src/app.rs
`App::open` ~2960–3050: `helpers::with_bundled_codex` asks `codex_helper(...)`, which needs `codex-main.ts` beside the
agent helper's script in `<data>/agent-runtime/<hash>/helper-<hash>/`), and only afterwards spawns `fetch_runtime`
(main.rs ~222), which installs the runtime and/or `plan.place_helper()`s the helper folder. So on any start where the
helper folder is not placed yet (new install, update, a deleted runtime), the core decides "no Codex" once and never asks
again. `codex_sign_in` availability (`CodexSignIn::new(..., sign_in_cli.filter(|_| runs))`) and the engines the runner
announces on its heartbeat follow from the same decision.

Build:
1. When the runtime fetch / helper placement succeeds, the core re-detects the bundled Codex helper (the same
   `helpers::bundled_codex` rules: sandbox, CLI, version, helper beside the script) and, when it is now available, adds
   the `codex` helper, the Codex sign-in (`codex-login`) and announces the engines on the next heartbeat; the UI's status
   (Settings → Codex) updates without a restart (an event the UI already listens to, or the status it polls). Nothing
   changes for threads already running. Keep the rules in one place (do not duplicate `bundled_codex`).
   Alternative if it is clearly simpler and correct: place the helper folder BEFORE opening the core when the runtime is
   already complete (the common update case may still need the fetch first), plus the re-detect after a fetch. Say which.
2. Settings → Codex shows the real reason Codex cannot run: the core already keeps `codex_note` (why Codex is not offered:
   no sandbox / no CLI / wrong version / CLI did not answer / no helper beside the agent helper's script). Expose it in the
   status the Settings view reads and show it (Polish in ui/src/pl.ts); keep the generic sentence only as a fallback.
   For "no helper yet because the runtime is being fetched", say that Codex becomes available when the runtime is ready.
3. Tests: core-level tests that (a) an app opened without the helper folder offers no Codex, then after the
   re-detect with the folder present offers Codex and Codex (ChatGPT) and announces them; (b) the reason reaches the status.
   Use the existing fakes (fake-codex.mjs reports CODEX_VERSION; helpers tests build wrong versions from CODEX_CLI_VERSION).

Out of scope: release notes, version bump.
