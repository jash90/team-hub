## PR R: TEAM-84: A runner runs a test generated in team-hub in its own suite, with secrets the model never sees
Slug team84-runner, branch feature/TEAM-84-runner, from origin/main 4643870. FIRST read
/Users/bartlomiejzimny/Projects/team-hub/.claude/handoffs/briefs-team84/00-shared.md (facts, secret rule, login step, decisions).
A parallel lane (PR A, slug team84-library) builds the library tables/UI and also appends e2e migrations; do not touch its scope.
This PR has no user-facing entry point: PR B (later) adds the scenarios UI and the route that calls `start_scenario_run`. Say so in
the PR body; cover everything with tests.

### Generator (pure, e.g. `modules/e2e/src/library_test.rs`)
- `ResolvedStep { position, kind: Act|SignIn, title, instruction, account: Option<String> }`.
- `library_test(name, steps, secrets: &SecretFacts, accounts) -> Result<GeneratedTest>` where `SecretFacts` knows per project
  secret name: exists, length ≥6, used as some account's usernameSecret — but NOT the values (the generator never sees values).
- Output: one file `import { test, credentials, secrets } from 'e2e'` (check the real export names in
  e2e/node_modules/e2e/dist/index.d.ts), one `test(<name>, async ({ app, agent }) => { await app.open(); ... })`, each step wrapped in
  `await test.step("<position>. <title>", async () => { ... })`.
  - Act step: `{{NAME}}` occurrences → instruction text `the secret NAME`, params `{ NAME: secrets.get("NAME") }` (deduped).
  - SignIn step: the login pattern from the shared brief with `credentials.user("<account>")`.
  - All strings through `ts_string` (`modules/e2e/src/scenarios.rs:148`).
- Errors (messages for the UI, translated in server.pl.ts): unknown secret, secret shorter than 6, secret that is a username secret,
  unknown account, sign_in without account, no steps.
- Returns also the list of referenced secret names (for the config).

### Job kind `scenario-run`
- Add to `E2eJobKind` (`modules/e2e/src/types.rs:685`), takes a model (like explore, `:715`). Runner announces `"scenario-run"` in
  kinds (`apps/desktop/core/src/api.rs:115`); `next_for` hands it only to runners announcing it (old runners never get it).
- `start_scenario_run(tx, project, name, steps, requested_by) -> Result<job_id>`: requires the project's app URL (refuse otherwise),
  builds `SecretFacts` from settings (names/lengths only), generates the file, inserts the job (kind scenario-run, video on, trace on)
  and the file into a NEW table `e2e_job_file(job_id, path, code, PRIMARY KEY(job_id, path))` (append migration; org_tables/export
  per the shared brief; delete with job/project). No new e2e_job columns (keys_migration gotcha).
- Claim (`modules/e2e/src/jobs.rs:781`): for scenario-run attach the own-suite scaffold whose `e2e.config.ts` additionally has
  `secrets: { NAME: process.env.NAME, ... }` for exactly the referenced names (store them, e.g. as a JSON file entry or recompute
  from steps — your choice, but the explore scaffold output must stay byte-identical; add a test for that), plus the test file under
  the suite's tests folder. Extend the runner's `checked_scaffold` allow-list minimally for the generated file name pattern.
- Runner (`apps/desktop/core/src/jobs.rs`): scenario-run uses the app-only own-suite path (no checkout), writes scaffold + file,
  runs `e2e run <file> --config <scaffold config> --video on --trace on --retries 0` (check flag spelling against the existing run
  arguments at :1268-1284), sends with `send_results` to `/runs?job=`, finishes like run jobs. Model key only as
  `TEAM_HUB_MODEL_KEY` as today.
- Runs of scenario-run jobs stay out of suite stats, the test catalog, failing tests and "Create bug" (rule by job-kind join, like
  TEAM-28's exploration rule in `modules/e2e/src/model.rs`).

### Model key redaction (fixes a leak for explorations too)
In `team_hub_config` (runner jobs.rs:1977-2087) register the model key as an e2e secret (e.g. `TEAM_HUB_MODEL_KEY:
process.env.TEAM_HUB_MODEL_KEY`), MERGED into the suite's existing `secrets` (never replacing them; mind suites whose own config
defines secrets/credentials). Unit test on the generated config text.

### Per-step results
`step_results(report_result) -> Vec<StepResult { position, status: passed|failed|blocked|timed-out|cancelled|not-run, started_at,
duration_ms, error }>`: in the last attempt, the n-th top-level (no `parent`) entry of kind `step` is position n; missing positions
are `not-run`; error from the failing nested step/attempt error. Build a fixture report (shape of report-real.trimmed.json, kind
`step` entries with nested `agent` children) with a failing middle step. B will store these; here a pure function + tests.

### Tests
Generated code contains `secrets.get("X")` and never a known fake secret value; sign_in shape with a ≥6-char username stays a plain
param and the username secret is NOT registered; refusals (missing/short/username secret, unknown account, no app URL); claim only
for runners announcing scenario-run; scenario-run config registers only referenced names; explore scaffold unchanged; job file
stored and removed with the project; model key registered in the runner config; runner unit tests for arguments/allow-list;
step_results mapping.
