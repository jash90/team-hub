## PR B (wave 1): TEAM-89: Projects keep test files, and a scenario step uploads one on the runner
Base origin/main 40beb0d. Read 00-shared.md first. Slug `team89-test-files`, branch `feature/TEAM-89-test-files`.
Runs in parallel with PR A (accounts), which touches the same files (`settings.tsx`, `types.rs`, `library_test.rs`,
`claim_job`, `pl.ts`, `server.pl.ts`, `docs/e2e-jobs.md`): keep your changes local to test files, do not refactor shared
code. A merges first; B is then rebased on it by the coordinator (gates rerun). Touches server, web and the runner.

## Storage (server)
- Migration (append to `modules/e2e/src/schema.rs` MIGRATIONS): `e2e_test_file(id INTEGER PK, project_id FK project ON
  DELETE CASCADE, org_id, name TEXT, mime TEXT, size INTEGER, sha256 TEXT, stored TEXT, uploaded_by FK user, created_at,
  UNIQUE(project_id, name COLLATE NOCASE))` + triggers adding/subtracting `size` in `e2e_storage.used_bytes` for the row's
  org (mirror `e2e_artifact_counted/uncounted/recounted`, `schema.rs:285-318`; org_id filled like `e2e_artifact`).
  `recount_stored_bytes` (`lib.rs:245-265`) adds the test-file sum. Mirror any new index in
  `crates/hub-server/tests/keys_migration.rs` if that test lists e2e indexes.
- Disk: `<data_dir>/e2e-test-files/<24-char random>` (like `artifacts.rs:84-95`). Write to a temp file, hash (sha256),
  then insert; delete the file on any error.
