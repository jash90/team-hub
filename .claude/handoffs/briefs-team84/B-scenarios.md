## PR B (wave 2): TEAM-84: Scenarios are built from library steps and run on a runner, with a result per step
Refreshed 2026-12-09 against origin/main 12442bf (after #133 and #134). Read 00-shared.md first (its "Merged A/R facts" section
is current; its older file:line list predates #133/#134). This brief wins over the older notes where they differ.

User decisions (2026-12-09, settled): the new tab is "Scenariusze z kroków" (the TEAM-30 tab "Scenariusze" stays unchanged,
use a different i18n key than `Scenarios`); fold in the two nits marked "Folded nit" below; the prod check uses a real account
the user adds to THSYNC's e2e settings (not part of this PR).

## Corrections to the old brief (facts on origin/main)
1. Step delete already exists (`library.rs:724 delete_step`, refuses only `SIGN_IN_STAYS`). B adds the in-use refusal;
   `E2eLibraryStep` (`types.rs:1164+`) has no usage count yet.
2. `ON DELETE RESTRICT` on step_id would break project deletion (SQLite checks RESTRICT at once during the cascade). Use
   the default NO ACTION plus the app check in `delete_step`, and test project deletion with a scenario that uses a step.
3. `start_scenario_run(tx, project_id, name, steps, requested_by)` (`library_test.rs:312`) has no runner choice. Add
   `on_runner: Option<Id>` with the checks `jobs::create` uses (`jobs.rs:253`). `runners.rs:271-275` has no work label for
   `scenario-run`: add it so the Run dialog can list runners that announce the kind.
4. More refusals exist than the brief lists (all from `library_test`, plain `String` → 400, plus 409 no app URL / no org
   model key / monthly cap). The composer shows them through the code preview instead of re-implementing them.
5. `step_results(result, steps)` (`library_test.rs:424`) numbers steps 1..n in order; output has `error_code` and `error`.
   Store positions as contiguous 1..n in both new tables (same base as `step_results`, no mapping), rewritten on every
   save. Ingest (`routes.rs:36 post_run`, :136-200) does not call it yet.
- There is no args column in the library: the only parameter is the sign-in account (`ResolvedStep.account`). So the
  scenario step stores `account TEXT NULL`, not args JSON.
- Linking a run step into the report/player uses `runPath` / `sessionPath` (`shared.tsx:53,142`): a scenario run has real
  results, so `sessionStepOf` (exploration-only) is not needed.

## Scope
Title `TEAM-84: Scenarios are built from library steps and run on a runner, with a result per step`, slug
`team84-scenarios`, branch `feature/TEAM-84-scenarios` from origin/main 12442bf.

**Migrations** (append to `modules/e2e/src/schema.rs` MIGRATIONS; never add columns to e2e_job/settings/run/result):
- `e2e_library_scenario(id, project_id FK project CASCADE, name, description, created_by, created_at, updated_by, updated_at)`
- `e2e_library_scenario_step(scenario_id FK CASCADE, position, step_id REFERENCES e2e_library_step (NO ACTION), account TEXT NULL, PK(scenario_id, position))`
- `e2e_library_scenario_run(job_id PK FK e2e_job CASCADE, scenario_id FK CASCADE)`
- `e2e_library_run_step(job_id FK e2e_job CASCADE, position, step_id REFERENCES e2e_library_step ON DELETE SET NULL, step_version, title, account, status NULL, started_at, duration_ms, error_code, error, PK(job_id, position))`:
  snapshot written at run start (status NULL = waiting), filled at ingest. SET NULL so a step removed from every scenario
  can still be deleted while old run history keeps its title snapshot.
- Add all four to `org_tables()` (`lib.rs:126`) and the export fill (`crates/hub-server/tests/org_export.rs:569`).
  Org deletion (`lib.rs:187`): the two job-keyed tables (`e2e_library_scenario_run`, `e2e_library_run_step`) go into the
  batch list next to `e2e_job_file` and before `e2e_job`; the scenario tables go into the list before the library-step
  tables if those are batch-deleted there, otherwise they ride the project cascade like the library tables. Whatever the
  order, `e2e_library_scenario_step` must be gone before `e2e_library_step`. Tests: project deletion AND org deletion with
  a scenario that uses a step and has a run (this is what proves the RESTRICT-vs-NO-ACTION point).

**Server** (new `modules/e2e/src/library_scenarios.rs`, routes registered like `library.rs:71-77`; read = project read,
write = `require_edit`, 404 outside the project, as `step_for` :642):
- `GET/POST /projects/{key}/library/scenarios`; `GET/PUT/DELETE /library/scenarios/{id}`. PUT carries name, description and
  the full ordered list `[{stepId, account?}]`: steps must belong to the project; a `sign_in` step needs an account that is
  an `E2eAccount.name` of the project; an `act` step takes no account.
- `GET /library/scenarios/{id}/code`: runs `library_test` on the latest step versions; returns `{code, secretNames}` or the
  refusal text as a problem (never a secret value).
- `POST /library/scenarios/{id}/runs {runner?}`: edit permission, resolve latest versions, `start_scenario_run` (with
  `on_runner`), then in the same tx write `e2e_library_scenario_run` and the `e2e_library_run_step` snapshot; 201 `{jobId}`.
- `on_runner` is refused (400) when that runner does not announce `scenario-run` (`next_for` filters by kinds, so such a
  pinned job would wait forever); the Run dialog lists only runners announcing it (check whether `explorers()` in
  `explore-dialog.tsx:147` or `useTestRunners` already filters by capability, and copy that one).
- `GET /library/scenarios/{id}/runs`: history, newest first: job state, run id when ingested, per-step rows. A job that
  ended with no report (cancelled, runner error) shows its NULL rows as "not run", derived from the finished job state.
- Ingest: in `post_run`, when `jobs::kind_of` is `scenario-run`, call `step_results` on the result and update the
  run-step rows of that job (count = snapshot rows).
- Library: `delete_step` refuses 409 `STEP_IN_USE` (with the count) while a scenario uses the step; `E2eLibraryStep` gets
  `usedIn` (list and read) for the editor warning „używany w N scenariuszach”.
- Folded nit: scenario-run rows are not counted in `scenarios::default_folder`.
- Server error texts get Polish in `web/src/i18n/server.pl.ts`; ts-rs bindings for new types.

**Web** (new `modules/e2e/web/library-scenarios.tsx` + pure helpers in `library-scenarios.ts`, tab registered in
`index.tsx:313,345-388` next to `t('Library')`, label key distinct from the TEAM-30 `Scenarios` key, Polish
„Scenariusze z kroków” in `pl.ts`):
- List; composer: add from library with search (`matchesSearch` from `library.ts`), up/down, remove, account dropdown for
  sign-in steps, `{{NAME}}` chips with missing-secret warnings (reuse `SecretText`, `SecretWarnings` from `library.tsx`);
  code preview with problems; Run dialog with runner choice (`useTestRunners`, `RunnerLine` from `jobs.tsx:122,135`) and
  the existing "video is not masked" warning; run history with per-step status linking into the run report/player.
- Step editor in the library shows the "used in N scenarios" warning; delete of a used step shows the refusal.
- Folded nit: the library tab and the new tab are reachable in a project with no runs.

**Tests**: `modules/e2e/tests/library_scenarios_api.rs` reusing the patterns of `library_api.rs` (Hub, post_run) and
`scenario_run_api.rs` (ModelKeeper, claim, fixture `report-scenario-run.json`). Pin: CRUD + permission (reader cannot
write, other project 404); account validation; contiguous positions after reorder; step delete refused while used and
allowed after (with run history kept); project and org deletion with a used step succeed; run refusals (no app URL,
missing/short/username secret, runner without `scenario-run`) with no job left behind; runner choice; snapshot written at
start; ingest puts the failed status on the right position and not-run after it; a cancelled job shows not-run; code preview contains secret names and never a value; scenario-run not in `default_folder`. Web node tests in
`modules/e2e/tests/web/library-scenarios.test.ts` (as `library.test.ts`).

