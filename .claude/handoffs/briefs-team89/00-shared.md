# TEAM-89 shared facts and settled decisions (read with your PR's brief)

Ticket TEAM-89 (child of TEAM-24, builds on TEAM-84): saved test accounts with a visible login and a per-account sealed
password (PR A), per-project test files a scenario step uploads (PR B), an optional expected file compared by content with
what the app offered for download (PR C). Base: origin/main 40beb0d. Approved plan:
/Users/bartlomiejzimny/.claude/plans/claude-handoffs-backlog-2026-merry-chipmunk-of-6796fcc5-d03e-4d3c-989a-ad19f81a71d5.md
Plan comment on TEAM-89: 9763. TEAM-84 facts (library, scenarios, runner, secrets rule): ../briefs-team84/00-shared.md
("Merged A/R facts" section) — still true except where this file differs.

## Settled user decisions (do not reopen)
- Storage: test files count only toward the org quota (5 GB); no per-project cap.
- Accounts are SEPARATE from project secrets: the account form has name, login (plain text, visible to people, the model and
  reports) and password (write-only, masked, never shown back). The password is sealed for that account only; it is not in
  the "Sekrety" list and is not picked from it. Project secrets stay as they are (`{{NAME}}` in steps).
- Migration of existing accounts `{name, usernameSecret, passwordSecret}`: login = the username secret's value, account
  password = the password secret's value. The migration NEVER deletes the old project secrets (repo suites and the
  `e2e.config.ts` committed by TEAM-30 PRs read them as `process.env.<NAME>`). The secrets list marks such a secret
  "nie używany przez konta" (it was an account secret before) and a person removes it.
- The explore dialog lists only the project's accounts plus "bez logowania"; the free-text session field goes away.
- Comparison by content, by type: PDF = page count + text of each page (metadata ignored); image = pixels with a small
  tolerance; ZIP = list of entries + content of each (recursively by type); anything else = byte for byte. The result says
  what differs ("strona 3: tekst się różni", "2 strony zamiast 3").
- The scenario picks "the step that downloads the result" (default: the last step); only that step is wrapped in
  `browser.waitForDownload`.
- Test files go into the org export with their bytes: `files/e2e-test-files/<id>/<name>`.
- Proposed defaults (say so in the PR body): upload limit 25 MB (same as attachments); image tolerance: same dimensions, a
  pixel differs when any RGBA channel delta > 8, report count and percent; PDF page text compared after collapsing
  whitespace; type detected by magic bytes (`%PDF-`, `image::guess_format`, `PK\x03\x04`), else bytes.

## Code facts (file:line against 40beb0d)
- Accounts: `E2eAccount` `modules/e2e/src/types.rs:571-576` (TS `web/src/bindings/E2eAccount.ts`), in `E2eSettings.accounts`
  :557; JSON column `e2e_settings.accounts` (`schema.rs:407-418`); copy per scenarios job in `e2e_job.scaffold_accounts`
  (`schema.rs:421-430`), read strictly in `scenarios.rs:815-826` `handed_scaffold` (used :852, :955-956 → committed
  `e2e.config.ts`). `settings::load` (:125/143) does `serde_json::from_str(..).unwrap_or_default()`: a shape change would
  silently empty every account. Validation `settings.rs:297-364`, password ≥ 6 (`MIN_PASSWORD_CHARS` :39, checked in
  `save_secrets` :462-471). `SettingsInput.accounts` (:71) replaces the list.
- Secrets: `secret_key`/`secret_prefix` (`settings.rs:94-100`, `e2e:<pid>:<NAME>`), `forget_secrets` :102 (from
  `project_deleting` `lib.rs:175`), `secret_names` :109 (everything under the prefix is listed), `secret_values` :180,
  `save_secrets` :444-482 (limit 50), audit `audit_saved` :501-549 (SettingsChanged diff of plain settings incl. accounts
  JSON; SecretSet/Rotated/Removed by comparing sealed bytes). Sealing `crates/hub-app/src/secrets.rs`: `set_secret` :44,
  `clear_secret` :56, `get_secret` :62, table `secret(name PK, nonce, sealed, hint, updated_at)`. Export guard
  `crates/hub-server/tests/org_export.rs:303-316`: no sealed bytes in the archive (so never put a sealed password into
  accounts JSON or `scaffold_accounts`).
