# e2e: tests by module, whole flows, whole recordings — PR #10 (7d8cef8) and PR #11 (c802d09), merged 2026-12-01

Done
- Grouping: module = first folder under tests/, or a file right in tests/ by its name (`tests/clients.e2e.ts` -> clients); one-file module has no file head (`grouping.ts`, `groups.tsx`).
- A test is a flow: setups (file name contains `.setup.`) then the test (`flows.ts`, `flow.tsx`). Status = flow status (failed setup fails a skipped test), time = sum.
  - Run view: every setup of the run, same target (`sameTarget` on variant). Tests list: setups with the same `lastRunId`; a setup before no test is shown alone.
- Run tests dialog: setups not offered; whole module = folder (only if it has files there) + files right in tests/ (`selection.ts`).
- Result page: "Whole recording" plays setup recordings, then the test's, with a stage strip (`session-flow.tsx`); the whole-run player plays flows (`run-player.tsx`).
- Pure parts: `cd web && npm test` (34). No CI runs them.

Open / next steps
- Store `kind` (and the consumed session from `e2e list --reporter json`) at ingest; attach setups by session, not by file name.
- The run summary tiles count setups (server counts); the tabs count tests.
- Run tests dialog not checked in a browser (disabled on the demo project).

Gotchas
- `file:line` from the last report can be stale -> `e2e run` ends with NO_TESTS.
- Local check: `TEAM_HUB_PORT=8192 TEAM_HUB_DATA_DIR=<tmp> TEAM_HUB_WEB_DIR=web/dist ./target/debug/team-hub`, POST /api/setup (README demo values), then POST /api/m/e2e/projects/WEB/runs with the `x-csrf-token` header from the setup response.
