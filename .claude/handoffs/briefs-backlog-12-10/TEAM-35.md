# TEAM-35: documented ToSidecar / FromSidecar contract and the Agent SDK parts split out (one PR, apps/desktop + sidecar)

Epic TEAM-31. Read TEAM-35 and TEAM-31 (get_issue). Behaviour must stay the same for today's runs.
Today: protocol apps/desktop/core/src/protocol.rs ~43-127; helper program swappable with TEAM_HUB_SIDECAR
(apps/desktop/core/src/config.rs ~10, read in app.rs ~2799); tests use bin/fake_agent.rs; Agent SDK-specific code in
sidecar/src/main.ts ~68-105, confine.ts, hub-tools.ts. `StartThread` carries no engine, and the runner cannot pick a
helper per engine.

## Build
- docs/sidecar-protocol.md: every message both ways, field by field, ordering, errors, cancellation, what the runner
  guarantees (env, confinement, credentials) and what a helper must do — enough for a second engine (Codex) to be
  written against it without reading the Agent SDK helper.
- Sidecar: separate the engine-neutral part (stdin/stdout protocol loop, hub tools bridge) from the Claude Agent SDK
  engine module, so a second engine plugs in next to it. No behaviour change.
- Runner: an optional `engine` on StartThread (absent = "claude-code", so old servers/runners keep working) and a helper
  lookup per engine (default: today's helper; TEAM_HUB_SIDECAR still overrides for tests). Unknown engine → a clear
  error back to the server, never a silent fallback. Do NOT add engine/provider fields to server runs here (that is
  TEAM-33); keep the server untouched unless the shared protocol types live there.
- Tests: existing apps/desktop/core tests (desktop.rs, runners.rs, helper_env.rs, runner_binary.rs) pass unchanged; new
  tests: missing engine → default helper; explicit claude-code → same; unknown engine → error; fake agent picked per
  engine via config.