- Readers of the secret fields: `scaffold.rs:143` (config `"<name>": [process.env.<USER>, process.env.<PASS>]`), :207/209
  README, :262, expected outputs :300-325/:383-389; `library.rs:277,292,449-452` (`Secrets`, `UsernameSecret` notice, test
  :1059); `library_test.rs:97,183-185,257-263,523,636-660` (`SecretFacts.username_of`, `checked_secrets`, sign-in refusals);
  web `settings.tsx:76-121`, `library.ts:152,163`; tests `own_suite_api.rs:49,122-186`, `library_api.rs:46,221`,
  `library_scenarios_api.rs:92`, `scenario_run_api.rs:87`, `tests/web/own-suite.test.ts:38,92-95`,
  `apps/desktop/core/tests/jobs.rs:1352,1378,1449-1453`; docs `docs/e2e-jobs.md:26-30,709,745-806,832,864-930`,
  `docs/runners.md:154`, `e2e/README.md:45`; Polish server texts `web/src/i18n/server.pl.ts:1275,1286,1327,1330,1332`.
- Claim: `claim_job` `modules/e2e/src/jobs.rs:789-909`, `Claimed` :665-683, `RunnerSettings` :609-618 (`secrets`
  name→value map). Runner: `JobSettings.secrets` `apps/desktop/core/src/jobs.rs:196-227`, `environment()` :1562-1572
  (`env.extend(settings.secrets)`), log masking :926 (masks `settings.secrets` values + model key). e2e reads
  `E2E_USER_<NAME>_USERNAME/_PASSWORD` (`settings.rs:312` `account_variable`, `e2e/README.md:45`).
- Explore session: `explore-dialog.tsx:65-95,198,236-254`; server `NewJob.session` `checked_session` `jobs.rs:372`, column
  `e2e_job.session`; runner `explore_arguments` (`apps/desktop/core/src/jobs.rs:1990-2000`) adds `--session <name>`.
  team-hub's own suite saves `session.save(account.name)` in the setup test (`scaffold.rs:192-202`).
- No Rust migration hook (`crates/hub-app/src/db.rs:120-142` runs SQL only). Pattern: idempotent fix in `Module::start`
  (`modules/e2e/src/lib.rs:385-387` → `ingest::refresh_explored_tests` `ingest.rs:163-187`, writes via
  `app.write(Actor::system(..))`). `start` does not run for a disabled module.
- NEVER add columns to e2e_job, e2e_settings, e2e_run, e2e_result (`crates/hub-server/tests/keys_migration.rs:105-137` pops
  trailing columns by position). Other tables may get columns (append-only migrations in `modules/e2e/src/schema.rs`).
- Storage: `storage::check_upload` `crates/hub-app/src/services/storage.rs:144` (disk 507, quota 413 `storage_quota`),
  `room` :150, `recount` :200 hourly. e2e running total `e2e_storage(org_id, used_bytes)` + triggers on `e2e_artifact`
  (`schema.rs:285-318`), `stored_bytes`/`recount_stored_bytes` `lib.rs:245-265`. Org deletion
  `crates/hub-app/src/services/org_deletion.rs` (`remove_file_later` :184, `in_batches`), e2e `org_deleting`
  `lib.rs:179-228`. Project deletion: e2e `artifacts::sweep` on `project.deleted` (`lib.rs:~268`, `artifacts.rs:465`).
  Export `crates/hub-app/src/services/exports/mod.rs:523-542` (attachments as `files/attachments/<id>/<name>`), every module
  table in `Module::org_tables` (`module.rs:351-358`, e2e `lib.rs:126-158`), fill test `org_export.rs:569`.
- Upload pattern: raw body + percent-encoded `x-filename` header + content-type (`crates/hub-server/src/api/attachments.rs:17-63`,
  `MAX_UPLOAD_BYTES` 26 MB, `DefaultBodyLimit`); store `crates/hub-app/src/services/issues/attachments.rs:19,51-106`.
  e2e streaming upload with quota cap: `artifacts.rs:140-255`. Web `api.upload(path, file)` `web/src/api.ts:119-121`,
  list/delete UI `web/src/views/issue/frame.tsx:63-69,195-229`.
