# TEAM-33: engine and provider fields on runs, and runs matched to runners that announce the engine (one PR)

Epic TEAM-31; read TEAM-33 and docs/engines-and-providers.md (merged #140; its build order section for TEAM-33 with
file:line, including the review fixes: engine matching must cover EVERY path that takes a queued run, not only claim and
pinnable, and the engine/provider must be carried from the server's run to the runner's thread and StartThread).
TEAM-35 (#145) added an optional `engine` on StartThread and a helper lookup per engine on the runner; TEAM-41 (#148)
the security suite.

## Build
- Server: `agent_run.engine` (default "claude-code") and keep `agent_run.provider` (today it is nulled when a runner takes
  the run, modules/agents/src/runs.rs ~1024-1035 — stop doing that for code runs that carry a provider). Migration
  append-only; old rows = claude-code / anthropic.
- Runner heartbeat announces engines (and providers it can use) next to `kinds` (runs.rs ~674-689, agent_runner table
  schema.rs ~66; runner side apps/desktop/core/src/api.rs). Old runners without the field = ["claude-code"].
- Every claim/assignment path filters by engine (claim ~815-876, pinnable, and the other paths the doc names); a run
  for an engine no online runner announces stays queued with a visible reason ("Żaden runner nie obsługuje silnika X").
- The claimed run carries engine + provider to the runner, which passes engine into StartThread (TEAM-35 lookup).
- API/types/bindings + docs (docs/agent-runs.md, docs/runners.md). No UI picker yet (TEAM-39); show engine/provider on
  the run page read-only.
- Back up nothing yourself; the coordinator backs up prod before merging a migration.

## Tests (first)
crates/hub-server/tests/runners.rs style: old runner + old run behave as today; a codex run is not claimed by a
claude-code-only runner and shows the reason; a runner announcing codex claims it; provider kept on the run; desktop
runner passes engine to StartThread (apps/desktop/core tests); migration test.