- Name: the uploaded file name (percent-decoded `x-filename`), trimmed, 1..=128 chars, refused when it starts with a dot,
  contains `/`, `\`, `..`, control characters, or clashes case-insensitively with an existing file of the project (the e2e
  upload policy refuses hidden paths; the name becomes `fixtures/<name>` on the runner). Polish messages in server.pl.ts.
- Limit 25 MB per file (`MAX_TEST_FILE_BYTES`, same as attachments), `DefaultBodyLimit` slightly above; quota and disk via
  `storage::check_upload` before writing and the stream capped at `storage::room` (pattern `artifacts.rs:220-243`).
  No per-project cap (settled). No retention: test files never expire.
- Routes (edit access to write, view access to read, 404 outside the project):
  `GET /projects/{key}/test-files` (list `E2eTestFile {id, name, mime, size, sha256, uploadedBy, createdAt, usedBy:
  number of scenario steps}`), `POST /projects/{key}/test-files` (raw body + `x-filename` + content-type, like
  `crates/hub-server/src/api/attachments.rs:48-63`), `GET /test-files/{id}` (download, `Content-Disposition: attachment`,
  sandbox CSP like `artifacts.rs:319-348`), `DELETE /test-files/{id}` (409 `TEST_FILE_IN_USE` while a scenario step uses
  it; file removed after commit). Audit upload/delete (project audit, TEAM-63 covers project settings).
- Lifecycle: project deletion removes files (e2e sweep on `project.deleted`, or note paths like core does —
  pick the pattern e2e already uses and test it); org deletion notes every stored path with
  `org_deletion::remove_file_later` in `org_deleting` (`lib.rs:179-228`), table in the batch list in FK order.
- Export (settled: with bytes): rows in the JSON and files as `files/e2e-test-files/<id>/<name>`
  (`crates/hub-app/src/services/exports/mod.rs:523-542`; find how a module contributes files — if exports only know core
  attachments, add a small `Module` hook returning `(archive path, disk path)` pairs, used by e2e only). Table in
  `org_tables`; fill in `crates/hub-server/tests/org_export.rs:569`; assert the bytes are in the archive.

## Upload step (library + scenarios)
- New `E2eLibraryStepKind::Upload` / `StepKind::Upload`: built-in row created idempotently per project like
  `ensure_sign_in` (`library.rs:567`, lazily on read :588), title "Wczytaj plik {plik}" (Polish UI copy), instruction sent to
  the model in English: "Upload the given file into the page's file input". Editable text, not deletable (409 like
  `SIGN_IN_STAYS`), one per project (partial unique index, mirror in keys_migration if listed). Check where `kind` has a
  CHECK constraint (`'act'|'sign_in'`): SQLite cannot alter it — rebuild the table only if needed, else store kind as
  allowed; read `schema.rs:438-468` first and pick the least risky route, explain it in the PR body.
- Scenario step: append migration `ALTER TABLE e2e_library_scenario_step ADD COLUMN test_file_id INTEGER REFERENCES
  e2e_test_file(id)` (NO ACTION; app check in delete) — allowed, this table is not one of the four forbidden ones. Run
  snapshot `e2e_library_run_step` gets `test_file TEXT` (name snapshot). An upload step without a file, or with a file of
  another project, is refused on save and at run start.
- Generator (`library_test.rs`): `ResolvedStep.file: Option<String>` (fixture name); Upload arm emits
  `await agent.act("<instruction> The file is fixtures/<name>.", ...)` inside its `test.step` (use `ts_string` escaping).
  `LibraryTest` / `start_scenario_run` record which test files the job needs: new table
  `e2e_job_test_file(job_id FK e2e_job CASCADE, file_id FK e2e_test_file, name, size, sha256, PK(job_id, file_id))`
  (snapshot so a later change of the file does not change a queued job; never a column on e2e_job). Add to `org_tables`,
  the org-deletion batches before `e2e_job`, export fill.
- Web composer (`modules/e2e/web/library-scenarios.tsx` step editor): for an Upload step a `<select>` of the project's test
  files (like the account picker of the sign-in step); the run history step row shows the file name.

## Runner hand-over (new kind)
- Runner announces `"scenario-files"` (`apps/desktop/core/src/api.rs:118`, comment like :115-117); server allowlist
  `runners::kinds_or_run` (:49) + predicate; `jobs::next_for` gives a job with rows in `e2e_job_test_file` only to runners
  announcing it; a pinned runner without it → `RUNNER_TOO_OLD` (`library_test.rs:318-326`); work label in
  `runners.rs:271-275`.
- Claim: `Claimed.testFiles: [{id, name, size, sha256}]` (omitted when empty).
- New route for the runner: `GET /jobs/{id}/test-files/{fileId}` — only the runner that holds the claim of that running job
  (find how runner-authenticated job routes check the claim, e.g. the report/artifact upload `writable_run` /
  `post_run?job=`), only files listed for that job; streams the stored bytes.
- Runner (`apps/desktop/core/src/jobs.rs` `own_suite` :1114-1187 and `api.rs` client): after writing the scaffold, download
  each file to `<job>/suite/fixtures/<name>` (create dir; refuse a name that is not a plain file name), verify size and
  sha256, fail the job with a clear message on mismatch or HTTP error ("Plik testowy <name> nie został pobrany: …").
  Do not widen `checked_scaffold`. The fixtures folder must not be hidden (upload policy).
- Release note in the PR body: needs a desktop app and headless `hub-runner` image release after merge; until then jobs
  with files wait for a runner with the kind (the Run dialog should say so via the work label).

## Web: Settings → Testy "Pliki testowe"
New section in `modules/e2e/web/settings.tsx` (or its own component file next to it): file input (multiple), upload each via
`api.upload`, list name / size / uploaded by / date / "używany w N krokach", download link, delete (disabled with a tooltip
when used). Quota errors (413 `storage_quota`) shown as the server message. Polish copy in `pl.ts`.

## Docs
`docs/e2e-jobs.md` (test files, upload step, claim `testFiles`, runner route), `docs/runners.md` (new kind).

## Tests (each fails without the change)
- API: upload/list/download/delete; name rules (leading dot, separators, case clash); 25 MB refused; quota exceeded refused
  (413) and nothing left on disk; `e2e_storage.used_bytes` up on upload and down on delete; recount matches; delete in use 409;
  project deletion and org deletion remove files from disk; export archive contains `files/e2e-test-files/<id>/<name>` bytes.
- Library/scenarios: built-in Upload step exists once, not deletable; upload step without file refused; generated code
  contains `fixtures/<name>`; job snapshot rows written at run start.
- Claim/runner routing: job with files not claimed by a runner without `scenario-files`; pinned old runner refused;
  `GET /jobs/{id}/test-files/{fileId}` refuses another runner, a finished job and a file not listed.
- Runner (`apps/desktop/core/tests/jobs.rs` fake hub): fixture written to `suite/fixtures/<name>`; sha mismatch fails the job.
- Web node tests: file list rendering, upload calls, upload-step picker payload.