- Settings → Testy: `modules/e2e/web/index.tsx:417,455,538`; form `modules/e2e/web/settings.tsx` (`TestSettings` :202,
  `Accounts` :83-121, `Secrets` :127+); Polish `modules/e2e/web/pl.ts` (:309 Sekrety, :418-427 accounts, :515-531 session,
  :622 username notice).
- Runner capabilities are kind strings: runner `apps/desktop/core/src/api.rs:98-126` (`kinds` :118), server allowlist
  `runners::kinds_or_run` `modules/e2e/src/runners.rs:45-56`, predicates :177-194, claim filter `jobs::next_for`
  `jobs.rs:771-786`, pinned runner check `RUNNER_TOO_OLD` (`library_test.rs:55-56,318-326`), work labels
  `runners.rs:271-275`.
- Generator: `library_test.rs:221-304` — each step `await test.step("<n>. <title>", async () => { ... })` (:275); act =
  `agent.act(text[, { params }])` (:247-250); sign-in :251-272; header imports `{ credentials, secrets, test }` and
  destructures `{ app, agent }` (:290-292). `start_scenario_run` :337-372 (two `e2e_job_file` rows), `claimed_scaffold`
  :382-388, `step_results` :457-510 (n-th top-level `kind:"step"` = step n).
- Scenario tables (TEAM-84 B): `e2e_library_scenario`, `e2e_library_scenario_step(scenario_id, position, step_id, account
  TEXT NULL)`, `e2e_library_scenario_run`, `e2e_library_run_step` (snapshot at run start, filled at ingest by
  `library_scenarios::record_step_results` `library_scenarios.rs:436-460`, called `routes.rs:207-209`). History query
  `scenario_runs` `library_scenarios.rs:366-423`, type `E2eLibraryScenarioRun` `types.rs:1525-1536`, web `RunHistory`
  `modules/e2e/web/library-scenarios.tsx:182-241` (`RunStepRow` :157-179).
- Downloads: runner `send_results` (`apps/desktop/core/src/jobs.rs:2758-2816`) uploads every artifact named in report.json
  (`named_artifacts` :691-713, any object with `path`+`mediaType`), downloads included (test :3492-3510); caps 200 MB/file,
  2 GB/run. The report is posted BEFORE artifacts; the runner calls `finish_job` (runner :955 → server `jobs.rs:1099-1160`)
  after all uploads. Server kind is by extension (`artifacts.rs:55-67`; `.png`/`.json` downloads become screenshot/text):
  identify downloads by the report's artifact `kind == "download"` (session JSON keeps report kind/path,
  `session.rs:227-238,307-323`) or the `attempt-<n>/downloads/` path. e2e records a download ONLY through
  `browser.waitForDownload(trigger)` (`e2e/node_modules/e2e/docs/reference/config.mdx:929`, `web.mdx:1215-1250`); text
  downloads (.txt/.csv/.json/.html) may get secrets masked (`security.mdx:347-366`).
- e2e upload policy (`e2e/node_modules/e2e/docs/reference/agent.mdx:374,383-396`): `agent.act` has an `upload({target,
  files})` tool; paths resolve against the project root (the suite folder `<job>/suite`, `cli.mdx:1738`); outside paths,
  symlinks out and hidden files/folders are refused (`POLICY_DENIED`); missing file `INVALID_ARGUMENT`.
- Libraries (checked with ctx7): lopdf `/j-f-liu/lopdf` (`Document::load_mem(&[u8])`, `get_pages()`, `extract_text(&[n])`
  1-based, per-page decompression bound); image `/image-rs/image` (`load_from_memory`, `guess_format`); zip 9.9.0 already a
  dependency of hub-app (`crates/hub-app/Cargo.toml:30`, feature `deflate-flate2`). modules/e2e depends on none of them yet.
- Tests: `modules/e2e/tests/*_api.rs` + `tests/common/mod.rs`; web node tests `modules/e2e/tests/web/*.test.ts`; runner
  `apps/desktop/core/tests/jobs.rs` (fake hub). ts-rs bindings via `#[ts(export)]`; copy regenerated bindings back.
- Server texts need a Polish entry in `web/src/i18n/server.pl.ts` (`exact` or `patterns`); `npm run build` checks both ways.
