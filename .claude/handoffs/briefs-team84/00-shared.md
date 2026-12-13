# TEAM-84 shared facts and settled decisions (read with your PR's brief)

Ticket TEAM-84 (child of TEAM-24): a per-project step library built from exploration steps (local dedupe, no model cost),
scenarios composed from library steps in team-hub and run only on a runner (never a PR to the repo), and project secrets used
as hidden variables `{{NAME}}`. Base for PR B: origin/main 12442bf (A = #133 6f100a3, R = #134 12442bf merged). Full approved plan:
/Users/bartlomiejzimny/.claude/plans/claude-handoffs-backlog-2026-zippy-popcorn-of-d9e6d3cd-c0af-4afe-bc7e-7bfb1e8aa003.md

## Code facts (file:line against 4643870, BEFORE #133/#134: lines in jobs.rs, lib.rs, types.rs, schema.rs moved; re-check)
- Exploration steps exist only in the JSON blob `e2e_run.explore` (capped 2 MB, `modules/e2e/src/report.rs:22,768`). Step shape
  `{index, title, instruction, status: passed|failed|blocked|exhausted, summary, errorCode, startedAt, durationMs}`
  (`modules/e2e/web/exploration.ts:70-79`, parse :139-157). No step/finding tables. Report view
  `modules/e2e/web/exploration-report.tsx` (`StepRow` :74-93, steps list :414, findings :435 with "Create issues" checkboxes).
  TEAM-30's "Create scenarios" has its own selection in `web/scenarios.tsx:108-213` / `web/scenarios.ts:12-25`.
- e2e migrations: `pub const MIGRATIONS` in `modules/e2e/src/schema.rs`, append only (version = position). New tables go into
  `org_tables()` (`modules/e2e/src/lib.rs:124-142`) and the export test fill (`crates/hub-server/tests/org_export.rs:659`);
  delete with the project. `crates/hub-server/tests/keys_migration.rs:105-125` pops added columns of e2e_job, e2e_settings,
  e2e_run, e2e_result by position: DO NOT add columns to those tables; use new tables.
- Project secrets: core `secret` table, name `e2e:<project_id>:<NAME>`, sealed, write-only, audited
  (`modules/e2e/src/settings.rs:50-65,93-100,178 secret_values,482-547`). Accounts `[{name, usernameSecret, passwordSecret}]`
  in `e2e_settings.accounts` (`types.rs:566`, validation `settings.rs:295-358`). Account usernames ARE project secrets.
- Runner (Rust, `apps/desktop/core`, also the headless `hub-runner` of `apps/runner/Dockerfile`): claim `run_next`
  (`apps/desktop/core/src/jobs.rs:886`), kinds announced at `api.rs:115`, `carry_out` :1158, `own_suite` :1084 (scaffold from
  server, `checked_scaffold` :250 allows a fixed file-name set), app-only path skips checkout :1181, `environment` :1505 (all
  secrets as env, `env_clear` :1762), log masking `Session::push` :570-576 (list :897), `send_results` :2664 (posts report.json
  + artifacts to `/projects/{key}/runs?job=`), model key only as `TEAM_HUB_MODEL_KEY` for the e2e command (:1256,:1343),
  config builder `team_hub_config` :1977-2087.
- Server jobs: `modules/e2e/src/jobs.rs` (create :178, claim :781 with `next_for` :752 filtering by runner kinds, `Claimed`
  :658, `hand_model` :714, finish :1059). Kinds enum `types.rs:685`. Scaffold `modules/e2e/src/scaffold.rs` (pinned packages
  :22, `config` :108 maps accounts into e2e `credentials`, setup test per account :150-169 using
  `agent.act('Sign in with the given user name and password', { params: { username: account.username, password: account.password } })`).
  TEAM-30 generator `modules/e2e/src/scenarios.rs` (`ts_string` :148, `generate` :282).
- Exploration-vs-suite rule by job kind join: see `is_exploration` logic in `modules/e2e/src/model.rs` (TEAM-28).
- History pattern: `wiki_revision` (`modules/wiki/src/lib.rs:68`).
- Tests: `modules/e2e/tests/*_api.rs` with `tests/common/mod.rs` helpers (test_app, person/project/member, Client, runner
  `connect`), fixtures in `modules/e2e/tests/fixtures` (`report-real.trimmed.json`, `report-explore-findings.json`), web node
  tests `modules/e2e/tests/web/*.test.ts`. ts-rs bindings via `#[ts(export)]`.

## e2e 0.26.1 secrets (docs in e2e/node_modules/e2e/docs/reference/security.mdx, authentication.mdx)
- `secrets.get(NAME)` and `credentials.user(n).password` are handles. Passed in `agent.act(text, { params })` the model sees only
  the name (fills via `type_secret {target, name}`), the value is resolved at fill time; report.json, trace.md, ai-trace,
  console are redacted to `<secret:NAME>`, also plain-string copies of a registered value. Config `secrets: { NAME: value }`;
  a static value must be ≥6 characters; an `undefined` entry falls back to env `E2E_SECRET_<NAME>`.
- No `{{NAME}}` substitution exists in e2e: team-hub translates.
- Not covered: usernames (plain strings), video, screenshots of non-password inputs, changed forms (hash/base64/partial).
- Keys passed in code (`createAnthropic({ apiKey })`) are not redacted unless registered as a secret (security.mdx:290-292).
- report-v1: `result.attempts[].steps[]` with `kind` (agent, step, …), `status`, `startedAt`, `durationMs`, `parent`
  (`e2e/node_modules/e2e/schema/report-v1.schema.json` `$defs.step`); `test.step(title, fn)` exists
  (`e2e/node_modules/@e2e-dev/core/dist/types.d.ts:966`). An attempt stops at the failing step (later steps absent).

## Settled user decisions (do not reopen)
- Usernames stay visible to the model and in reports; passwords and `{{NAME}}` secrets are hidden.
- Scenario runs always record video, with the existing "video is not masked" warning.
- Editing a library step changes it in every scenario (latest version); editor warns "used in N scenarios"; every version goes
  to history.
- Accepted limits: a `{{NAME}}` secret typed into a plain input shows in screenshots (also the model's) and video; the step
  editor warns about it.

## Secret rule (all PRs)
- The server never writes a secret value into generated code or a step.
- `{{NAME}}` in a step → in generated code the text `the secret NAME` + `params: { NAME: secrets.get("NAME") }`.
- Only scenario-run configs register e2e `secrets: { NAME: process.env.NAME }`, and only the names the run's steps reference
  (never all project secrets: a registered username would be redacted to `<secret:…>` inside the plain sign-in params). The
  explore scaffold stays unchanged.
- A run refuses (clear message) when a referenced secret is missing, shorter than 6 characters, or is some account's
  `usernameSecret` (use the login step instead).
- On saving a step: `<secret:NAME>` from the redacted report → `{{NAME}}`; a literal value of a project secret (≥6 chars, not a
  username secret) in the text → `{{NAME}}` with a notice. `<secret:<account>.password>` means a login: suggest the login step.

## Login step
Built-in library row of kind `sign_in`, text "Zaloguj jako {konto}" (Polish UI copy; instruction text sent to the model in
English: "Sign out if someone is signed in, then sign in with the given user name and password"), created idempotently per
project, editable text, not deletable, one parameter of type account. Generated as
`const a = credentials.user("<account>"); await agent.act("<instruction>", { params: { username: a.username, password: a.password } });`
A scenario may use it several times with different accounts.

## Merged A/R facts (origin/main 12442bf, current)
- Migrations (`modules/e2e/src/schema.rs`): `e2e_library_step(id, project_id FK CASCADE, kind 'act'|'sign_in', title,
  instruction, version, source_run_id FK e2e_run SET NULL, source_step_index, created_by/at, updated_by/at)` (:438-468; unique
  partial index one sign_in per project; indexes mirrored in `crates/hub-server/tests/keys_migration.rs:553-560`);
  `e2e_library_step_revision(id, step_id FK CASCADE, version, kind, title, instruction, author_id, author_label, created_at,
  UNIQUE(step_id, version))` (:457); `e2e_job_file(job_id FK CASCADE, path, code, PK(job_id,path))` (:477) holding
  `tests/scenario.e2e.ts` and `secret-names.json`. No params/args column: `{konto}` is literal title text.
- `org_tables()` `modules/e2e/src/lib.rs:126` (e2e_job_file :138, library :144-148); org-deletion batches `lib.rs:187`
  (has e2e_job_file, not the library tables); `project_deleting` `lib.rs:167` only forgets secrets, the rest is FK cascade.
  Export fill `crates/hub-server/tests/org_export.rs:569` (:668, :673-674).
- `library.rs` routes (:71-77): `GET/POST /projects/{key}/library/steps` (list/create), `POST .../library/steps/similar`,
  `GET/PUT/DELETE /library/steps/{id}` (read_step/update/remove), `GET /library/steps/{id}/revisions`,
  `POST /runs/{id}/library-steps` (from_run). `delete_step` :724 (409 `SIGN_IN_STAYS` only). `step_for(conn,user,id,edit)`
  :642 (404 outside project, `require_edit()` when editing); `library()` :671; `ensure_sign_in(tx, project_id)` :567 with
  `SIGN_IN_TITLE`/`SIGN_IN_INSTRUCTION` :56-57, lazily on read :588; `secret_refs` :195.
- Types `types.rs:1164-1360`: `E2eLibraryStepKind {Act, SignIn}`, `E2eLibraryStep {id, kind, title, instruction, version,
  sourceRunId, sourceStepIndex, createdAt, updatedAt, updatedBy}`, `E2eLibrary {steps, secretNames, canEdit}`,
  `E2eLibraryStepInput`, `E2eLibrarySaved {step, notices}`, `E2eLibraryRevision`. `E2eRun.scenario_run` :153.
- `modules/e2e/src/library_test.rs`: `library_test(name, steps: &[ResolvedStep], secrets: &SecretFacts, accounts:
  &[E2eAccount]) -> Result<LibraryTest, String>` :218; `ResolvedStep {position, kind: StepKind::{Act,SignIn}, title,
  instruction, account: Option<String>}` :57/:66; `SecretFacts` :84 (`of_values`); `LibraryTest {file, code, secrets}` :116.
  Refusals (String -> 400): no steps, act without instruction, sign-in without/unknown account or missing username/password
  secret or short password, sign-in text naming `username`/`password`, `checked_secrets` :170 (unknown, `TEAM_HUB_MODEL_KEY`,
  username secret, short), case-only clashes, code > 256 KB. Each step -> `test.step("<n>. <title>")`.
- `start_scenario_run(tx, project_id, name, steps, requested_by) -> ApiResult<Id>` :312: caller checks edit; 409 no app URL,
  409 no org model key / monthly cap; inserts e2e_job kind `scenario-run` (repo/ref '', video+trace on, own_suite=1) + two
  e2e_job_file rows; announces. No route calls it (only `tests/scenario_run_api.rs:108`). No runner choice
  (compare `jobs::create` `jobs.rs:253`); `runners.rs:271-275` has no work label for scenario-run.
- `step_results(result: &Value, steps: usize) -> Vec<StepResult>` :424; `StepResult {position (1..n), status, started_at,
  duration_ms, error_code, error}` :401; statuses passed/failed/blocked/timed-out/cancelled/not-run :363; n-th top-level
  `kind=step` entry of the last attempt = step n. Ingest `post_run` `routes.rs:36` (:136-200) uses `jobs::kind_of`
  (`jobs.rs:1164`) but does not call `step_results`. `IS_SCENARIO_RUN`/`IS_ASIDE` `model.rs:71-90` keep such runs out of
  latest run, tests and stats.
- Web: tabs `modules/e2e/web/index.tsx:313` (`useStored`), arrays :345-357 (explorations-only) and :374-388; `t('Library')`
  -> "Biblioteka" `pl.ts:574`; `Scenarios` key `pl.ts:554` belongs to TEAM-30. `library.tsx`: `LibraryView` :216,
  `SaveToLibraryDialog` :344, `SecretText`, `SecretWarnings`, `tellNotices`, inline `api.*` with `libraryPath` :40.
  `library.ts`: `secretSegments`, `unknownSecrets`, `matchesSearch`. Runner choice: `useTestRunners`, `RunnerLine`
  (`jobs.tsx:122,135`), `explorers()` (`explore-dialog.tsx:147`); `run-dialog.tsx` exports only `RunTestsButton`, `listedTest`.
  Links: `runPath`, `sessionPath` (`shared.tsx:53,142`).
- Tests: `modules/e2e/tests/library_api.rs` (local `Hub` :24, `hub()`, `post_run`, `count`), `tests/scenario_run_api.rs`
  (`ModelKeeper` :33, `act()`, `sign_in()`, `start()`, `refusal()`, `claim()`, fixture `tests/fixtures/report-scenario-run.json`),
  `tests/common/mod.rs` (test_app, person, person_in, project, member, with_suite, Client send/get/post/put_json/delete/refused).
  Web: `modules/e2e/tests/web/library.test.ts` (node:test + `web/tests/render.ts`).
