# TEAM-41: one security test suite every runner helper (engine) must pass (one PR, apps/desktop)

Epic TEAM-31; read TEAM-41 and docs/engines-and-providers.md (merged #140) and docs/sidecar-protocol.md (TEAM-35, #145).
Confinement tests exist only for today's helper and the fake agent: apps/desktop/core/tests/{helper_env,runners,
runner_binary}.rs. TEAM-35 added a helper lookup per engine.

## Build
- A shared, engine-parameterized suite (written against the protocol contract, not the Agent SDK internals) that every
  helper registered for an engine must pass: env holds only what the runner allows (no runner secrets, only the chosen
  provider's key), file access outside the worktree refused, shell network refused, no push/PR without a proposal,
  no settings/hooks/MCP from disk, unknown tool refused, cancellation ends all child processes, credentials never in
  logs. Use the guarantees table in docs/engines-and-providers.md as the checklist.
- Run it against the fake agent and today's Claude Code helper (where the CI host allows; mark what needs the real
  SDK/sandbox the same way existing tests do), plus one deliberately leaky helper proving each test can fail.
- Document how a new engine plugs in (one line to add it to the suite) in docs/sidecar-protocol.md.
Base is origin/main AFTER TEAM-35 (#145) merged.

## Also fix (Pullfrog's non-blocking notes on #145, verify each first)
- sidecar/test/sidecar.test.ts ~162-174: `gone()` uses `process.kill(pid, 0)`, which succeeds on a zombie; in a
  container without an init the stopped-turn test fails. Treat state `Z` in /proc/<pid>/stat as gone on Linux.
- apps/desktop/core/src/helpers.rs ~133-135: an `engine_helpers["claude-code"]` entry overrides the given default
  helper and TEAM_HUB_SIDECAR, contrary to the doc comment and docs/sidecar-protocol.md; leave DEFAULT_ENGINE out of
  the engines map (as `named` does).
- docs/sidecar-protocol.md ~21 names `Desktop::helpers` in app.rs; it is `helpers::pick` called from `Desktop::open`.
