# TEAM-37: a Codex helper with the same restrictions, using the person's OpenAI key (one PR; login is a later PR)

Epic TEAM-31; read TEAM-37, docs/engines-and-providers.md (Codex CLI `codex exec`: headless, sandbox modes, MCP, resume)
and docs/sidecar-protocol.md (TEAM-35: the protocol and how a second engine plugs in; helpers per engine in
apps/desktop/core/src/helpers.rs; sidecar/src split into protocol.ts + claude-code.ts). TEAM-41 suite
(apps/desktop/core/tests/helper_security.rs) must cover the new engine with ONE line.
## Build
- A `codex` engine helper (sidecar/src/codex.ts or a separate helper per the protocol doc) that drives `codex exec`
  (JSON event output) for a thread: start, continue/resume, stop; maps Codex events to the protocol's FromSidecar
  messages; hands team-hub's propose_* tools through MCP the way the doc decided; sandbox: workspace-write in the
  worktree, network off, approvals never; settings/MCP from disk ignored (CODEX_HOME pointing to a per-thread empty dir).
- Key: the run's OpenAI key from `modelKey` (TEAM-34) as OPENAI_API_KEY (verify the exact env/auth mechanism for
  `codex exec` in current docs via ctx7; quote it). Login-based auth is NOT in this PR (TEAM-37 PR 2 later: per-thread
  CODEX_HOME copied from the person's login, 0600, wiped after; runner announces "codex with login" separately).
- Pin the Codex CLI version the helper expects (package.json / install script) and fail clearly when it is missing.
- Runner announces (codex, openai) only when the helper and the CLI are present.
- Add `security_suite!(codex, …)` with a scripted model the way the suite drives Claude Code (if Codex cannot be pointed at
  the stand-in model, document why and test with the fake agent in codex mode).
## Tests: helper unit tests (event mapping), runner picks the codex helper for codex runs, suite line, missing CLI →
clear error.
